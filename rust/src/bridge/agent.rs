//! What the agents of an app ask of an account: one answer for each question. The approval of the person is the app's
//! work: with `check` nothing changes, and the answer only says what the question is about.

use std::path::Path;
use std::time::{Duration, Instant};

use crate::{Jid, Server};
use rusqlite::params;

use crate::bridge::actions::collection_of;
use crate::bridge::dialect::Cmd;
use crate::bridge::engine::{ACTIONS, Bridge};
use crate::bridge::event::Event;
use crate::bridge::files;
use crate::bridge::json::Value;
use crate::bridge::json::obj;
use crate::bridge::model::{Chat, Msg};
use crate::bridge::names::{digits, fold, with_mentions};
use crate::bridge::people::{full_number, like, looks_like_phone};
use crate::bridge::policy::well_formed;
use crate::bridge::send::{INLINE, mime_of_file};
use crate::bridge::time::local;

struct Refusal(&'static str, String);

type Answer<T> = Result<T, Refusal>;

fn invalid<T>(text: impl Into<String>) -> Answer<T> {
    Err(Refusal("invalid", text.into()))
}

fn not_found<T>(text: impl Into<String>) -> Answer<T> {
    Err(Refusal("not_found", text.into()))
}

fn conflict<T>(text: impl Into<String>) -> Answer<T> {
    Err(Refusal("conflict", text.into()))
}

#[derive(Clone)]
struct Place {
    jid: String,
    name: String,
    kind: &'static str,
    phone: String,
}

impl Place {
    fn value(&self) -> Value {
        obj! {"jid": &self.jid, "name": &self.name, "kind": self.kind, "phone"?: &self.phone}
    }

    fn label(&self) -> String {
        if self.phone.is_empty() {
            format!("{} ({})", self.name, self.jid)
        } else {
            format!("{} (+{})", self.name, self.phone)
        }
    }
}

const OWN: &str = "You (own notes)";

fn place_of(chat: &Chat) -> Place {
    let name = match chat.kind {
        "self" => OWN.to_owned(),
        _ if !chat.name.is_empty() => chat.name.clone(),
        _ if !chat.phone.is_empty() => format!("+{}", chat.phone),
        _ => chat.jid.clone(),
    };
    Place { jid: chat.jid.clone(), name, kind: chat.kind, phone: chat.phone.clone() }
}

fn labels(places: &[Place]) -> String {
    let mut names: Vec<String> = places.iter().take(5).map(Place::label).collect();
    if places.len() > 5 {
        names.push(format!("and {} more", places.len() - 5));
    }
    names.join(", ")
}

fn message(msg: &Msg) -> Value {
    let from = if msg.from_me { "You" } else { &msg.name };
    let mut out = obj! {
        "id": &msg.id, "at": local(msg.ts), "from": from, "mine": msg.from_me, "kind": &msg.kind,
        "text"?: with_mentions(&msg.text, &msg.mentions), "edited"?: msg.edited, "deleted"?: msg.deleted.text(),
    };
    if msg.from_me {
        let status = match msg.status {
            0 => "pending",
            1 => "sent",
            2 => "delivered",
            3 => "read",
            4 => "played",
            _ => "failed",
        };
        out.put("status", status);
    }
    if let Some(quote) = &msg.quote {
        let from = if quote.name.is_empty() { "You" } else { &quote.name };
        out.put("replyTo", obj! {"id": &quote.id, "from": from, "text": &quote.text});
    }
    let reactions: Vec<Value> =
        msg.reactions.iter().map(|one| obj! {"emoji": &one.emoji, "count": one.by.len(), "mine": one.mine}).collect();
    out.put_some("reactions", reactions);
    if let Some(media) = msg.media.as_ref().filter(|_| msg.kind != "view_once") {
        out.put(
            "file",
            obj! {
                "kind": &media.kind, "mime": &media.mime, "name"?: &media.name, "size"?: media.size, "seconds"?: media.seconds,
            },
        );
    }
    if matches!(msg.kind.as_str(), "location" | "live_location" | "contact" | "poll" | "event" | "call" | "system") {
        out.put_some("details", &msg.x);
    }
    out
}

fn has(text: &str, wanted: &str, phone: &str, typed: &str) -> bool {
    fold(text).contains(wanted) || (typed.len() >= 4 && phone.contains(typed))
}

impl Bridge {
    pub fn agent(&'static self, cmd: Cmd) {
        let ask = cmd.ask.clone();
        let mut event = obj! {"ask": ask};
        match self.agent_answer(cmd) {
            Ok(data) => event.put("data", data),
            Err(Refusal(code, text)) => event.put("error", obj! {"code": code, "message": text}),
        }
        self.emit(&Event::Plain("agent", event));
    }

    fn agent_answer(&'static self, mut cmd: Cmd) -> Answer<Value> {
        if !self.profile.can.agent {
            return invalid("this profile has no agent");
        }
        if !self.stored() {
            return conflict("this WhatsApp account is not linked");
        }
        cmd.limit = cmd.limit.clamp(1, 200);
        match cmd.act.as_str() {
            "chats" => return Ok(self.agent_chats(&cmd)),
            "contacts" => return Ok(self.agent_contacts(&cmd)),
            "search" => return self.agent_search(&cmd),
            _ => {}
        }
        let to = self.agent_place(&cmd.chat, cmd.act == "send")?;
        cmd.chat.clone_from(&to.jid);
        let mut out = obj! {"chat": to.value()};
        let mut msg = None;
        if !cmd.id.is_empty() {
            let Some(found) = self.load(&cmd.chat, &cmd.id) else {
                return not_found(format!("there is no message {} in {}", cmd.id, to.name));
            };
            out.put("message", message(&found));
            msg = Some(found);
        }
        match cmd.act.as_str() {
            "read" if cmd.check => {}
            "read" => self.agent_read(&cmd, &mut out)?,
            "download" => self.agent_download(&cmd, msg, &mut out)?,
            "send" => self.agent_send(cmd, &to, &mut out)?,
            "react" | "edit" | "delete" => self.agent_change(cmd, msg)?,
            "chat" => self.agent_chat(cmd)?,
            other => return invalid(format!("the WhatsApp connector does not know {other:?}")),
        }
        Ok(out)
    }

    fn agent_online(&'static self) -> Answer<()> {
        if self.cli.is_logged_in() && self.cli.is_connected() {
            return Ok(());
        }
        conflict("WhatsApp is offline: try again when it reconnects")
    }

    /// The one conversation that a name, a number or an id means. A name counts only when it is whole: a message must not
    /// go to somebody alike. `fresh`: people without a conversation count too.
    fn agent_place(&'static self, text: &str, fresh: bool) -> Answer<Place> {
        let text = text.trim();
        if text.is_empty() {
            return invalid("which conversation?");
        }
        let chats: Vec<Place> = self.chat_rows().iter().map(place_of).collect();
        let by_jid = |jid: &str| chats.iter().find(|chat| chat.jid == jid).cloned();
        let person = |who: &Jid| {
            let name = Some(self.contact_name(who))
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| format!("+{}", who.user));
            let phone = if who.server == Server::User { who.user.clone() } else { String::new() };
            Place { jid: who.to_string(), name, kind: "user", phone }
        };
        if fold(text) == "me" {
            let me = self.me_text();
            let phone = self.me().map(|me| me.user).unwrap_or_default();
            return Ok(by_jid(&me).unwrap_or(Place { jid: me, name: OWN.to_owned(), kind: "self", phone }));
        }
        if let Some(place) = by_jid(text) {
            return Ok(place);
        }
        if let Some(who) = well_formed(text) {
            if fresh && !who.is_group() && self.reachable(text) {
                return Ok(person(&who));
            }
            return not_found(format!("there is no WhatsApp conversation {text}"));
        }
        let wanted = fold(text);
        let (mut same, mut alike): (Vec<Place>, Vec<Place>) = Default::default();
        let mut seen = std::collections::HashSet::new();
        let people = if fresh { self.agent_people() } else { Vec::new() };
        // The name of the own chat is not one that somebody gave.
        for place in chats.iter().filter(|chat| chat.kind != "self").chain(&people) {
            let name = fold(place.name.trim());
            if name.contains(&wanted) && seen.insert(&place.jid) {
                if name == wanted { &mut same } else { &mut alike }.push(place.clone());
            }
        }
        match same.len() {
            0 => {}
            1 => return Ok(same.remove(0)),
            _ => {
                let text = format!("more than one is named {text:?}: {}. Use the number or the id", labels(&same));
                return Err(Refusal("ambiguous", text));
            }
        }
        if looks_like_phone(text) && (8..=15).contains(&digits(text).len()) {
            return self.agent_number(&full_number(text, &self.own_number()), fresh, by_jid, person);
        }
        if alike.is_empty() {
            return not_found(format!("there is no WhatsApp conversation named {text:?}"));
        }
        not_found(format!("nothing is named exactly {text:?}. Alike: {}", labels(&alike)))
    }

    /// WhatsApp may write the number in another way, as with the ninth digit in Brazil.
    fn agent_number(
        &'static self,
        number: &str,
        fresh: bool,
        by_jid: impl Fn(&str) -> Option<Place>,
        person: impl Fn(&Jid) -> Place,
    ) -> Answer<Place> {
        if let Some(place) = by_jid(&Jid::new(number, Server::User).to_string()) {
            return Ok(place);
        }
        self.agent_online()?;
        let Ok(found) = self.on_whatsapp(number) else {
            return conflict(format!("WhatsApp did not say whether +{number} is there"));
        };
        let Some(who) = self.chat_of(&found).filter(|_| found.is_in) else {
            return not_found(format!("+{number} is not on WhatsApp"));
        };
        match by_jid(&who.to_string()) {
            Some(place) => Ok(place),
            None if fresh => Ok(person(&who)),
            None => not_found(format!("there is no WhatsApp conversation with +{number}")),
        }
    }

    fn agent_people(&'static self) -> Vec<Place> {
        self.saved_contacts()
            .into_iter()
            .map(|contact| Place { jid: contact.jid, name: contact.name, kind: "user", phone: contact.phone })
            .collect()
    }

    fn agent_chats(&'static self, cmd: &Cmd) -> Value {
        let (wanted, typed) = (fold(cmd.text.trim()), digits(&cmd.text));
        let chats = self.chat_rows();
        let found: Vec<&Chat> = chats
            .iter()
            .filter(|chat| match cmd.action.as_str() {
                "unread" => (chat.unread > 0 || chat.marked) && !chat.archived,
                "archived" => chat.archived,
                "" => !wanted.is_empty() || !chat.archived,
                _ => true,
            })
            .filter(|chat| wanted.is_empty() || has(&place_of(chat).name, &wanted, &chat.phone, &typed))
            .collect();
        let rows: Vec<Value> = found
            .iter()
            .take(cmd.limit as usize)
            .map(|chat| {
                let name = place_of(chat).name;
                let phone = if chat.phone.is_empty() { String::new() } else { format!("+{}", chat.phone) };
                let mut row = obj! {
                    "id": &chat.jid, "name": &name, "kind": chat.kind, "unread": chat.unread, "lastAt": local(chat.ts), "phone"?: phone,
                    "markedUnread"?: chat.marked, "archived"?: chat.archived, "pinned"?: chat.pin > 0, "muted"?: chat.mute != 0,
                    "readOnly"?: !chat.read_only.is_empty(),
                };
                if let Some(last) = &chat.last {
                    let from = match last.who.as_str() {
                        _ if last.from_me => "You",
                        "" => &name,
                        who => who,
                    };
                    row.put("last", obj! {"id": &last.id, "from": from, "kind": &last.kind, "text": &last.text});
                }
                row
            })
            .collect();
        obj! {"chats": rows, "total": found.len()}
    }

    fn agent_contacts(&'static self, cmd: &Cmd) -> Value {
        let (wanted, typed) = (fold(cmd.text.trim()), digits(&cmd.text));
        let found: Vec<Place> = self
            .agent_people()
            .into_iter()
            .filter(|person| has(&person.name, &wanted, &person.phone, &typed))
            .collect();
        let rows: Vec<Value> = found
            .iter()
            .take(cmd.limit as usize)
            .map(|person| obj! {"id": &person.jid, "name": &person.name, "phone": format!("+{}", person.phone)})
            .collect();
        obj! {"contacts": rows, "total": found.len()}
    }

    fn agent_search(&'static self, cmd: &Cmd) -> Answer<Value> {
        let text = cmd.text.trim();
        if text.is_empty() || text.len() > 1024 {
            return invalid("nothing to search for");
        }
        let mut out = obj! {};
        let mut chat = String::new();
        if !cmd.chat.is_empty() {
            let place = self.agent_place(&cmd.chat, false)?;
            out.put("chat", place.value());
            chat = place.jid;
        }
        if cmd.check {
            return Ok(out);
        }
        let found = self.query(
            "WHERE {text} LIKE ?1 ESCAPE '\\' AND (?2 = '' OR chat = ?2) AND messages.kind NOT IN ('revoked', 'system', 'view_once')
            ORDER BY ts DESC LIMIT ?3",
            params![like(text), chat, cmd.limit],
        );
        let names: std::collections::HashMap<String, String> =
            self.chat_rows().iter().map(|chat| (chat.jid.clone(), place_of(chat).name)).collect();
        let rows: Vec<Value> = found
            .iter()
            .map(|msg| {
                let mut row = message(msg);
                row.put("chat", &msg.chat);
                row.put("chatName", names.get(&msg.chat).map(String::as_str).unwrap_or(""));
                row
            })
            .collect();
        out.put("messages", rows);
        Ok(out)
    }

    fn agent_read(&'static self, cmd: &Cmd, out: &mut Value) -> Answer<()> {
        let mut before = i64::MAX;
        if !cmd.before_id.is_empty() {
            let Some(msg) = self.load(&cmd.chat, &cmd.before_id) else {
                return not_found(format!("there is no message {} in this conversation", cmd.before_id));
            };
            before = msg.ts;
        }
        let mut msgs = self.query(
            "WHERE chat = ?1 AND (ts < ?2 OR (ts = ?2 AND id < ?3)) ORDER BY ts DESC, id DESC LIMIT ?4",
            params![cmd.chat, before, cmd.before_id, cmd.limit + 1],
        );
        let more = msgs.len() as i64 > cmd.limit;
        msgs.truncate(cmd.limit as usize);
        msgs.reverse();
        out.put("messages", msgs.iter().map(message).collect::<Vec<_>>());
        if let Some(oldest) = msgs.first().filter(|_| more) {
            out.put("before", &oldest.id);
        }
        Ok(())
    }

    fn agent_download(&'static self, cmd: &Cmd, msg: Option<Msg>, out: &mut Value) -> Answer<()> {
        let kind = msg.as_ref().map(|msg| msg.kind.clone()).unwrap_or_default();
        let Some(media) = msg.and_then(|msg| msg.media) else { return invalid("that message has no file") };
        if kind == "view_once" || kind == "revoked" {
            return invalid("that file is only on the phone");
        }
        if media.size > self.profile.max_file {
            return invalid(format!("that file is over {} MB", self.profile.max_file >> 20));
        }
        let path = self.media_file(&cmd.chat, &cmd.id, &media.mime);
        let name = if media.name.is_empty() {
            format!("{}.{}", media.kind, files::extension(&media.mime))
        } else {
            media.name
        };
        out.put("name", name);
        out.put("size", media.size);
        out.put("mime", media.mime);
        if cmd.check {
            return Ok(());
        }
        if !files::exists(&path) {
            self.agent_online()?;
            self.download(cmd.chat.clone(), cmd.id.clone(), false);
        }
        // One that ran out comes later, when the phone uploads it again. A long file may need more than the time for that.
        let end = Instant::now() + Duration::from_secs(150);
        while !files::exists(&path) {
            if Instant::now() >= end || !self.is_downloading(&cmd.chat, &cmd.id) && !files::exists(&path) {
                return conflict("WhatsApp no longer has that file, and the phone did not send it again");
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        out.put("path", files::text(&path));
        Ok(())
    }

    fn agent_send(&'static self, cmd: Cmd, to: &Place, out: &mut Value) -> Answer<()> {
        let path = cmd.path.clone();
        let own = !path.is_empty() && !cmd.check && self.in_outbox(&path, self.profile.max_file);
        let result = self.agent_send_now(cmd, to, out);
        if own {
            let _ = std::fs::remove_file(path);
        }
        result
    }

    fn agent_send_now(&'static self, cmd: Cmd, to: &Place, out: &mut Value) -> Answer<()> {
        self.agent_online()?;
        if !self.reachable(&cmd.chat) {
            return not_found(format!("nobody can be reached at {}", cmd.chat));
        }
        match self.read_only(&cmd.chat).as_str() {
            "" => {}
            "admins" => return conflict(format!("only admins can write in {}", to.name)),
            "left" => return conflict(format!("the person is no longer in {}", to.name)),
            _ => return conflict(format!("nothing can be sent to {}", to.name)),
        }
        if !self.valid_reply(&cmd.chat, &cmd.reply) {
            return not_found(format!("there is no message {} to reply to in {}", cmd.reply, to.name));
        }
        if let Some(reply) = Some(&cmd.reply).filter(|id| !id.is_empty()).and_then(|id| self.load(&cmd.chat, id)) {
            out.put("replyTo", message(&reply));
        }
        if cmd.check {
            return Ok(());
        }
        let mut after = String::new();
        let mut send = Cmd {
            c: "send".to_owned(),
            chat: cmd.chat.clone(),
            text: cmd.text.clone(),
            reply: cmd.reply,
            ..Cmd::default()
        };
        if !cmd.path.is_empty() {
            let mime = mime_of_file(Path::new(&cmd.path), &cmd.name).unwrap_or("");
            let kind =
                INLINE.iter().take(3).find(|(_, types)| types.contains(&mime)).map_or("document", |(kind, _)| kind);
            send.c = "send_file".to_owned();
            send.kind = kind.to_owned();
            (send.path, send.name, send.text) = (cmd.path, cmd.name, String::new());
            if kind == "audio" || cmd.text.len() > 4096 {
                after.clone_from(&cmd.text);
            } else {
                send.caption = cmd.text;
            }
        }
        if !self.allow_send(&mut send) {
            return invalid("WhatsApp does not take this message");
        }
        // Marks a message whose end is told by the answer, not by `send_result`.
        send.ask = "agent".to_owned();
        let id = if send.c == "send" { self.send(send) } else { self.send_file(send) };
        out.put("id", self.agent_sent(&cmd.chat, id)?);
        if !after.is_empty() {
            let id = self.send(Cmd {
                c: "send".to_owned(),
                chat: cmd.chat.clone(),
                text: after,
                ask: "agent".to_owned(),
                ..Cmd::default()
            });
            match self.agent_sent(&cmd.chat, id) {
                Ok(id) => out.put("textId", id),
                Err(_) => return conflict("the file was sent, its text was not"),
            }
        }
        Ok(())
    }

    /// Waits until WhatsApp takes the message: a file goes up first.
    fn agent_sent(&'static self, chat: &str, id: Option<String>) -> Answer<String> {
        let Some(id) = id else { return conflict("WhatsApp did not take the message") };
        let end = Instant::now() + Duration::from_secs(9 * 60);
        while Instant::now() < end {
            match self
                .db
                .one("SELECT status FROM messages WHERE chat = ? AND id = ?", [chat, &id], |row| row.get::<_, i64>(0))
            {
                None => return conflict("the message was removed before it was sent"),
                Some(1..) => return Ok(id),
                Some(0) => {}
                Some(_) => {
                    return conflict("WhatsApp did not take the message: read the conversation before sending it again");
                }
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        conflict("WhatsApp did not confirm the message: read the conversation before sending it again")
    }

    fn agent_change(&'static self, cmd: Cmd, msg: Option<Msg>) -> Answer<()> {
        let Some(msg) = msg else { return invalid("which message? pass its id") };
        self.agent_online()?;
        let text = cmd.text.trim().to_owned();
        let mut change =
            Cmd { c: cmd.act.clone(), chat: cmd.chat, id: cmd.id, text, everyone: cmd.everyone, ..Cmd::default() };
        let why = match cmd.act.as_str() {
            "edit" if change.text == msg.text => return invalid("the message already says that"),
            "edit" => "only the person's own messages can be edited, up to 15 minutes after they were sent",
            "delete" => {
                change.c = "delete_msgs".to_owned();
                change.ids = vec![change.id.clone()];
                "only the person's own messages can be deleted for everyone, up to 48 hours after they were sent"
            }
            _ => "that message takes no reaction",
        };
        if !self.allow_message_action(&change) {
            return invalid(why);
        }
        if cmd.check {
            return Ok(());
        }
        let Cmd { chat, id, ids, text, everyone, .. } = &change;
        let done = match cmd.act.as_str() {
            "react" => self.send_reaction(chat, id, text),
            "edit" => self.edit(chat, id, text),
            _ => {
                self.delete_msgs(chat, ids, *everyone);
                self.load(chat, id).is_none_or(|msg| *everyone && msg.kind == "revoked")
            }
        };
        if done { Ok(()) } else { conflict("WhatsApp did not take the change") }
    }

    fn agent_chat(&'static self, cmd: Cmd) -> Answer<()> {
        let action = cmd.action.clone();
        if !matches!(action.as_str(), "read" | "unread" | "archive" | "unarchive" | "pin" | "unpin" | "mute" | "unmute")
        {
            return invalid(format!("agents cannot {action:?} a conversation"));
        }
        self.agent_online()?;
        let change = Cmd {
            c: "chat_action".to_owned(),
            chat: cmd.chat.clone(),
            action: cmd.action,
            secs: cmd.secs,
            quiet: cmd.quiet,
            ..Cmd::default()
        };
        if !self.allow_chat_action(&change) {
            return invalid("WhatsApp does not take this change");
        }
        if collection_of(&action).is_some_and(|name| !self.synced(name)) {
            self.later("unsynced", |bridge| bridge.repair_missing());
            return conflict("WhatsApp is still syncing this account's conversations: try again in a minute");
        }
        if cmd.check {
            return Ok(());
        }
        let (done, ended) = std::sync::mpsc::sync_channel(1);
        self.sends.push(ACTIONS, move || {
            self.chat_action(&change);
            let _ = done.send(());
        });
        let _ = ended.recv();
        let Some(chat) = self.settings(&cmd.chat) else { return conflict("the conversation is gone") };
        let good = match action.as_str() {
            "read" => chat.unread == 0 && !chat.marked,
            "unread" => chat.marked,
            "archive" => chat.archived,
            "unarchive" => !chat.archived,
            "pin" => chat.pinned > 0,
            "unpin" => chat.pinned == 0,
            "mute" => chat.mute != 0,
            _ => chat.mute == 0,
        };
        match action.as_str() {
            _ if good => Ok(()),
            "pin" => conflict("WhatsApp did not pin it: at most 3 conversations can be pinned"),
            _ => conflict("WhatsApp did not take the change"),
        }
    }
}
