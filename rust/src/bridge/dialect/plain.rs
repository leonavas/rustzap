use super::text::tr;
use crate::bridge::actions::OUT_OF_SYNC;
use crate::bridge::event::{Event, File, State};
use crate::bridge::json::Value;
use crate::bridge::json::obj;
use crate::bridge::model::{Chat, Media, Msg, Said, Tally, poll_options};
use crate::bridge::names::jid;

pub fn shows(kind: &str, msg: &Msg) -> bool {
    match kind {
        "contact" => msg.x.list("contacts").len() == 1,
        _ => matches!(
            kind,
            "text"
                | "image"
                | "video"
                | "gif"
                | "audio"
                | "ptt"
                | "document"
                | "sticker"
                | "location"
                | "live_location"
                | "poll"
                | "call"
                | "card"
                | "revoked"
        ),
    }
}

fn captioned(label: &str, caption: &str) -> String {
    if caption.is_empty() { label.to_owned() } else { format!("{label} · {caption}") }
}

fn call(call: &Value, from_me: bool) -> String {
    let (video, group) = (call.bool("video"), call.bool("group"));
    let icon = if video { "📹" } else { "📞" };
    if call.str("outcome") == "missed" && !from_me {
        return format!("{icon}{}", tr(if video { " Missed video call" } else { " Missed voice call" }));
    }
    let what = match (group, video) {
        (true, true) => "Group video call",
        (true, false) => "Group voice call",
        (false, true) => "Video call",
        (false, false) => "Voice call",
    };
    format!("{icon} {}", tr(what))
}

/// How a message reads on one line, whatever it is.
pub fn label(said: &Said<'_>) -> String {
    let text = match said.kind {
        "revoked" => {
            return tr(if said.from_me { "🚫 You deleted this message" } else { "🚫 This message was deleted" })
                .to_owned();
        }
        "image" => captioned(tr("📷 Photo"), said.text),
        "video" | "gif" => captioned(tr("🎥 Video"), said.text),
        "audio" | "ptt" => tr("🎤 Audio %d:%02d").replacen("%d", &(said.seconds / 60).to_string(), 1).replacen(
            "%02d",
            &format!("{:02}", said.seconds % 60),
            1,
        ),
        "document" => captioned(&format!("📄 {}", said.file), said.text),
        "sticker" => tr("💟 Sticker").to_owned(),
        "location" => tr("📍 Location").to_owned(),
        "live_location" => tr("📍 Live location").to_owned(),
        "contact" => format!("👤 {}", said.x.list("contacts").first().map_or(said.text, |contact| contact.str("name"))),
        "poll" => format!("📊 {}", said.text),
        "call" => call(said.x.get("call").unwrap_or(&Value::Null), said.from_me),
        _ => said.text.to_owned(),
    };
    if said.edited { text + tr(" (edited)") } else { text }
}

fn name(jid_text: &str, name: &str, me: &str) -> String {
    if !name.is_empty() {
        return name.to_owned();
    }
    if jid_text == me {
        return tr("You").to_owned();
    }
    jid(jid_text).map(|jid| jid.user).unwrap_or_default()
}

fn people(tally: &Tally, me: &str) -> Vec<Value> {
    tally.by.iter().map(|(jid, text)| obj! {"jid": jid, "name": name(jid, text, me)}).collect()
}

fn media(media: &Media) -> Value {
    obj! {
        "kind": &media.kind, "mime"?: &media.mime, "name"?: &media.name, "seconds"?: media.seconds, "ptt"?: media.ptt,
        "width"?: media.width, "height"?: media.height, "thumb"?: &media.thumb, "gif"?: media.gif, "file"?: &media.file,
    }
}

fn maps(place: &Value) -> String {
    match (place.float("lat"), place.float("lon")) {
        (Some(lat), Some(lon)) if lat != 0.0 || lon != 0.0 => {
            format!("https://maps.google.com/maps?q={lat:.6},{lon:.6}&z=17&hl={}", tr("maps.lang"))
        }
        _ => Some(place.str("url")).filter(|url| !url.chars().any(char::is_control)).unwrap_or("").to_owned(),
    }
}

fn msg(msg: &Msg, me: &str) -> Value {
    let mut out = obj! {
        "chat": &msg.chat, "id": &msg.id, "sender": &msg.sender, "sender_name": name(&msg.sender, &msg.name, me), "from_me": msg.from_me,
        "ts": msg.ts, "text": label(&msg.said()), "status": msg.status.clamp(0, 3), "forwarded"?: msg.forwarded, "card"?: &msg.card,
        "media"?: msg.media.as_ref().map(media), "deleted"?: msg.deleted.text(),
    };
    if let Some(quote) = &msg.quote {
        let said = Said { kind: &quote.kind, text: &quote.text, ..Said::default() };
        out.put_some("quote", label(&said));
        out.put_some("quote_from", &quote.from);
        out.put_some("quote_id", &quote.id);
        out.put_some("quote_name", name(&quote.from, &quote.name, me));
    }
    let reactions: Vec<Value> = msg
        .reactions
        .iter()
        .map(|reaction| obj! {"emoji": &reaction.emoji, "count": reaction.by.len(), "mine"?: reaction.mine, "by": people(reaction, me)})
        .collect();
    out.put_some("reactions", reactions);
    let mentions: Vec<Value> = msg
        .mentions
        .iter()
        .map(|mention| {
            let shown = if mention.all { "todos" } else { mention.name.as_str() };
            obj! {"user": &mention.user, "jid": &mention.jid, "name": shown, "me"?: mention.me, "all"?: mention.all}
        })
        .collect();
    out.put_some("mentions", mentions);
    if let Some(place) = msg.x.get("loc") {
        let title = Some(place.str("name")).filter(|title| !title.is_empty()).unwrap_or(&msg.text);
        out.put(
            "place",
            obj! {
                "lat": place.float("lat").unwrap_or(0.0), "lon": place.float("lon").unwrap_or(0.0), "name"?: title,
                "addr"?: place.str("addr"), "url"?: maps(place), "thumb"?: msg.x.str("thumb"),
            },
        );
    }
    if let Some(call) = msg.x.get("call") {
        out.put(
            "call",
            obj! {"video": call.bool("video"), "group"?: call.bool("group"), "outcome": call.str("outcome"), "secs"?: call.int("secs")},
        );
    }
    if msg.kind == "poll" {
        let (options, multi) = poll_options(&msg.x);
        let options: Vec<Value> = options
            .iter()
            .enumerate()
            .map(|(index, option)| {
                let empty = Tally::default();
                let votes = msg.votes.get(index).unwrap_or(&empty);
                obj! {"name": option, "count": votes.by.len(), "mine"?: votes.mine, "by"?: people(votes, me)}
            })
            .collect();
        out.put("poll", obj! {"name": &msg.text, "multi"?: multi, "options": options});
    }
    out
}

fn msgs(list: &[Msg], me: &str) -> Value {
    Value::Arr(list.iter().map(|one| msg(one, me)).collect())
}

fn read_only(code: &str) -> &'static str {
    match code {
        "" => "",
        "official" => tr("Only WhatsApp can send messages"),
        "admins" => tr("Only admins can send messages"),
        "left" => tr("You can't send messages to this group because you're no longer a participant"),
        _ => tr("You can't send messages to this chat"),
    }
}

fn chat(chat: &Chat) -> Value {
    let title = match chat.kind {
        "self" => tr("You (message yourself)").to_owned(),
        _ if !chat.name.is_empty() => chat.name.clone(),
        "group" => tr("Group").to_owned(),
        _ if !chat.phone.is_empty() => format!("+{}", chat.phone),
        _ => jid(&chat.jid).map(|jid| jid.user).unwrap_or_default(),
    };
    let (mut preview, mut from_me, mut status) = (String::new(), false, 0);
    if let Some(last) = &chat.last {
        let is_call = last.kind == "call";
        preview = label(&last.said());
        if !is_call {
            (from_me, status) = (last.from_me, last.status.clamp(0, 3));
        }
        if !last.who.is_empty() && !is_call && !preview.is_empty() {
            preview = format!("{}: {preview}", last.who);
        }
    }
    obj! {
        "jid": &chat.jid, "name": title, "group": chat.kind == "group", "last_ts": chat.ts, "unread": chat.unread, "marked": chat.marked,
        "pinned": chat.pin > 0, "pin_ts": chat.pin, "archived": chat.archived, "muted": chat.mute != 0, "favorite": chat.favorite > 0,
        "preview": preview, "from_me": from_me, "status": status, "read_only": read_only(&chat.read_only), "verified": chat.verified,
    }
}

fn error(code: &str, cause: &str) -> String {
    let cause = if cause == OUT_OF_SYNC { tr(OUT_OF_SYNC) } else { cause };
    let what = match code {
        "connect" => return format!("{}: {cause}", tr("couldn't connect to WhatsApp")),
        "import_refused" => {
            return tr("WhatsApp refused the earlier session; link this device again, your messages stay").to_owned();
        }
        "account_busy" => {
            return format!("{} ({cause})", tr("another window or program uses this account; close it and start again"));
        }
        "import_halted" => {
            return format!(
                "{}: {cause}",
                tr("Couldn't bring the session over from the earlier version; nothing was changed")
            );
        }
        "import_failed" => {
            return tr("The earlier session could not be read; link this device again, your messages stay").to_owned();
        }
        "logout" => "couldn't log out: ",
        "send" | "sticker" | "send_file" => "couldn't send: ",
        "react" => "couldn't react: ",
        "vote" => "couldn't vote: ",
        "edit" => "couldn't edit: ",
        "revoke" => "couldn't delete for everyone: ",
        "delete_for_me" => "couldn't delete on other devices: ",
        "forward" => "couldn't forward: ",
        "sticker_fav" => "couldn't update favorite stickers: ",
        "forward_some" => return tr("Some messages can't be forwarded").to_owned(),
        "pin_limit" => return tr("You can only pin up to 3 chats").to_owned(),
        "unsynced" => {
            return tr("out of sync with your phone; asked it for a new copy, try again in a moment").to_owned();
        }
        "archive" => return format!("{}: {cause}", tr("couldn't archive")),
        "pin" => return format!("{}: {cause}", tr("couldn't pin")),
        "unread" => return format!("{}: {cause}", tr("couldn't mark as unread")),
        "mute" => return format!("{}: {cause}", tr("couldn't mute")),
        "favorite" => return format!("{}: {cause}", tr("couldn't update favorites")),
        "clear" => return format!("{}: {cause}", tr("couldn't clear the chat")),
        "delete_chat" => return format!("{}: {cause}", tr("couldn't delete the chat")),
        code => {
            return code.strip_prefix("read_only_").map_or_else(|| cause.to_owned(), |code| read_only(code).to_owned());
        }
    };
    format!("{}{cause}", tr(what))
}

fn member_name(member: &Value, me: &str) -> String {
    let (saved, push, phone) = (member.str("name"), member.str("push"), member.str("phone"));
    match saved {
        "" if member.bool("me") => tr("You").to_owned(),
        "" if !push.is_empty() => format!("~{push}"),
        "" if !phone.is_empty() => format!("+{phone}"),
        saved => name(member.str("jid"), saved, me),
    }
}

fn profile(profile: &Value, me: &str) -> Value {
    let mut out = obj! {"t": "profile", "chat": profile.str("chat")};
    let known = |key: &str| profile.get(key).filter(|value| **value != Value::Null).cloned();
    for key in [
        "phone",
        "about",
        "error",
        "created",
        "business",
        "biz",
        "category",
        "address",
        "email",
        "description",
        "website",
        "hours",
        "tz",
        "maps",
    ] {
        if let Some(value) = known(key) {
            out.extend(Value::Obj(vec![(key.into(), value)]));
        }
    }
    let title = profile.str("name");
    let push = profile.str("push").trim_start_matches('~');
    let phone = profile.str("phone");
    let title = if !title.is_empty() {
        title.to_owned()
    } else if !push.is_empty() {
        push.to_owned()
    } else if !phone.is_empty() {
        format!("+{phone}")
    } else {
        jid(profile.str("chat")).map(|jid| jid.user).unwrap_or_default()
    };
    out.put("name", title);
    if profile.bool("official") {
        out.put("about", tr("Official WhatsApp account"));
    } else if !profile.bool("group") {
        out.put("push_name", push);
    }
    if let Some(Value::Arr(members)) = profile.get("members") {
        let members: Vec<Value> = members
            .iter()
            .map(|member| {
                obj! {
                    "jid": member.str("jid"), "name": member_name(member, me), "phone": member.str("phone"),
                    "admin": member.bool("admin"), "me": member.bool("me"),
                }
            })
            .collect();
        out.put("members", members);
    }
    out
}

const PLAIN: &[&str] = &["chat_subs", "sticker_fav", "msg_info", "members"];

pub fn write(event: &Event<'_>, me: &str) -> Option<Value> {
    Some(match event {
        Event::State(state, account) => match state {
            State::Connecting => obj! {"t": "connecting", "name": &account.name, "me": &account.phone},
            State::Ready => obj! {"t": "ready", "name": &account.name, "me": &account.phone},
            State::Paired => obj! {"t": "paired"},
            State::LoggedOut => obj! {"t": "logged_out"},
            _ => return None,
        },
        Event::Me(account) => obj! {"t": "ready", "name": &account.name, "me": &account.phone},
        Event::Qr { code, .. } => obj! {"t": "qr", "code": *code},
        Event::Sync { progress, .. } => obj! {"t": "sync", "progress": *progress},
        Event::Chats { all, .. } => obj! {"t": "chats", "chats": all.iter().map(chat).collect::<Vec<_>>()},
        Event::History { chat, msgs: list, .. } => obj! {"t": "history", "chat": *chat, "msgs": msgs(list, me)},
        Event::Unread { chat, msgs: list } => obj! {"t": "unread", "chat": *chat, "msgs": msgs(list, me)},
        Event::Message { msg: one, new } => obj! {"t": "message", "msg": msg(one, me), "new"?: *new},
        Event::Status { status, .. } if *status < 1 => return None,
        Event::Status { chat, ids, status } => {
            obj! {"t": "status", "chat": *chat, "ids": ids.to_vec(), "status": (*status).min(3)}
        }
        Event::Removed { chat, ids, deleted, .. } => {
            obj! {"t": "removed", "chat": *chat, "ids": ids.to_vec(), "deleted"?: deleted.text()}
        }
        Event::Cleared { chat, deleted } => obj! {"t": "cleared", "chat": *chat, "deleted": *deleted},
        Event::Read { chat } => obj! {"t": "read", "chat": *chat},
        Event::Merged { from, into } => obj! {"t": "merged", "chat": *from, "into": *into},
        Event::Typing { chat, jid, who, state } => {
            obj! {"t": "typing", "chat": *chat, "from": *jid, "who": name(jid, who, me), "on": *state != "paused"}
        }
        Event::Avatar { jid, path, .. } => obj! {"t": "avatar", "chat": *jid, "path": *path},
        Event::Photo { chat, path, failed } => {
            obj! {"t": "photo", "chat": *chat, "path": *path, "error"?: if *failed { tr("couldn't load the photo") } else { "" }}
        }
        Event::ProfileSet { what, text, error } => {
            let error = match *error {
                "invalid name" => tr("invalid name"),
                "invalid about" => tr("invalid about"),
                "business name" => tr("on a business account the name can only be changed on the phone"),
                "not saved" => tr("couldn't save"),
                "invalid image" => tr("couldn't read the image"),
                error => error,
            };
            obj! {"t": "profile_set", "what": *what, "text"?: *text, "error"?: error}
        }
        Event::Profile(value) => profile(value, me),
        Event::Media { chat, id, file } => match file {
            File::Here(path) => obj! {"t": "media", "chat": *chat, "id": *id, "path": *path},
            File::Failed(_) => obj! {"t": "media", "chat": *chat, "id": *id, "error": tr("Media unavailable")},
            File::Skipped => return None,
        },
        Event::Thumb { chat, id, path } => obj! {"t": "thumb", "chat": *chat, "id": *id, "path": *path},
        Event::Search { query, contacts, msgs: list, number, .. } => {
            obj! {"t": "search", "query": *query, "contacts": contacts.clone(), "messages": msgs(list, me), "number"?: number}
        }
        Event::Error { code, text, fatal } => obj! {"t": "error", "text": error(code, text), "fatal"?: *fatal},
        Event::Plain("chat_subs", fields) => {
            let mut subs = fields.get("subs").cloned().unwrap_or_default();
            if let Value::Obj(subs) = &mut subs {
                for (_, text) in subs {
                    if let Value::Str(text) = text {
                        *text = text.replace("\0you", tr("You"));
                    }
                }
            }
            obj! {"t": "chat_subs", "subs": subs}
        }
        Event::Plain(t, fields) if PLAIN.contains(t) => {
            let mut event = obj! {"t": *t};
            event.extend(fields.clone());
            event
        }
        _ => return None,
    })
}
