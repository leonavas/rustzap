use crate::bridge::event::{Account, Event, File, State};
use crate::bridge::json::Value;
use crate::bridge::json::obj;
use crate::bridge::model::{Chat, Media, Msg, people};
use crate::bridge::qr;

fn account(account: &Account) -> Value {
    if account.jid.is_empty() {
        return Value::Null;
    }
    obj! {
        "jid": &account.jid, "phone": &account.phone, "name": &account.name, "lid": &account.lid,
        "business": !account.business.is_empty(), "businessName": &account.business,
    }
}

fn media(media: &Media) -> Value {
    obj! {
        "paired_image"?: media.paired_image, "kind": &media.kind, "mime"?: &media.mime, "secs"?: media.seconds, "ptt"?: media.ptt,
        "w"?: media.width, "h"?: media.height, "thumb"?: &media.thumb, "gif"?: media.gif, "file"?: &media.file, "size"?: media.size,
        "name"?: &media.name, "pages"?: media.pages, "wave"?: media.wave.iter().map(|level| i64::from(*level)).collect::<Vec<_>>(),
        "animated"?: media.animated,
    }
}

pub fn msg(msg: &Msg) -> Value {
    let quote = msg.quote.as_ref().map(|quote| {
        obj! {"id": &quote.id, "from": &quote.from, "name": &quote.name, "kind": &quote.kind, "text"?: &quote.text, "thumb"?: &quote.thumb}
    });
    let mentions: Vec<Value> = msg
        .mentions
        .iter()
        .map(|mention| {
            obj! {"user": &mention.user, "jid": &mention.jid, "name": &mention.name, "me"?: mention.me, "all"?: mention.all}
        })
        .collect();
    let reactions: Vec<Value> = msg
        .reactions
        .iter()
        .map(|reaction| obj! {"emoji": &reaction.emoji, "count": reaction.by.len(), "mine"?: reaction.mine, "by": people(&reaction.by)})
        .collect();
    let votes: Vec<Value> = msg
        .votes
        .iter()
        .map(|vote| obj! {"count": vote.by.len(), "mine"?: vote.mine, "by"?: people(&vote.by)})
        .collect();
    obj! {
        "chat": &msg.chat, "id": &msg.id, "sender": &msg.sender, "name": &msg.name, "from_me": msg.from_me, "ts": msg.ts,
        "expires_at"?: msg.expires_at, "kind": &msg.kind, "text"?: &msg.text, "edited"?: msg.edited, "status": msg.status,
        "fwd"?: msg.forwarded, "star"?: msg.starred, "deleted"?: msg.deleted.text(), "quote"?: quote, "mentions"?: mentions, "reactions"?: reactions, "votes"?: votes,
        "media"?: msg.media.as_ref().map(media), "x"?: &msg.x, "card"?: &msg.card,
    }
}

fn msgs(list: &[Msg]) -> Value {
    Value::Arr(list.iter().map(msg).collect())
}

fn chat(chat: &Chat) -> Value {
    let last = chat.last.as_ref().map(|last| {
        let x = if matches!(last.kind.as_str(), "system" | "call" | "poll" | "view_once" | "contact" | "event") { &last.x } else { &Value::Null };
        obj! {
            "expires_at"?: last.expires_at, "id": &last.id, "from_me": last.from_me, "status": last.status, "kind": &last.kind,
            "text"?: &last.text, "who"?: &last.who, "secs"?: last.seconds, "file"?: &last.file, "x"?: x, "deleted"?: last.deleted.text(),
        }
    });
    obj! {
        "jid": &chat.jid, "name": &chat.name, "kind": chat.kind, "phone"?: &chat.phone, "ts": chat.ts, "unread": chat.unread,
        "marked"?: chat.marked, "pin"?: chat.pin, "archived"?: chat.archived, "mute"?: chat.mute, "fav"?: chat.favorite,
        "ro"?: &chat.read_only, "verified"?: chat.verified, "last"?: last,
    }
}

pub fn write(event: &Event<'_>) -> Option<Value> {
    Some(match event {
        Event::State(state, me) => {
            let name = match state {
                State::Starting => "starting",
                State::Connecting => "connecting",
                State::Pairing => "pairing",
                State::QrTimeout => "qr_timeout",
                State::Paired => "paired",
                State::Ready => "ready",
                State::Offline => "offline",
                State::Replaced => "replaced",
                State::LoggedOut => "logged_out",
            };
            obj! {"t": "state", "state": name, "me"?: account(me)}
        }
        Event::Refused { why, until } => obj! {"t": "state", "state": "refused", "why": *why, "until": *until},
        Event::Me(me) => obj! {"t": "me", "me": account(me)},
        Event::Qr { code, timeout } => obj! {"t": "qr", "code": *code, "rows": qr::rows(code)?, "timeout": *timeout},
        Event::PairCode { code, phone } => obj! {"t": "pair_code", "code": *code, "phone": *phone},
        Event::Sync { progress, kind } => obj! {"t": "sync", "progress": *progress, "type": *kind},
        Event::OfflineSync { total, done } => obj! {"t": "offline_sync", "total": *total, "done": *done},
        Event::Chats { full, all, changed, gone } => {
            let changed: Vec<Value> = changed.iter().filter_map(|index| all.get(*index)).map(chat).collect();
            obj! {"t": "chats", "full": *full, "chats": changed, "gone": gone.clone()}
        }
        Event::History { chat, msgs: list, more, page } => {
            obj! {"t": "history", "chat": *chat, "msgs": msgs(list), "more": *more, "page": *page}
        }
        Event::Unread { chat, msgs: list } => obj! {"t": "unread", "chat": *chat, "msgs": msgs(list)},
        Event::Message { msg: one, new } => obj! {"t": "message", "msg": msg(one), "new": *new},
        Event::Status { chat, ids, status } => {
            obj! {"t": "status", "chat": *chat, "ids": ids.to_vec(), "status": *status}
        }
        Event::Removed { chat, ids, expired, deleted } => {
            obj! {"t": "removed", "chat": *chat, "ids": ids.to_vec(), "expired"?: *expired, "deleted"?: deleted.text()}
        }
        Event::Cleared { chat, deleted } => obj! {"t": "cleared", "chat": *chat, "deleted": *deleted},
        Event::Read { .. } => return None,
        Event::Merged { into, .. } => obj! {"t": "refresh", "chat": *into},
        Event::Refresh { chat, older } => obj! {"t": "refresh", "chat": *chat, "older"?: *older},
        Event::Typing { chat, jid, who, state } => {
            obj! {"t": "typing", "chat": *chat, "jid": *jid, "who": *who, "state": *state}
        }
        Event::Avatar { jid, path, changed } => obj! {"t": "avatar", "jid": *jid, "path": *path, "changed"?: *changed},
        Event::Photo { chat, path, failed } => {
            obj! {"t": "photo", "chat": *chat, "path": *path, "error"?: if *failed { "unavailable" } else { "" }}
        }
        Event::ProfileSet { what, error, .. } if !error.is_empty() => {
            obj! {"t": "error", "code": format!("set_{what}"), "text": *error}
        }
        Event::ProfileSet { what: "about", text, .. } => obj! {"t": "about", "about": *text},
        Event::ProfileSet { what: "photo", text, .. } => obj! {"t": "photo_set", "removed": *text == "removed"},
        Event::ProfileSet { .. } => return None,
        Event::Profile(profile) => {
            let mut event = obj! {"t": "profile"};
            event.extend(profile.clone());
            event
        }
        Event::Media { chat, id, file } => {
            let mut event = obj! {"t": "media", "chat": *chat, "id": *id};
            match file {
                File::Here(path) => event.put("path", *path),
                File::Failed(why) => event.put("error", *why),
                File::Skipped => event.put("skipped", true),
            }
            event
        }
        Event::Thumb { chat, id, path } => obj! {"t": "thumb", "chat": *chat, "id": *id, "path": *path},
        Event::Search { query, chat, contacts, msgs: list, number } => obj! {
            "t": "search", "query": *query, "chat": *chat, "contacts": contacts.clone(), "messages": msgs(list), "number"?: number,
        },
        Event::List { t, chat, kind, msgs: list } => obj! {"t": *t, "chat": *chat, "kind"?: *kind, "msgs": msgs(list)},
        Event::Error { code, text, fatal } => obj! {"t": "error", "code": *code, "text": *text, "fatal"?: *fatal},
        Event::Plain(t, fields) => {
            let mut event = obj! {"t": *t};
            event.extend(fields.clone());
            event
        }
    })
}
