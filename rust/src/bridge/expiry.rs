//! Messages that disappear, and who may change a message.

use std::collections::HashMap;
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::Jid;
use crate::proto::common::MessageKey;
use crate::proto::e2e::{
    ContextInfo, ExtendedTextMessage, KeepInChatMessage, KeepType, Message, ProtocolMessage, ProtocolMessageType,
};
use crate::proto::web::WebMessageInfo;
use crate::types::MessageInfo;
use rusqlite::{OptionalExtension as _, params};

use crate::bridge::content::context_slot;
use crate::bridge::engine::Bridge;
use crate::bridge::event::Event;
use crate::bridge::files;
use crate::bridge::json::Value;
use crate::bridge::json::obj;
use crate::bridge::model::part_of;
use crate::bridge::names::jid;
use crate::bridge::out::lock;
use crate::bridge::storage::{By, Schema};
use crate::bridge::time::now;

#[derive(Default)]
pub struct Clock {
    changed: Mutex<bool>,
    wake: Condvar,
}

const BATCH: usize = 500;

pub fn earlier(left: i64, right: i64) -> i64 {
    match (left > 0, right > 0) {
        (true, true) => left.min(right),
        (true, false) => left,
        _ => right.max(0),
    }
}

/// A bad timestamp counts as now.
pub fn deadline(ts: i64, seconds: u32) -> i64 {
    match seconds {
        0 => 0,
        seconds => (if ts <= 0 || ts > now() { now() } else { ts }) + i64::from(seconds),
    }
}

pub fn history_deadline(web: &WebMessageInfo, ts: i64) -> i64 {
    let now = now() as u64;
    let stated = web.ephemeral_expiration_timestamp.unwrap_or(0);
    let stated = if stated > now + u64::from(u32::MAX) { now } else { stated } as i64;
    let start =
        web.ephemeral_start_timestamp.filter(|start| (1..=now).contains(start)).map_or(ts, |start| start as i64);
    earlier(stated, deadline(start, web.ephemeral_duration.unwrap_or(0)))
}

pub fn forget_quote(context: &mut ContextInfo) {
    context.quoted_message = None;
    context.participant = None;
    context.stanza_id = None;
}

impl Bridge {
    pub fn live(&'static self, chat: &str, id: &str) -> bool {
        self.db.exists("SELECT 1 FROM messages WHERE chat = ? AND id = ? AND {live}", [chat, id])
    }

    pub fn expired(&'static self, chat: &str, id: &str) -> bool {
        self.db.exists(
            "SELECT 1 FROM messages WHERE chat = ? AND id = ? AND (kind = 'expired' OR (expires_at > 0 AND expires_at <= unixepoch()))",
            [chat, id],
        )
    }

    /// Expired, or hidden from the app: no reply may show it.
    pub fn gone(&'static self, chat: &str, id: &str) -> bool {
        self.expired(chat, id)
            || self.db.exists(
                &format!("SELECT 1 FROM messages WHERE chat = ? AND id = ? AND NOT ({})", self.db.shown),
                [chat, id],
            )
    }

    pub fn strip_expired_quote(&'static self, chat: &str, message: &mut Message) {
        if let Some(context) = context_slot(message).and_then(Option::as_mut)
            && context.stanza_id.as_ref().is_some_and(|id| !id.is_empty() && self.gone(chat, id))
        {
            forget_quote(context);
        }
    }

    /// Old versions kept the timer only inside the media.
    pub fn recover_expiry(&'static self) {
        if !self.db.meta("expiry_migration").is_empty() {
            return;
        }
        let done = self.db.transaction(|db| {
            let mut due = Vec::new();
            let mut statement = db
                .prepare("SELECT chat, id, ts, proto FROM messages JOIN media USING (chat, id) WHERE expires_at = 0")?;
            let mut rows = statement.query([])?;
            while let Some(row) = rows.next()? {
                let blob: Option<Vec<u8>> = row.get(3)?;
                let seconds = part_of(blob.as_deref()).and_then(|part| part.context_info()?.expiration).unwrap_or(0);
                if seconds > 0 {
                    due.push((row.get::<_, String>(0)?, row.get::<_, String>(1)?, deadline(row.get(2)?, seconds)));
                }
            }
            for (chat, id, at) in due {
                db.execute(
                    "UPDATE messages SET expires_at = ? WHERE chat = ? AND id = ? AND expires_at = 0",
                    params![at, chat, id],
                )?;
            }
            Ok(())
        });
        match done {
            Ok(()) => self.db.set_meta("expiry_migration", "1"),
            Err(error) => log::error!("expiry migration: {error}"),
        }
    }

    pub fn disappearing(&'static self, chat: &str) -> (u32, i64) {
        let setting = Value::parse(&self.db.meta(&format!("disappearing:{chat}"))).unwrap_or_default();
        (u32::try_from(setting.int("seconds")).unwrap_or(0), setting.int("ts"))
    }

    pub fn set_disappearing(&'static self, chat: &str, seconds: u32, ts: i64) {
        if ts > 0 && ts <= now() + 300 && self.disappearing(chat).1 <= ts {
            self.db.set_meta(&format!("disappearing:{chat}"), &obj! {"seconds": seconds, "ts": ts}.to_string());
        }
    }

    /// Puts the chat's timer on a message to send, and gives its deadline.
    pub fn outgoing_deadline(&'static self, chat: &str, message: &mut Message, ts: i64) -> i64 {
        let (seconds, since) = self.disappearing(chat);
        if seconds == 0 {
            return 0;
        }
        if let Some(text) = message.conversation.take() {
            message.extended_text_message =
                Some(Box::new(ExtendedTextMessage { text: Some(text), ..ExtendedTextMessage::default() }));
        }
        if let Some(slot) = context_slot(message) {
            let context = slot.get_or_insert_default();
            context.expiration = Some(seconds);
            context.ephemeral_setting_timestamp = Some(since);
        }
        deadline(ts, seconds)
    }

    /// Anybody in the chat can keep a message. Only its author, who kept it, and the user can undo that: with an undo,
    /// a message goes away for good.
    ///
    /// The deadline waits in `kept`: the row filter, also that of the Go bridge, only knows `expires_at`.
    pub fn keep(&'static self, info: &MessageInfo, chat: &str, by: &str, change: &KeepInChatMessage) {
        let Some(key) = change.key.as_deref().filter(|key| self.is_of_chat(&info.source.chat, key)) else { return };
        let id = key.id.as_deref().unwrap_or("");
        let changed = match change.keep_type {
            Some(KeepType::KEEP_FOR_ALL) => self.db.exec(
                "UPDATE messages SET kept = expires_at, kept_by = ?, expires_at = 0
                WHERE chat = ? AND id = ? AND expires_at > unixepoch() AND kind != 'expired'",
                [by, chat, id],
            ),
            Some(KeepType::UNDO_KEEP_FOR_ALL) => {
                let owners = self.db.one(
                    "SELECT sender, kept_by FROM messages WHERE chat = ? AND id = ? AND kept > 0",
                    [chat, id],
                    |row| Ok([row.get::<_, String>(0)?, row.get::<_, String>(1)?]),
                );
                let may = |owners: [String; 2]| {
                    info.source.is_from_me || owners.iter().any(|owner| self.same_sender(owner, &info.source.sender))
                };
                if owners.is_some_and(may) {
                    self.db.exec("UPDATE messages SET expires_at = kept, kept = 0, kept_by = '' WHERE chat = ? AND id = ? AND kept > 0", [chat, id])
                } else {
                    0
                }
            }
            _ => 0,
        };
        if changed == 0 {
            return;
        }
        self.wake_clock();
        self.touch_chats();
        self.emit_msg(chat, id);
    }

    pub fn wake_clock(&'static self) {
        *lock(&self.clock.changed) = true;
        self.clock.wake.notify_one();
    }

    /// Sleeps until the next deadline or the hourly sweep.
    pub fn clock_loop(&'static self) {
        let mut sweep = Instant::now();
        loop {
            if self.expire_messages() == BATCH {
                continue;
            }
            if Instant::now() >= sweep {
                self.sweep();
                sweep = Instant::now() + Duration::from_secs(3600);
            }
            let next: Option<i64> = self
                .db
                .one("SELECT min(expires_at) FROM messages WHERE expires_at > 0 AND kind != 'expired'", [], |row| {
                    row.get(0)
                })
                .flatten();
            let until = Duration::from_secs(next.map_or(3600, |next| (next - now()).clamp(1, 3600)) as u64);
            let until = self.show_waiting().map_or(until, |next| until.min(next));
            let until = until.min(sweep.saturating_duration_since(Instant::now()));
            let changed = lock(&self.clock.changed);
            let mut changed = self
                .clock
                .wake
                .wait_timeout_while(changed, until, |changed| !*changed)
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0;
            *changed = false;
        }
    }

    pub fn expire_messages(&'static self) -> usize {
        let _message = lock(&self.message_mu);
        let media = lock(&self.media_mu);
        let due = self.db.rows(
            "SELECT messages.chat, messages.id, COALESCE(media.mime, ''), media.proto FROM messages LEFT JOIN media USING (chat, id)
            WHERE expires_at > 0 AND expires_at <= unixepoch() AND messages.kind != 'expired' LIMIT 500",
            [],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?, row.get::<_, Option<Vec<u8>>>(3)?)),
        );
        let mut chats: HashMap<String, Vec<String>> = HashMap::new();
        let mut replies = Vec::new();
        for (chat, id, mime, blob) in &due {
            let done = self.db.transaction(|db| {
                let changed = self.db.bury(db, chat, id)?;
                let mut paths = vec![self.media_file(chat, id, mime)];
                if let Some(hash) = part_of(blob.as_deref()).and_then(|part| part.sticker_message?.file_sha256) {
                    let favorite = db
                        .query_row(
                            "SELECT 1 FROM fav_stickers WHERE hash = ?",
                            [crate::bridge::stickers::base64(&hash)],
                            |_| Ok(()),
                        )
                        .optional()?
                        .is_some();
                    if !favorite {
                        paths.push(self.sticker_file(&hash));
                    }
                }
                paths.extend(["thumb", "frame", "x", "link"].map(|what| self.thumb_file(chat, id, what)));
                for path in paths {
                    match std::fs::remove_file(&path) {
                        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                            return Err(rusqlite::Error::ToSqlConversionFailure(Box::new(error)));
                        }
                        _ => {}
                    }
                }
                Ok(changed)
            });
            match done {
                Ok(changed) => {
                    chats.entry(chat.clone()).or_default().push(id.clone());
                    replies.extend(changed.into_iter().map(|reply| (chat.clone(), reply)));
                }
                Err(error) => log::error!("expire: {error}"),
            }
        }
        let gone: usize = chats.values().map(Vec::len).sum();
        for (chat, ids) in chats {
            self.db.exec(
                "UPDATE chats SET last_ts = COALESCE((SELECT max(ts) FROM messages WHERE chat = ?1 AND {live}), 0),
                unread = min(unread, (SELECT count(*) FROM messages WHERE chat = ?1 AND from_me = 0 AND {live})), cleared = 1 WHERE jid = ?1",
                [&chat],
            );
            self.player.expire(&chat, &ids);
            self.downloads.forget(&chat, &ids);
            self.emit(&Event::Removed { chat: &chat, ids: &ids, expired: true, deleted: By::Nobody });
            self.touch_chats();
        }
        // The other schema marks the quote as expired, and its apps hide it by the `removed` event.
        if self.profile.schema == Schema::Labels {
            drop(media);
            for (chat, reply) in replies {
                self.emit_msg(&chat, &reply);
            }
        }
        gone
    }

    pub fn same_sender(&'static self, stored: &str, sender: &Jid) -> bool {
        !sender.user.is_empty() && jid(stored).is_some_and(|stored| self.norm(&stored) == self.norm(sender))
    }

    /// The sender may name a chat of two as they see it: by you.
    fn is_of_chat(&'static self, chat: &Jid, key: &MessageKey) -> bool {
        let chat = self.norm(chat);
        key.remote_jid.as_deref().filter(|remote| !remote.is_empty()).is_none_or(|remote| {
            jid(remote).is_some_and(|remote| self.norm(&remote) == chat || (!chat.is_group() && self.mine(&remote)))
        })
    }

    /// An id is no proof: people in a group know each other's ids.
    pub fn may_mutate(&'static self, info: &MessageInfo, change: &ProtocolMessage) -> bool {
        let chat = self.norm(&info.source.chat);
        let Some(key) = &change.key else { return false };
        let Some(id) = key.id.as_deref().filter(|id| !id.is_empty()) else { return false };
        if !self.is_of_chat(&chat, key) {
            return false;
        }
        let target = self.db.one(
            "SELECT sender, from_me, deleted FROM messages WHERE chat = ? AND id = ? AND kind != 'revoked' AND {live}",
            params![chat.to_string(), id],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, bool>(1)?, row.get::<_, i64>(2)? != 0)),
        );
        let Some((sender, from_me, deleted)) = target else { return false };
        if deleted && change.type_ != Some(ProtocolMessageType::REVOKE) {
            return false;
        }
        let source = &info.source;
        if source.is_from_me == from_me && (from_me || self.same_sender(&sender, &source.sender)) {
            return true;
        }
        if change.type_.unwrap_or(0) != ProtocolMessageType::REVOKE || !chat.is_group() {
            return false;
        }
        if key.participant.as_deref().and_then(jid).is_none_or(|author| !self.same_sender(&sender, &author)) {
            return false;
        }
        let Some(actor) = (if source.is_from_me { self.me() } else { Some(source.sender.clone()) }) else {
            return false;
        };
        let Ok(group) = self.wa_group_info(&source.chat, Duration::from_secs(5)) else { return false };
        group.participants.iter().filter(|person| person.is_admin || person.is_super_admin).any(|person| {
            [Some(&person.jid), person.phone_number.as_ref(), person.lid.as_ref()]
                .into_iter()
                .flatten()
                .any(|admin| self.norm(admin) == self.norm(&actor))
        })
    }

    pub fn may_replace(&'static self, chat: &str, id: &str, sender: &Jid, from_me: bool) -> bool {
        let row = self.db.one(
            "SELECT sender, from_me, kind, expires_at FROM messages WHERE chat = ? AND id = ?",
            [chat, id],
            |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, bool>(1)?, row.get::<_, String>(2)?, row.get::<_, i64>(3)?))
            },
        );
        row.is_none_or(|(owner, mine, kind, expires)| {
            kind != "expired"
                && kind != "revoked"
                && (expires == 0 || expires > now())
                && mine == from_me
                && (from_me || self.same_sender(&owner, sender))
        })
    }
}

impl Bridge {
    /// Files of messages that go away for good.
    pub fn drop_files(&'static self, chat: &str, ids: &[String]) {
        let _guard = lock(&self.media_mu);
        self.remove_files(chat, ids);
    }

    pub fn quote_thumb(&'static self, chat: &str, id: &str) -> String {
        ["thumb", "x"]
            .map(|what| self.thumb_file(chat, id, what))
            .iter()
            .find(|path| files::exists(path))
            .map(|path| files::text(path))
            .unwrap_or_default()
    }
}
