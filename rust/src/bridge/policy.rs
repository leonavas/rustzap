//! What a profile with `admit` checks before a command runs. The other processes that share the app can write commands too.

use std::path::Path;

use crate::{Jid, Server};

use crate::bridge::actions::collection_of;
use crate::bridge::dialect::Cmd;
use crate::bridge::engine::Bridge;
use crate::bridge::event::{Event, File};
use crate::bridge::files;
use crate::bridge::json::obj;
use crate::bridge::model::{Msg, poll_options};
use crate::bridge::names::{digits, jid};
use crate::bridge::people::looks_like_phone;
use crate::bridge::picture;
use crate::bridge::send::INLINE;
use crate::bridge::storage::By;
use crate::bridge::time::now;

const MAX_TEXT: usize = 16384;
const EDIT_TIME: i64 = 900;
const REVOKE_TIME: i64 = 48 * 3600;

/// An id that WhatsApp could have made.
pub fn well_formed(text: &str) -> Option<Jid> {
    let (user, server) = text.split_once('@')?;
    let (group, most) = match server {
        "s.whatsapp.net" | "lid" | "bot" => (false, 20),
        "g.us" => (true, 40),
        _ => return None,
    };
    let good = !user.is_empty()
        && user.len() <= most
        && user.bytes().all(|byte| byte.is_ascii_digit() || (group && byte == b'-'));
    if good { jid(text) } else { None }
}

fn no_repeats<'a>(items: impl Iterator<Item = &'a String>) -> bool {
    let mut seen = std::collections::HashSet::new();
    items.into_iter().all(|item| seen.insert(item))
}

fn valid_vote(msg: &Msg, picked: &[String]) -> bool {
    let (options, multi) = poll_options(&msg.x);
    (picked.len() <= 1 || multi) && no_repeats(picked.iter()) && picked.iter().all(|option| options.contains(option))
}

impl Bridge {
    pub fn known(&'static self, chat: &str) -> bool {
        !chat.is_empty() && self.db.exists("SELECT 1 FROM chats WHERE jid = ?", [chat])
    }

    fn peer(&'static self, chat: &str) -> bool {
        well_formed(chat).is_some() || self.known(chat)
    }

    /// Receipts of a hidden id come under its number when that is known, so a new chat must not start under the id.
    pub fn reachable(&'static self, chat: &str) -> bool {
        if self.known(chat) {
            return true;
        }
        well_formed(chat).is_some_and(|person| {
            person.user.len() >= 8
                && self.norm(&person) == person
                && (person.server == Server::Lid || (person.server == Server::User && person.user.len() <= 15))
        })
    }

    pub fn in_outbox(&'static self, path: &str, limit: u64) -> bool {
        let Some(outbox) = self.profile.outbox.and_then(std::env::var_os).filter(|dir| !dir.is_empty()) else {
            return false;
        };
        let path = Path::new(path);
        let plain = path.components().collect::<std::path::PathBuf>().as_os_str() == path.as_os_str();
        plain
            && path.file_name().is_some()
            && path.parent() == Some(Path::new(&outbox))
            && std::fs::symlink_metadata(path).is_ok_and(|file| file.is_file() && (1..=limit).contains(&file.len()))
    }

    pub fn admit(&'static self, cmd: &mut Cmd) -> bool {
        let refuse = |code: &str| {
            self.fail(code, "");
            false
        };
        let online = || self.cli.is_logged_in() && self.cli.is_connected();
        match cmd.c.as_str() {
            "chats" | "stickers" | "contacts" | "chat_subs" | "logout" | "agent" => true,
            "starred" => cmd.chat.is_empty() || self.peer(&cmd.chat),
            "history" => {
                cmd.limit = cmd.limit.clamp(0, 2000);
                self.peer(&cmd.chat) && cmd.before >= 0 && cmd.before_id.len() <= 128
            }
            "older" => {
                let good = self.known(&cmd.chat) && self.cli.is_connected();
                if !good {
                    self.emit(&Event::Plain("older", obj! {"chat": &cmd.chat, "asked": false}));
                }
                good
            }
            "unread" => {
                cmd.limit = if cmd.limit <= 0 { 3 } else { cmd.limit.min(50) };
                self.peer(&cmd.chat)
            }
            "search" => cmd.text.len() <= 1024 && (cmd.chat.is_empty() || self.peer(&cmd.chat)),
            "media_list" => {
                if cmd.kind.is_empty() {
                    cmd.kind = "media".to_owned();
                }
                self.peer(&cmd.chat) && matches!(cmd.kind.as_str(), "media" | "docs" | "links")
            }
            "profile" | "avatar" => self.peer(&cmd.chat),
            "subscribe" => self.peer(&cmd.chat) && self.cli.is_logged_in(),
            "presence" => matches!(cmd.state.as_str(), "available" | "unavailable"),
            "typing" => {
                matches!(cmd.state.as_str(), "composing" | "recording" | "paused")
                    && self.cli.is_logged_in()
                    && self.reachable(&cmd.chat)
                    && self.read_only(&cmd.chat).is_empty()
            }
            "read" => !cmd.chat.is_empty() && !cmd.id.is_empty() && online(),
            "chat_action" => {
                if !self.allow_chat_action(cmd) {
                    return refuse("chat_action");
                }
                self.action_ready(&cmd.action)
            }
            "react" | "vote" | "edit" | "delete_msgs" | "forward" | "star" | "sticker_fav" | "msg_info" => {
                self.allow_message_action(cmd) || refuse("message_action")
            }
            "link_preview" => {
                let good = cmd.text.len() <= 2048 && !crate::bridge::content::web_url(&cmd.text).is_empty();
                if !good {
                    self.emit(&Event::Plain("link_preview", obj! {"url": &cmd.text}));
                }
                good
            }
            "send" | "send_file" | "send_sticker" => {
                cmd.ask.clear();
                let good = self.allow_send(cmd);
                if !good {
                    self.send_result(cmd, false);
                }
                good
            }
            "download" | "play" => self.allow_media(cmd),
            "seek" => (0.0..=86400.0).contains(&cmd.pos),
            "speed" => [1.0, 1.5, 2.0].contains(&cmd.speed),
            "pause" | "resume" | "stop" => true,
            "set_name" | "set_about" | "set_photo" => {
                (self.cli.is_logged_in() && self.allow_profile(cmd)) || refuse(&cmd.c)
            }
            "pair_phone" => {
                let number = digits(&cmd.phone);
                if cmd.phone.len() > 32
                    || !looks_like_phone(&cmd.phone)
                    || !(8..=15).contains(&number.len())
                    || number.starts_with('0')
                {
                    return refuse("pair_phone_number");
                }
                (!self.stored() && self.cli.is_connected()) || refuse("pair_phone")
            }
            "notify" => self.allow_notice(cmd),
            _ => false,
        }
    }

    /// Stops a change that WhatsApp would refuse before it changes anything here: a clear or a delete has no way back.
    fn action_ready(&'static self, action: &str) -> bool {
        if collection_of(action).is_none_or(|name| self.synced(name)) {
            return true;
        }
        self.fail("unsynced", "");
        self.later("unsynced", |bridge| bridge.repair_missing());
        false
    }

    pub fn allow_chat_action(&'static self, cmd: &Cmd) -> bool {
        self.cli.is_logged_in()
            && self.cli.is_connected()
            && self.known(&cmd.chat)
            && match cmd.action.as_str() {
                "archive" | "unarchive" | "pin" | "unpin" | "read" | "unread" | "unmute" | "favorite"
                | "unfavorite" | "clear" | "delete" => true,
                "mute" => (0..=366 * 86400).contains(&cmd.secs),
                _ => false,
            }
    }

    pub fn allow_message_action(&'static self, cmd: &Cmd) -> bool {
        let one = std::slice::from_ref(&cmd.id);
        let ids = match cmd.c.as_str() {
            "react" | "vote" | "edit" | "sticker_fav" | "msg_info" => one,
            _ => &cmd.ids,
        };
        let fits = match cmd.c.as_str() {
            "star" => matches!(cmd.action.as_str(), "star" | "unstar"),
            "forward" => {
                (1..=5).contains(&cmd.to.len())
                    && no_repeats(cmd.to.iter())
                    && cmd.to.iter().all(|chat| self.known(chat) && self.read_only(chat).is_empty())
            }
            _ => true,
        };
        let numbered = (1..=50).contains(&ids.len()) && no_repeats(ids.iter()) && ids.iter().all(|id| !id.is_empty());
        fits && numbered
            && !cmd.chat.is_empty()
            && self.cli.is_logged_in()
            && ids.iter().all(|id| self.allow_on(cmd, id))
    }

    fn allow_on(&'static self, cmd: &Cmd, id: &str) -> bool {
        let Some(msg) = self.load(&cmd.chat, id) else { return false };
        if cmd.c == "delete_msgs" && !cmd.everyone {
            return true;
        }
        if matches!(msg.kind.as_str(), "revoked" | "system" | "call") {
            return false;
        }
        if msg.deleted != By::Nobody && matches!(cmd.c.as_str(), "react" | "vote" | "edit" | "delete_msgs") {
            return false;
        }
        let age = now() - msg.ts;
        let may_write = || self.read_only(&cmd.chat).is_empty();
        match cmd.c.as_str() {
            "msg_info" => msg.from_me,
            "react" => cmd.text.len() <= 128 && may_write(),
            "vote" => msg.kind == "poll" && valid_vote(&msg, &cmd.options) && may_write(),
            "edit" => {
                msg.from_me
                    && msg.status > 0
                    && age < EDIT_TIME
                    && !cmd.text.trim().is_empty()
                    && cmd.text.len() <= MAX_TEXT
                    && matches!(msg.kind.as_str(), "text" | "image" | "video" | "document")
                    && may_write()
            }
            "sticker_fav" => {
                msg.kind == "sticker"
                    && matches!(cmd.action.as_str(), "check" | "favorite" | "unfavorite")
                    && self.sticker_of(&cmd.chat, id).is_some()
            }
            "delete_msgs" => msg.from_me && age < REVOKE_TIME && msg.status >= 0,
            "forward" => {
                msg.kind != "view_once"
                    && (msg.forwarded < 5 || cmd.to.len() == 1)
                    && self.forward_source(&cmd.chat, id).is_some()
            }
            _ => true,
        }
    }

    pub fn valid_reply(&'static self, chat: &str, id: &str) -> bool {
        id.is_empty()
            || self.load(chat, id).is_some_and(|msg| {
                msg.deleted == By::Nobody && !matches!(msg.kind.as_str(), "view_once" | "revoked" | "system" | "call")
            })
    }

    pub fn allow_send(&'static self, cmd: &mut Cmd) -> bool {
        if !self.cli.is_logged_in() || !self.reachable(&cmd.chat) || !self.valid_reply(&cmd.chat, &cmd.reply) {
            return false;
        }
        match cmd.c.as_str() {
            "send" => {
                // Only a preview that was read here goes out, whatever the command carries.
                cmd.preview = self.known_preview(cmd.preview.str("url")).map(|preview| preview.value()).into();
                !cmd.text.is_empty() && cmd.text.len() <= MAX_TEXT
            }
            "send_sticker" => !cmd.id.is_empty() || !cmd.name.is_empty(),
            _ => {
                cmd.temp = false;
                self.in_outbox(&cmd.path, self.profile.max_file)
                    && Path::new(&cmd.name).file_name().is_some_and(|name| name == cmd.name.as_str())
                    && cmd.caption.len() <= 4096
                    && (cmd.kind == "document" || INLINE.iter().any(|(kind, _)| *kind == cmd.kind))
                    && (cmd.caption.is_empty() || !matches!(cmd.kind.as_str(), "audio" | "ptt" | "sticker"))
            }
        }
    }

    fn allow_media(&'static self, cmd: &mut Cmd) -> bool {
        let refuse = |file: File<'_>| {
            self.emit(&Event::Media { chat: &cmd.chat, id: &cmd.id, file });
            false
        };
        let msg = self.load(&cmd.chat, &cmd.id).filter(|msg| msg.kind != "view_once" && msg.kind != "revoked");
        let Some(media) = msg.and_then(|msg| msg.media).filter(|media| media.size <= self.profile.max_file) else {
            return refuse(File::Failed("unavailable"));
        };
        if cmd.c == "download" {
            let small = matches!(media.kind.as_str(), "image" | "sticker") && (1..=8 << 20).contains(&media.size);
            return !cmd.auto || small || refuse(File::Skipped);
        }
        if media.kind != "audio" || !files::exists(media.file.as_ref()) {
            return refuse(File::Failed("unavailable"));
        }
        if ![1.5, 2.0].contains(&cmd.speed) {
            cmd.speed = 1.0;
        }
        if !(0.0..=86400.0).contains(&cmd.pos) {
            cmd.pos = 0.0;
        }
        true
    }

    fn allow_profile(&'static self, cmd: &mut Cmd) -> bool {
        match cmd.c.as_str() {
            "set_name" => cmd.text.len() <= 4 * 25 && !cmd.text.chars().any(char::is_control),
            "set_about" => cmd.text.len() <= 4 * 139,
            _ => {
                if cmd.text.is_empty() {
                    cmd.text = std::mem::take(&mut cmd.path);
                }
                cmd.text.is_empty()
                    || (self.in_outbox(&cmd.text, 32 << 20)
                        && picture::file_header(Path::new(&cmd.text)).is_some_and(|size| {
                            (1..=64_000_000).contains(&(u64::from(size.width) * u64::from(size.height)))
                        }))
            }
        }
    }

    /// Where the picture of somebody is kept. It is asked for too, as it may not be there yet.
    fn face(&'static self, person: &str) -> String {
        self.want_avatar(person.to_owned(), false);
        files::text(&self.avatar_file(person))
    }

    fn allow_notice(&'static self, cmd: &mut Cmd) -> bool {
        if cmd.title.len() > 1024 || cmd.text.len() > 4096 {
            return false;
        }
        let old = std::mem::take(cmd);
        *cmd = Cmd {
            c: old.c,
            app: self.profile.notice_name.to_owned(),
            title: old.title,
            text: old.text,
            quiet: old.quiet,
            ..Cmd::default()
        };
        if self.known(&old.chat) {
            if self.live(&old.chat, &old.id) {
                cmd.id = old.id;
            }
            cmd.icon = self.face(&old.chat);
            if old.chat.ends_with("@g.us") && well_formed(&old.from).is_some() {
                cmd.path = std::mem::replace(&mut cmd.icon, self.face(&old.from));
            }
            cmd.chat = old.chat;
        }
        true
    }
}
