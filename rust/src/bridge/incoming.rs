//! What comes in: messages, the phone's history, receipts, and changes of groups.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use crate::Jid;
use crate::info::GroupChange;
use crate::message::{DecryptFailMode, Message as Received, Receipt, Revoke, UnavailableKind, Undecryptable};
use crate::proto;
use crate::proto::common::MessageKey;
use crate::proto::e2e::{
    ContextInfo, KeepType, Message, ProtocolMessage, ProtocolMessageType, SecretEncryptedMessage,
    SecretEncryptedMessageSecretEncType,
};
use crate::proto::history_sync::{Conversation, HistorySync, HistorySyncHistorySyncType as SyncType};
use crate::proto::web::{WebMessageInfo, WebMessageInfoStubType as StubType};
use crate::types::{MessageInfo, MessageSource, ReceiptType};
use rusqlite::params;

use crate::bridge::content::{Content, content_of, context_slot, copy_follows, media_of, stub_of};
use crate::bridge::engine::Bridge;
use crate::bridge::event::Event;
use crate::bridge::expiry::{deadline, earlier, history_deadline};
use crate::bridge::json::Value;
use crate::bridge::json::obj;
use crate::bridge::model::{Media, Msg, Quote, Said, hex, part_of};
use crate::bridge::names::{jid, skip};
use crate::bridge::out::lock;
use crate::bridge::picture;
use crate::bridge::profile::{Deleted, Deletions};
use crate::bridge::storage::{By, Conflict, Result, Row, Schema};
use crate::bridge::time::now;

fn text(text: &Option<String>) -> &str {
    text.as_deref().unwrap_or("")
}

fn key_id(key: Option<&MessageKey>) -> &str {
    key.map_or("", |key| text(&key.id))
}

/// What the row of a message to store needs besides its content.
struct About<'a> {
    chat: &'a str,
    info: &'a MessageInfo,
    sender: &'a str,
}

/// The message without what it answers: that is stored apart, and must go when the other one goes.
fn original(message: &Message) -> Option<Vec<u8>> {
    if message.conversation.is_some() || message.context_info().is_none() && media_of(message).is_some() {
        return None;
    }
    let mut message = message.clone();
    message.message_context_info = None;
    let quotes = message.context_info().is_some_and(|context| context.quoted_message.is_some());
    match context_slot(&mut message) {
        Some(slot) => *slot = None,
        None if quotes => return None,
        None => {}
    }
    Some(proto::encode(&message))
}

/// A message that did not decrypt, or did not come. The sender or the phone sends it again.
struct Waiting {
    ts: i64,
    /// Read on another device meanwhile.
    read: bool,
}

/// Most answers come in this time, and then the app sees no notice.
const WAITING_QUIET: i64 = 180;
const WAITING_KEPT: i64 = 14 * 24 * 3600;

/// The first part of a group message brings only the key for the second.
fn only_keys(message: &Message) -> bool {
    if message.sender_key_distribution_message.is_none() {
        return false;
    }
    let mut rest = message.clone();
    (rest.sender_key_distribution_message, rest.message_context_info) = (None, None);
    proto::encode(&rest).is_empty()
}

impl Bridge {
    pub fn live_message(&'static self, message: &Received) -> bool {
        self.merge_people(&message.info.source);
        let chat = self.norm(&message.info.source.chat).to_string();
        let waited = if only_keys(&message.message) { None } else { self.waiting(&chat, &message.info.id) };
        let mut earlier = None;
        if let Some(waited) = waited.as_ref().filter(|waited| waited.ts < message.info.timestamp) {
            earlier.insert(message.clone()).info.timestamp = waited.ts;
        }
        let stored = self.store_incoming(earlier.as_ref().unwrap_or(message), None, 1, 0);
        if stored.is_ok() && waited.is_some() {
            self.came(&chat, &message.info.id);
        }
        let resent = message.unavailable_request_id.is_some() && waited.is_none();
        let is_read = waited.is_some_and(|waited| waited.read);
        match stored {
            Err(error) => {
                log::error!("store message: {error}");
                return false;
            }
            Ok(None) => {}
            Ok(Some((msg, fresh))) => {
                let news = fresh && !msg.from_me && !resent && !is_read && msg.kind != "system";
                if news {
                    self.count_news(&msg.chat);
                }
                self.emit(&Event::Message { msg: &msg, new: news });
            }
        }
        true
    }

    fn merge_people(&'static self, source: &MessageSource) {
        self.merge(
            [Some(&source.chat), Some(&source.sender), source.sender_alt.as_ref(), source.recipient_alt.as_ref()]
                .into_iter()
                .flatten(),
        );
    }

    pub fn count_news(&'static self, chat: &str) {
        self.db.exec("UPDATE chats SET unread = unread + 1 WHERE jid = ?", [chat]);
        if self.db.meta("unarchive") == "1" {
            self.db.exec("UPDATE chats SET archived = 0 WHERE jid = ?", [chat]);
        }
        self.touch_chats();
    }

    fn author(&'static self, info: &MessageInfo) -> Option<Jid> {
        if info.source.is_from_me { self.me() } else { Some(self.norm(&info.source.sender)) }
    }

    /// The message to show, and if it is a new one. `expires` is what the history says.
    fn store_incoming(
        &'static self,
        event: &Received,
        web: Option<&WebMessageInfo>,
        status: i64,
        expires: i64,
    ) -> Result<Option<(Msg, bool)>> {
        let _guard = lock(&self.message_mu);
        let (info, message) = (&event.info, &event.message);
        let chat_jid = self.norm(&info.source.chat);
        if skip(&chat_jid) {
            return Ok(None);
        }
        let chat = chat_jid.to_string();
        let Some(sender) = self.author(info) else { return Ok(None) };
        let sender_text = sender.to_string();
        if let Some(reaction) = &message.reaction_message {
            return Ok(self.reaction_in(info, &chat, &sender, reaction));
        }
        if let Some(update) = &message.poll_update_message {
            let vote = match self.cli.decrypt_poll_vote(event) {
                Ok(vote) => vote,
                Err(error) => {
                    log::warn!("poll vote: {error}");
                    return Ok(None);
                }
            };
            let id = key_id(update.poll_creation_message_key.as_deref());
            let ts = update.sender_timestamp_ms.filter(|ts| *ts > 0).map_or(info.timestamp, |ts| ts / 1000);
            self.vote(&chat, id, &sender_text, &vote.selected_options, ts);
            return Ok(self.load(&chat, id).map(|msg| (msg, false)));
        }
        if let Some(keep) = &message.keep_in_chat_message {
            self.keep(info, &chat, &sender_text, keep);
            return Ok(None);
        }
        if let Some(sealed) = &message.secret_encrypted_message {
            let Some(change) = self.sealed_edit(event, sealed) else { return Ok(None) };
            return Ok(self.change_message(info, &chat, &change));
        }
        if let Some(change) = &message.protocol_message {
            return Ok(self.change_message(info, &chat, change));
        }
        let Some(mut content) = content_of(message, self.profile.can.hide_copies) else { return Ok(None) };
        if content.kind == "call" {
            let Some(log) = &message.call_log_messsage else { return Ok(None) };
            let call = crate::bridge::calls::from_message(log);
            let missed = call.outcome == "missed";
            let stored = self.put_call(&chat_jid, "", &info.id, info.timestamp, info.source.is_from_me, &sender, call);
            return Ok(stored.map(|(msg, fresh)| (msg, fresh && missed)));
        }
        if event.is_view_once {
            content = Content { kind: "view_once", x: obj! {"of": content.kind}, ..Content::default() };
        }
        if !self.may_replace(&chat, &info.id, &sender, info.source.is_from_me) {
            return Ok(None);
        }
        if self.profile.can.hide_copies
            && content.kind == "unsupported"
            && self.awaits_copy(&chat, &info.id, &sender_text, info.timestamp)
        {
            content.kind = "hd_copy";
        }
        let empty = ContextInfo::default();
        let context = message.context_info().unwrap_or(&empty);
        let mut expires = earlier(expires, deadline(info.timestamp, context.expiration.unwrap_or(0)));
        if event.is_ephemeral && expires == 0 {
            expires = deadline(info.timestamp, self.disappearing(&chat).0);
            if expires == 0 && self.profile.schema == Schema::Kinds {
                expires = now();
            }
        }
        if web.and_then(|web| web.keep_in_chat.as_ref()?.keep_type) == Some(KeepType::KEEP_FOR_ALL) {
            expires = 0;
        }
        if expires > 0 && expires <= now() {
            self.db.tombstone(&chat, &info.id, &sender_text, info.source.is_from_me, info.timestamp, expires);
            return Ok(None);
        }
        let about = About { chat: &chat, info, sender: &sender_text };
        self.store_shown(event, &about, context, content, status, expires, web)
    }

    #[allow(clippy::too_many_arguments)]
    fn store_shown(
        &'static self,
        event: &Received,
        about: &About<'_>,
        context: &ContextInfo,
        content: Content,
        status: i64,
        expires: i64,
        web: Option<&WebMessageInfo>,
    ) -> Result<Option<(Msg, bool)>> {
        let (chat, info) = (about.chat, about.info);
        let id = info.id.as_str();
        let probe = Msg { x: content.x.clone(), ..Msg::default() };
        if !self.profile.dialect.shows(content.kind, &probe) {
            return Ok(None);
        }
        let quote = self.quote_of(chat, context);
        let had: Option<String> =
            self.db.one("SELECT kind FROM messages WHERE chat = ? AND id = ?", [chat, id], |row| row.get(0));
        let fresh = had.is_none_or(|kind| kind == "placeholder");
        let forwarded = if context.is_forwarded == Some(true) {
            i64::from(context.forwarding_score.unwrap_or(0)).max(1)
        } else {
            0
        };
        let raw_chat = info.source.chat.to_non_ad().to_string();
        let raw_sender = info.source.sender.to_non_ad().to_string();
        self.db.put(
            &Row {
                chat,
                id,
                sender: about.sender,
                push_name: &info.push_name,
                from_me: info.source.is_from_me,
                ts: info.timestamp,
                kind: content.kind,
                text: &content.text,
                x: &self.stored_x(chat, id, &content),
                quote_id: &quote.id,
                quote_from: &quote.from,
                quote_kind: &quote.kind,
                quote_text: &quote.text,
                quote_thumb: &quote.thumb,
                status,
                wa_sender: &raw_sender,
                card: &if content.card.is_zero() { String::new() } else { content.card.to_string() },
                forwarded,
                expires_at: expires,
            },
            Conflict::Merge,
        )?;
        self.db.try_exec(
            "INSERT INTO chats (jid, last_ts, wa_jid) VALUES (?, ?, ?) ON CONFLICT (jid) DO UPDATE SET last_ts = max(last_ts, excluded.last_ts),
            wa_jid = CASE WHEN wa_jid = '' THEN excluded.wa_jid ELSE wa_jid END, cleared = 0",
            params![chat, info.timestamp, raw_chat],
        )?;
        if let Some(verified) = info.verified_name.as_ref().filter(|_| !info.source.is_group && !info.source.is_from_me)
        {
            if !verified.level.is_empty() {
                self.db.exec("UPDATE chats SET verified = ? WHERE jid = ?", params![verified.level, chat]);
            }
            self.set_business_name(chat, verified.details.verified_name.as_deref().unwrap_or(""));
        }
        if web.is_none()
            && chat.ends_with("@s.whatsapp.net")
            && self.db.exists("SELECT 1 FROM chats WHERE jid = ? AND verified = ''", [chat])
            && jid(chat).is_some_and(|jid| self.contact_name(&jid).is_empty())
        {
            self.want_business_names();
        }
        if content.kind != "view_once" {
            if let Some((media, part)) = &content.media {
                self.store_media(
                    chat,
                    id,
                    media,
                    Some(part),
                    &info.source.chat.to_string(),
                    &info.source.sender.to_string(),
                )?;
            }
            match original(&event.message) {
                Some(raw) => self.db.try_exec(
                    "INSERT OR REPLACE INTO raw (chat, id, proto) VALUES (?, ?, ?)",
                    params![chat, id, raw],
                )?,
                None => 0,
            };
            if content.x.get("link").is_some() {
                self.large_link_picture(chat, id, info.timestamp, &event.message);
            }
        }
        if expires > 0 {
            self.wake_clock();
        }
        for update in web.into_iter().flat_map(|web| &web.poll_updates) {
            if let Some(vote) = &update.vote {
                let voter = self.key_sender(chat, update.poll_update_message_key.as_deref());
                self.vote(chat, id, &voter, &vote.selected_options, update.sender_timestamp_ms.unwrap_or(0) / 1000);
            }
        }
        self.touch_chats();
        Ok(self.load(chat, id).map(|msg| (msg, fresh)))
    }

    /// The `x` column. Its picture goes to disk.
    fn stored_x(&'static self, chat: &str, id: &str, content: &Content) -> String {
        if content.x.is_zero() {
            return String::new();
        }
        let mut x = content.x.clone();
        if let Some(thumb) = &content.thumb {
            let path = self.thumb_file(chat, id, "x");
            if picture::save_thumb(&path, thumb) {
                x.put("thumb", crate::bridge::files::text(&path));
            }
        }
        x.to_string()
    }

    fn quote_of(&'static self, chat: &str, context: &ContextInfo) -> Quote {
        let (Some(quoted), Some(id)) =
            (&context.quoted_message, context.stanza_id.as_ref().filter(|id| !id.is_empty()))
        else {
            return Quote::default();
        };
        if self.expired(chat, id)
            || self.db.exists("SELECT 1 FROM messages WHERE chat = ? AND id = ? AND kind = 'revoked'", [chat, id])
        {
            return Quote::default();
        }
        let content = content_of(quoted, false).unwrap_or(Content { kind: "text", ..Content::default() });
        let mut words = content.text;
        if words.is_empty() && content.kind == "contact" {
            words =
                content.x.list("contacts").first().map(|contact| contact.str("name").to_owned()).unwrap_or_default();
        }
        let empty = Media::default();
        let media = content.media.as_ref().map_or(&empty, |(media, _)| media);
        let file = quoted.document_message.as_ref().and_then(|document| document.file_name.clone()).unwrap_or_default();
        let (kind, words) = self.profile.dialect.quote(&Said {
            kind: content.kind,
            text: &words,
            x: &content.x,
            seconds: media.seconds,
            file: &file,
            ..Said::default()
        });
        Quote {
            id: id.clone(),
            from: context
                .participant
                .as_deref()
                .and_then(jid)
                .map(|from| self.norm(&from).to_string())
                .unwrap_or_default(),
            name: String::new(),
            kind,
            text: words,
            thumb: self.quote_thumb(chat, id),
        }
    }

    pub fn store_media(
        &'static self,
        chat: &str,
        id: &str,
        media: &Media,
        part: Option<&Message>,
        raw_chat: &str,
        raw_sender: &str,
    ) -> Result<()> {
        let blob = part.map(|part| {
            let mut part = part.clone();
            self.strip_expired_quote(chat, &mut part);
            proto::encode(&part)
        });
        {
            let _guard = lock(&self.media_mu);
            self.db.try_exec(
                "INSERT INTO media (chat, id, kind, mime, seconds, ptt, proto, wa_chat, wa_sender) SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9
                WHERE EXISTS (SELECT 1 FROM messages WHERE chat = ?1 AND id = ?2 AND {live})
                ON CONFLICT (chat, id) DO UPDATE SET kind = excluded.kind, mime = excluded.mime,
                    seconds = CASE WHEN excluded.seconds > 0 THEN excluded.seconds ELSE seconds END, ptt = excluded.ptt,
                    proto = COALESCE(excluded.proto, proto), wa_chat = excluded.wa_chat, wa_sender = excluded.wa_sender",
                params![chat, id, media.kind, media.mime, media.seconds, media.ptt, blob, raw_chat, raw_sender],
            )?;
        }
        self.db.mirror(chat, id);
        if blob.is_some() && self.downloads.recovered(chat, id) {
            let (chat, id) = (chat.to_owned(), id.to_owned());
            crate::bridge::queue::go(move || {
                self.emit_msg(&chat, &id);
                self.download(chat, id, false);
            });
        }
        Ok(())
    }

    fn awaits_copy(&'static self, chat: &str, id: &str, sender: &str, ts: i64) -> bool {
        let last: Option<Vec<u8>> = self
            .db
            .one(
                "SELECT media.proto FROM messages LEFT JOIN media USING (chat, id) WHERE chat = ? AND sender = ? AND id != ? AND ts BETWEEN ? AND ?
                ORDER BY ts DESC, messages.rowid DESC LIMIT 1",
                params![chat, sender, id, ts - 60, ts],
                |row| row.get(0),
            )
            .flatten();
        part_of(last.as_deref()).is_some_and(|part| copy_follows(part.context_info()))
    }

    fn reaction_in(
        &'static self,
        info: &MessageInfo,
        chat: &str,
        sender: &Jid,
        reaction: &proto::e2e::ReactionMessage,
    ) -> Option<(Msg, bool)> {
        let id = key_id(reaction.key.as_deref());
        let ts = reaction.sender_timestamp_ms.filter(|ts| *ts > 0).map_or(info.timestamp, |ts| ts / 1000);
        let emoji = text(&reaction.text);
        let sender_text = sender.to_string();
        self.react(chat, id, &sender_text, emoji, ts);
        let msg = self.load(chat, id)?;
        if !info.source.is_from_me && msg.from_me && !emoji.is_empty() {
            let who = self.sender_name(sender, &info.push_name);
            self.emit(&Event::Plain(
                "reaction",
                obj! {"chat": chat, "id": id, "emoji": emoji, "who": who, "sender": sender_text, "ts": ts},
            ));
        }
        Some((msg, false))
    }

    pub fn react(&'static self, chat: &str, id: &str, sender: &str, emoji: &str, ts: i64) {
        if emoji.is_empty() {
            self.db.exec(
                "DELETE FROM reactions WHERE chat = ? AND id = ? AND sender = ? AND ts <= ?",
                params![chat, id, sender, ts],
            );
            return;
        }
        self.db.exec(
            "INSERT INTO reactions (chat, id, sender, emoji, ts) SELECT ?1, ?2, ?3, ?4, ?5
            WHERE NOT EXISTS (SELECT 1 FROM messages WHERE chat = ?1 AND id = ?2 AND NOT ({live}))
            ON CONFLICT (chat, id, sender) DO UPDATE SET emoji = excluded.emoji, ts = excluded.ts WHERE excluded.ts >= ts",
            params![chat, id, sender, emoji, ts],
        );
    }

    pub fn vote(&'static self, chat: &str, id: &str, voter: &str, picked: &[Vec<u8>], ts: i64) {
        let picked: Vec<String> = picked.iter().map(|hash| hex(hash)).collect();
        self.db.exec(
            "INSERT INTO votes (chat, id, voter, options, ts) SELECT ?1, ?2, ?3, ?4, ?5
            WHERE NOT EXISTS (SELECT 1 FROM messages WHERE chat = ?1 AND id = ?2 AND NOT ({live}))
            ON CONFLICT (chat, id, voter) DO UPDATE SET options = excluded.options, ts = excluded.ts WHERE excluded.ts >= ts",
            params![chat, id, voter, picked.join(","), ts],
        );
    }

    fn key_sender(&'static self, chat: &str, key: Option<&MessageKey>) -> String {
        if key.is_some_and(|key| key.from_me == Some(true)) {
            return self.me_text();
        }
        let participant = key.and_then(|key| key.participant.as_deref()).and_then(jid);
        participant.map_or_else(|| chat.to_owned(), |participant| self.norm(&participant).to_string())
    }

    fn sealed_edit(&'static self, event: &Received, sealed: &SecretEncryptedMessage) -> Option<ProtocolMessage> {
        if sealed.secret_enc_type != Some(SecretEncryptedMessageSecretEncType::MESSAGE_EDIT) {
            return None;
        }
        let mut message = match self.cli.decrypt_secret_message(event) {
            Ok(message) => message,
            Err(error) => {
                log::warn!("sealed edit: {error}");
                return None;
            }
        };
        if let Some(inner) = message.edited_message.take().and_then(|edited| edited.message) {
            message = *inner;
        }
        let mut change = match message.protocol_message.take() {
            Some(change) => *change,
            None => ProtocolMessage {
                type_: Some(ProtocolMessageType::MESSAGE_EDIT),
                edited_message: Some(Box::new(message)),
                ..ProtocolMessage::default()
            },
        };
        change.key = change.key.or_else(|| sealed.target_message_key.clone());
        Some(change)
    }

    fn change_message(&'static self, info: &MessageInfo, chat: &str, change: &ProtocolMessage) -> Option<(Msg, bool)> {
        let kind = change.type_.unwrap_or(0);
        if kind == ProtocolMessageType::EPHEMERAL_SETTING {
            if !info.source.is_group && (info.source.is_from_me || self.same_sender(chat, &info.source.sender)) {
                self.set_disappearing(
                    chat,
                    change.ephemeral_expiration.unwrap_or(0),
                    change.ephemeral_setting_timestamp.unwrap_or(0),
                );
            }
            return None;
        }
        let id = key_id(change.key.as_deref());
        let revoke = Revoke::of(info, change);
        if revoke.is_none() && kind != ProtocolMessageType::MESSAGE_EDIT {
            return None;
        }
        let placed = revoke.is_some() && self.place_waiting(chat, id);
        if !self.may_mutate(info, change) {
            if placed {
                self.db.exec("DELETE FROM messages WHERE chat = ? AND id = ? AND kind = 'placeholder'", [chat, id]);
            }
            if revoke.is_some_and(|revoke| revoke.by_user) && self.deletion(By::User) == Deleted::Vanish {
                self.revoke_unknown(info, chat, change.key.as_deref());
            }
            return None;
        }
        if let Some(revoke) = revoke {
            self.delete_marked(chat, id, if revoke.by_user { By::User } else { By::Other });
        } else {
            let content = content_of(change.edited_message.as_deref()?, false)?;
            self.set_text(chat, id, &content.text, true);
        }
        self.touch_chats();
        self.load(chat, id).map(|msg| (msg, false))
    }

    pub fn set_text(&'static self, chat: &str, id: &str, text: &str, edited: bool) {
        self.db.exec(
            "UPDATE messages SET {text} = ?, edited = ? WHERE chat = ? AND id = ?",
            params![text, edited, chat, id],
        );
        self.db.exec("DELETE FROM raw WHERE chat = ? AND id = ?", [chat, id]);
        self.db.mirror(chat, id);
    }

    /// Somebody deleted the message for everyone. The profile says what goes; the mark always stays, so no late copy
    /// brings the message back. The caller sends the row to the app.
    pub fn delete_marked(&'static self, chat: &str, id: &str, by: By) {
        let policy = self.deletion(by);
        let kind: String = self
            .db
            .one("SELECT kind FROM messages WHERE chat = ? AND id = ?", [chat, id], |row| row.get(0))
            .unwrap_or_default();
        let empty = matches!(kind.as_str(), "placeholder" | "view_once" | "unsupported" | "otp");
        if policy == Deleted::Keep && !empty {
            self.db.exec(
                "UPDATE messages SET deleted = ? WHERE chat = ? AND id = ? AND deleted = 0",
                params![by as i64, chat, id],
            );
            return;
        }
        let replies = self.empty_row(chat, id, by);
        if policy == Deleted::Vanish {
            self.db.exec(
                "UPDATE chats SET last_ts = COALESCE((SELECT max(ts) FROM messages WHERE chat = ?1 AND {live}), 0),
                unread = min(unread, (SELECT count(*) FROM messages WHERE chat = ?1 AND from_me = 0 AND {live})), cleared = max(cleared, 1)
                WHERE jid = ?1",
                [chat],
            );
            self.emit(&Event::Removed { chat, ids: &[id.to_owned()], expired: false, deleted: by });
        }
        for reply in replies {
            self.emit_msg(chat, &reply);
        }
        self.touch_chats();
    }

    fn deletion(&'static self, by: By) -> Deleted {
        let Deletions { by_other, by_user } = self.profile.deleted;
        if by == By::User { by_user } else { by_other }
    }

    /// The user deleted a message that never came here. It may still come.
    fn revoke_unknown(&'static self, info: &MessageInfo, chat: &str, key: Option<&MessageKey>) {
        let id = key_id(key);
        if id.is_empty() || self.db.exists("SELECT 1 FROM messages WHERE chat = ? AND id = ?", [chat, id]) {
            return;
        }
        let from_me = key.is_some_and(|key| key.from_me == Some(true));
        let sender = self.key_sender(chat, key);
        let row = Row {
            chat,
            id,
            sender: &sender,
            from_me,
            ts: info.timestamp,
            kind: "revoked",
            status: 1,
            ..Row::default()
        };
        if self.db.put(&row, Conflict::Keep).is_ok() {
            self.db
                .exec("UPDATE messages SET deleted = ? WHERE chat = ? AND id = ?", params![By::User as i64, chat, id]);
            self.db.exec("DELETE FROM waiting WHERE chat = ? AND id = ?", [chat, id]);
        }
    }

    /// Nothing of the message stays: not its files, nor the copies in its replies. Gives the ids of those.
    fn empty_row(&'static self, chat: &str, id: &str, by: By) -> Vec<String> {
        let done = self.db.transaction(|db| {
            let replies = self.db.strip_copies(db, chat, id, "revoked")?;
            self.db.forget(db, chat, id)?;
            db.prepare_cached(&self.db.sql(
                "UPDATE messages SET kind = 'revoked', {text} = '', x = '', edited = 0, starred = 0, card = '', deleted = ? WHERE chat = ? AND id = ?",
            ))?
            .execute(params![by as i64, chat, id])?;
            Ok(replies)
        });
        let replies = done.unwrap_or_else(|error| {
            log::error!("revoke: {error}");
            Vec::new()
        });
        self.db.mirror(chat, id);
        let ids = [id.to_owned()];
        self.player.expire(chat, &ids);
        self.downloads.forget(chat, &ids);
        self.drop_files(chat, &ids);
        replies
    }

    pub fn placeholder(&'static self, event: &Undecryptable) {
        let info = &event.info;
        self.merge_people(&info.source);
        let chat = self.norm(&info.source.chat);
        let Some(sender) = self.author(info) else { return };
        if skip(&chat)
            || info.id.is_empty()
            || info.category == "peer"
            || event.fail_mode == DecryptFailMode::Hide
            || !matches!(event.unavailable, UnavailableKind::No | UnavailableKind::Unknown)
        {
            return;
        }
        self.db.exec(
            "INSERT INTO waiting (chat, id, sender, push_name, from_me, ts, wa_chat, wa_sender, since) SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9
            WHERE NOT EXISTS (SELECT 1 FROM messages WHERE chat = ?1 AND id = ?2) ON CONFLICT DO NOTHING",
            params![
                chat.to_string(),
                info.id,
                sender.to_string(),
                info.push_name,
                info.source.is_from_me,
                info.timestamp,
                info.source.chat.to_non_ad().to_string(),
                info.source.sender.to_non_ad().to_string(),
                now()
            ],
        );
        self.wake_clock();
    }

    fn waiting(&'static self, chat: &str, id: &str) -> Option<Waiting> {
        self.db.one("SELECT ts, read FROM waiting WHERE chat = ? AND id = ?", [chat, id], |row| {
            Ok(Waiting { ts: row.get(0)?, read: row.get(1)? })
        })
    }

    /// The message is here. A notice that it did not fill goes: it was an edit, a reaction or the like.
    fn came(&'static self, chat: &str, id: &str) {
        let shown = self.db.exists("SELECT 1 FROM waiting WHERE chat = ? AND id = ? AND shown = 1", [chat, id]);
        self.db.exec("DELETE FROM waiting WHERE chat = ? AND id = ?", [chat, id]);
        if shown
            && self.db.exec("DELETE FROM messages WHERE chat = ? AND id = ? AND kind = 'placeholder'", [chat, id]) > 0
        {
            self.emit(&Event::Removed { chat, ids: &[id.to_owned()], expired: false, deleted: By::Nobody });
            self.touch_chats();
        }
    }

    /// Gives a row to a message that has not come. `false` when there is nothing to give, or it has one.
    fn place_waiting(&'static self, chat: &str, id: &str) -> bool {
        self.db.exec(
            "INSERT INTO messages (chat, id, sender, push_name, from_me, ts, kind, text, status, wa_sender)
            SELECT chat, id, sender, push_name, from_me, ts, 'placeholder', '', 1, wa_sender FROM waiting WHERE chat = ? AND id = ?
            ON CONFLICT DO NOTHING",
            [chat, id],
        ) > 0
    }

    /// Tells the app about messages that wait too long for their sender, and gives the time until the next one.
    pub fn show_waiting(&'static self) -> Option<Duration> {
        self.db.exec("DELETE FROM waiting WHERE since < ?", [now() - WAITING_KEPT]);
        if !self.profile.dialect.shows("placeholder", &Msg::default()) {
            return None;
        }
        let ready = self.ready_since.load(Ordering::Relaxed);
        if ready == 0 {
            return None;
        }
        let _guard = lock(&self.message_mu);
        let late = self.db.rows(
            "SELECT chat, id, ts, wa_chat FROM waiting WHERE shown = 0 AND max(since, ?) <= ? LIMIT 200",
            [ready, now() - WAITING_QUIET],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, String>(3)?,
                ))
            },
        );
        for (chat, id, ts, wa_chat) in &late {
            self.place_waiting(chat, id);
            self.db.exec("UPDATE waiting SET shown = 1 WHERE chat = ? AND id = ?", [chat, id]);
            self.db.exec(
                "INSERT INTO chats (jid, last_ts, wa_jid) VALUES (?, ?, ?) ON CONFLICT (jid) DO UPDATE SET last_ts = max(last_ts, excluded.last_ts)",
                params![chat, ts, wa_chat],
            );
            self.emit_msg(chat, id);
        }
        if !late.is_empty() {
            self.touch_chats();
        }
        let next: Option<i64> =
            self.db.one("SELECT min(since) FROM waiting WHERE shown = 0", [], |row| row.get(0)).flatten();
        next.map(|since| Duration::from_secs((since.max(ready) + WAITING_QUIET - now()).max(1) as u64))
    }

    /// A notice in the chat. Its people are named now, because they may leave.
    fn system(&'static self, chat: &str, id: &str, ts: i64, actor: Option<&Jid>, content: &Content, people: &[String]) {
        if !self.profile.dialect.shows("system", &Msg::default()) {
            return;
        }
        let mut x = content.x.clone();
        let names: Vec<Value> = people
            .iter()
            .filter_map(|person| {
                let person = self.norm(&jid(person)?).to_string();
                Some(obj! {"jid": &person, "name": self.quote_name(&person)})
            })
            .collect();
        if let Some(sys) = x.get("sys").filter(|_| !names.is_empty()) {
            let mut sys = sys.clone();
            sys.put("people", names);
            x.put("sys", sys);
        }
        let sender = actor.map(|actor| self.norm(actor)).or_else(|| self.me());
        let from_me = sender.as_ref().is_some_and(|sender| self.mine(sender));
        let sender = sender.map(|sender| sender.to_string()).unwrap_or_default();
        let _ = self.db.put(
            &Row {
                chat,
                id,
                sender: &sender,
                from_me,
                ts,
                kind: "system",
                text: &content.text,
                x: &x.to_string(),
                status: 3,
                ..Row::default()
            },
            Conflict::Keep,
        );
    }

    pub fn group_change(&'static self, change: &GroupChange) {
        static SERIAL: AtomicU32 = AtomicU32::new(0);
        let chat = change.jid.to_non_ad().to_string();
        let ts = if change.timestamp > 0 { change.timestamp } else { now() };
        let actor = change.sender.as_ref();
        let group = change.jid.user.replace('-', "");
        let id = format!("sys-{group}-{:x}.{}", crate::bridge::time::now_ms(), SERIAL.fetch_add(1, Ordering::Relaxed));
        let mut letter = b'a';
        let mut add = |kind: &'static str, value: Value, people: &[Jid]| {
            let mut sys = obj! {"type": kind};
            if value != Value::Null {
                sys.put("value", value);
            }
            let people: Vec<String> = people.iter().map(Jid::to_string).collect();
            let content = Content { kind: "system", x: obj! {"sys": sys}, ..Content::default() };
            self.system(&chat, &format!("{id}-{}", char::from(letter)), ts, actor, &content, &people);
            letter += 1;
        };
        if let Some(name) = &change.name {
            add("group_subject", Value::from(&name.name), &[]);
        }
        if change.topic.is_some() {
            add("group_description", Value::Null, &[]);
        }
        if let Some(on) = change.announce {
            add("group_announce", on.into(), &[]);
        }
        if let Some(on) = change.locked {
            add("group_restrict", on.into(), &[]);
        }
        if let Some(timer) = change.disappearing_timer {
            add("ephemeral", timer.into(), &[]);
            self.set_disappearing(&chat, timer, ts);
        }
        let alone = |people: &[Jid]| actor.is_none_or(|actor| matches!(people, [one] if one.user == actor.user));
        for (people, own, others) in
            [(&change.join, "group_join", "group_add"), (&change.leave, "group_leave", "group_remove")]
        {
            if !people.is_empty() {
                add(if alone(people) { own } else { others }, Value::Null, people);
            }
        }
        for (people, kind) in [(&change.promote, "group_promote"), (&change.demote, "group_demote")] {
            if !people.is_empty() {
                add(kind, Value::Null, people);
            }
        }
        if letter > b'a' && self.profile.dialect.shows("system", &Msg::default()) {
            self.db.exec(
                "INSERT INTO chats (jid, last_ts) VALUES (?, ?) ON CONFLICT (jid) DO UPDATE SET last_ts = max(last_ts, excluded.last_ts)",
                params![chat, ts],
            );
            self.emit(&Event::Refresh { chat: &chat, older: false });
        }
        self.sync_groups();
    }

    pub fn history_sync(&'static self, data: &HistorySync) {
        let kind = data.sync_type.unwrap_or(0);
        let on_demand = kind == SyncType::ON_DEMAND;
        log::info!("history sync {kind}: {} chats, {}%", data.conversations.len(), data.progress.unwrap_or(0));
        for conversation in &data.conversations {
            let Some(raw) = conversation.id.as_deref().and_then(jid) else { continue };
            let chat = self.norm(&raw);
            if skip(&chat) {
                continue;
            }
            let chat_text = chat.to_string();
            if !on_demand {
                self.history_chat(conversation, &raw, &chat);
            }
            self.set_disappearing(
                &chat_text,
                conversation.ephemeral_expiration.unwrap_or(0),
                conversation.ephemeral_setting_timestamp.unwrap_or(0),
            );
            for message in conversation.messages.iter().filter_map(|message| message.message.as_deref()) {
                self.history_message(&raw, &chat, message);
            }
            if on_demand {
                self.emit(&Event::Refresh { chat: &chat_text, older: true });
            }
        }
        for record in &data.call_log_records {
            self.call_record(record);
        }
        if !on_demand {
            let kind = match kind {
                SyncType::INITIAL_BOOTSTRAP => "initial_bootstrap",
                SyncType::INITIAL_STATUS_V3 => "initial_status_v3",
                SyncType::FULL => "full",
                SyncType::RECENT => "recent",
                SyncType::PUSH_NAME => "push_name",
                SyncType::NON_BLOCKING_DATA => "non_blocking_data",
                _ => "other",
            };
            self.merge_all();
            self.emit(&Event::Sync { progress: data.progress.unwrap_or(0), kind });
        }
        self.touch_chats();
    }

    fn history_chat(&'static self, conversation: &Conversation, raw: &Jid, chat: &Jid) {
        let mut mute = conversation.mute_end_time.unwrap_or(0) as i64;
        if mute > 1_000_000_000_000 {
            mute /= 1000;
        }
        let marked = conversation.marked_as_unread == Some(true);
        let unread = conversation.unread_count.unwrap_or(0).max(marked.into());
        let read_only = match (*chat == Jid::psa(), conversation.read_only == Some(true)) {
            (true, _) => "official",
            (_, true) if chat.is_group() => "left",
            (_, true) => "cant",
            _ => "",
        };
        // Only the first history has pins: the later ones say 0 for each chat.
        self.db.exec(
            "INSERT INTO chats (jid, name, last_ts, unread, pinned, archived, mute_until, read_only, wa_jid, marked) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT (jid) DO UPDATE SET name = CASE WHEN excluded.name != '' THEN excluded.name ELSE name END,
                last_ts = max(last_ts, excluded.last_ts), unread = excluded.unread,
                pinned = CASE WHEN excluded.pinned > 0 THEN excluded.pinned ELSE pinned END, archived = excluded.archived,
                mute_until = excluded.mute_until, read_only = excluded.read_only, wa_jid = excluded.wa_jid, marked = excluded.marked",
            params![
                chat.to_string(),
                text(&conversation.name),
                conversation.conversation_timestamp.unwrap_or(0) as i64,
                unread,
                conversation.pinned.unwrap_or(0),
                conversation.archived == Some(true),
                mute.max(-1),
                self.db.read_only_stored(read_only),
                raw.to_non_ad().to_string(),
                marked
            ],
        );
    }

    fn history_stub(&'static self, chat: &Jid, web: &WebMessageInfo) {
        let Some((content, people)) = stub_of(web) else { return };
        let empty = MessageKey::default();
        let key = web.key.as_deref().unwrap_or(&empty);
        let (id, from_me) = (text(&key.id), key.from_me == Some(true));
        let ts = web.message_timestamp.unwrap_or(0) as i64;
        let actor = if from_me {
            self.me()
        } else {
            [&web.participant, &key.participant].into_iter().find_map(|who| who.as_deref().and_then(jid))
        };
        let chat_text = chat.to_string();
        if content.kind == "system" {
            self.system(&chat_text, id, ts, actor.as_ref(), &content, &people);
            return;
        }
        if content.kind == "revoked" {
            self.history_revoke(&chat_text, web, key, ts);
            return;
        }
        let sender = actor.map_or_else(|| chat.clone(), |actor| self.norm(&actor));
        if let Some(call) = content.x.get("call") {
            self.put_call(chat, "", id, ts, from_me, &sender, call.into());
            return;
        }
        if self.profile.dialect.shows(content.kind, &Msg::default()) {
            let _ = self.db.put(
                &Row {
                    chat: &chat_text,
                    id,
                    sender: &sender.to_string(),
                    push_name: text(&web.push_name),
                    from_me,
                    ts,
                    kind: content.kind,
                    x: &self.stored_x(&chat_text, id, &content),
                    status: 3,
                    ..Row::default()
                },
                Conflict::Keep,
            );
        }
    }

    fn history_revoke(&'static self, chat: &str, web: &WebMessageInfo, key: &MessageKey, ts: i64) {
        let _guard = lock(&self.message_mu);
        let (id, from_me) = (text(&key.id), key.from_me == Some(true));
        let by_admin = web.message_stub_type == Some(StubType::ADMIN_REVOKE);
        let admin = web.message_stub_parameters.first().and_then(|admin| jid(admin));
        let by_user = if by_admin { admin.is_some_and(|admin| self.mine(&admin)) } else { from_me };
        let by = if by_user { By::User } else { By::Other };
        let held = self.db.one("SELECT kind, deleted FROM messages WHERE chat = ? AND id = ?", [chat, id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        });
        if let Some((kind, deleted)) = held {
            if deleted != 0 || matches!(kind.as_str(), "revoked" | "expired") {
                return;
            }
            self.delete_marked(chat, id, by);
            self.emit_msg(chat, id);
            return;
        }
        let sender = [&web.participant, &key.participant]
            .into_iter()
            .find_map(|who| who.as_deref().and_then(jid))
            .filter(|_| !by_admin);
        let sender = match sender {
            Some(sender) if !from_me => self.norm(&sender).to_string(),
            _ => self.key_sender(chat, Some(key)),
        };
        let row = Row {
            chat,
            id,
            sender: &sender,
            push_name: text(&web.push_name),
            from_me,
            ts,
            kind: "revoked",
            status: 3,
            ..Row::default()
        };
        if self.db.put(&row, Conflict::Keep).is_ok() {
            self.db.exec("UPDATE messages SET deleted = ? WHERE chat = ? AND id = ?", params![by as i64, chat, id]);
            self.db.exec("DELETE FROM waiting WHERE chat = ? AND id = ?", [chat, id]);
        }
    }

    fn history_message(&'static self, raw: &Jid, chat: &Jid, web: &WebMessageInfo) {
        if web.message.is_none() && web.message_stub_type.unwrap_or(0) != 0 {
            self.history_stub(chat, web);
            return;
        }
        let Ok(event) = self.cli.parse_web_message(Some(raw), web) else { return };
        let source = &event.info.source;
        let business =
            web.verified_biz_name.as_deref().filter(|name| !name.is_empty() && !source.is_from_me && !source.is_group);
        if let Some(name) = business {
            let sender = self.norm(&source.sender);
            let _ = self.cli.store.with(|db| db.put_business_name(&sender, name));
        }
        let status = match web.status.unwrap_or(0) {
            5.. => 4,
            4 => 3,
            3 => 2,
            _ => 1,
        };
        match self.store_incoming(&event, Some(web), status, history_deadline(web, event.info.timestamp)) {
            Ok(Some(_)) => {
                self.db.exec("DELETE FROM waiting WHERE chat = ? AND id = ?", [&chat.to_string(), &event.info.id]);
            }
            Ok(None) => return,
            Err(error) => {
                log::error!("store history: {error}");
                return;
            }
        }
        let (chat, id) = (chat.to_string(), event.info.id.as_str());
        if source.is_from_me {
            for receipt in &web.user_receipt {
                if let Some(user) = receipt.user_jid.as_deref().and_then(jid).filter(|user| !self.mine(user)) {
                    let times = [receipt.receipt_timestamp, receipt.read_timestamp, receipt.played_timestamp]
                        .map(|time| time.unwrap_or(0));
                    self.receipted(&chat, id, &self.norm(&user).to_string(), times);
                }
            }
        }
        self.set_business_name(&chat, business.unwrap_or(""));
        for reaction in &web.reactions {
            let sender = self.key_sender(&chat, reaction.key.as_deref());
            self.react(&chat, id, &sender, text(&reaction.text), reaction.sender_timestamp_ms.unwrap_or(0) / 1000);
        }
        if web.starred == Some(true) {
            self.db.exec("UPDATE messages SET starred = 1 WHERE chat = ? AND id = ?", [&chat, id]);
        }
    }

    pub fn receipt(&'static self, receipt: &Receipt) {
        let source = &receipt.source;
        let chat = self.norm(&source.chat);
        let chat_text = chat.to_string();
        let ts = if receipt.timestamp > 0 { receipt.timestamp } else { now() };
        let (status, times) = match receipt.kind {
            ReceiptType::ReadSelf | ReceiptType::PlayedSelf => {
                return self.read_elsewhere(&chat_text, &receipt.message_ids);
            }
            // With read receipts on, the reads of the own devices look like those of others.
            ReceiptType::Read | ReceiptType::Played if source.is_from_me => {
                return self.read_elsewhere(&chat_text, &receipt.message_ids);
            }
            ReceiptType::Delivered => (2, [ts, 0, 0]),
            ReceiptType::Read => (3, [0, ts, 0]),
            ReceiptType::Played => (4, [0, 0, ts]),
            _ => return,
        };
        let who = self.norm(&source.sender);
        if !self.mine(&who) {
            let who = who.to_string();
            for id in &receipt.message_ids {
                self.receipted(&chat_text, id, &who, times);
            }
        }
        if source.is_group {
            self.group_ticks(&chat, &receipt.message_ids, status);
        } else {
            self.set_status(&chat_text, &receipt.message_ids, status);
        }
    }

    fn read_elsewhere(&'static self, chat: &str, ids: &[String]) {
        let find = "SELECT ts FROM messages WHERE chat = ?1 AND id = ?2 UNION ALL SELECT ts FROM waiting WHERE chat = ?1 AND id = ?2";
        let last = ids.iter().filter_map(|id| self.db.one(find, [chat, id.as_str()], |row| row.get::<_, i64>(0))).max();
        let newer = self.newer_than(chat, last.unwrap_or(i64::MAX));
        self.read_up_to(chat, newer);
    }

    /// After a read on another device up to `ts`.
    pub fn newer_than(&'static self, chat: &str, ts: i64) -> i64 {
        self.db.exec("UPDATE waiting SET read = 1 WHERE chat = ? AND ts <= ?", params![chat, ts]);
        self.db
            .one(
                "SELECT count(*) FROM messages WHERE chat = ? AND from_me = 0 AND ts > ? AND {live}",
                params![chat, ts],
                |row| row.get(0),
            )
            .unwrap_or(0)
    }

    pub fn read_up_to(&'static self, chat: &str, newer: i64) {
        self.db.exec("UPDATE chats SET marked = 0, unread = min(unread, ?) WHERE jid = ?", params![newer, chat]);
        self.touch_chats();
        if newer == 0 {
            self.emit(&Event::Read { chat });
        }
    }

    /// Delivered at the first one; read and played only when all the others did it.
    fn group_ticks(&'static self, chat: &Jid, ids: &[String], status: i64) {
        let others = if status > 2 { self.others_in(chat).unwrap_or(0) } else { 0 };
        let chat = chat.to_string();
        let mut by_status: BTreeMap<i64, Vec<String>> = BTreeMap::new();
        for id in ids {
            let counts = self.db.one(
                "SELECT coalesce(sum(read > 0), 0), coalesce(sum(played > 0), 0) FROM receipts WHERE chat = ? AND id = ?",
                [&chat, id],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
            );
            let status = match counts {
                Some((_, played)) if others > 0 && played >= others => 4,
                Some((read, _)) if others > 0 && read >= others => 3,
                _ => 2,
            };
            by_status.entry(status).or_default().push(id.clone());
        }
        for (status, ids) in by_status {
            self.set_status(&chat, &ids, status);
        }
    }

    pub fn others_in(&'static self, group: &Jid) -> Option<i64> {
        let (cli, group) = (self.cli.clone(), group.clone());
        let group = crate::bridge::queue::within(Duration::from_secs(20), move || cli.group_members(&group))?.ok()?;
        Some(group.members.iter().filter(|member| !self.mine(member)).count() as i64)
    }

    /// The first time of each: who played it read it, who read it got it.
    fn receipted(&'static self, chat: &str, id: &str, user: &str, [mut delivered, mut read, played]: [i64; 3]) {
        read = earlier(read, played);
        delivered = earlier(delivered, read);
        self.db.exec(
            "INSERT INTO receipts (chat, id, user, delivered, read, played) SELECT ?1, ?2, ?3, ?4, ?5, ?6
            WHERE NOT EXISTS (SELECT 1 FROM messages WHERE chat = ?1 AND id = ?2 AND NOT ({live}))
            ON CONFLICT (chat, id, user) DO UPDATE SET
                delivered = min(coalesce(nullif(delivered, 0), excluded.delivered), coalesce(nullif(excluded.delivered, 0), delivered)),
                read = min(coalesce(nullif(read, 0), excluded.read), coalesce(nullif(excluded.read, 0), read)),
                played = min(coalesce(nullif(played, 0), excluded.played), coalesce(nullif(excluded.played, 0), played))",
            params![chat, id, user, delivered, read, played],
        );
    }

    /// Only goes up, but for -1: not sent.
    pub fn set_status(&'static self, chat: &str, ids: &[String], status: i64) {
        let sql = if status < 0 {
            "UPDATE messages SET status = ? WHERE chat = ? AND id = ? AND from_me = 1"
        } else {
            "UPDATE messages SET status = max(status, ?) WHERE chat = ? AND id = ? AND from_me = 1"
        };
        for id in ids {
            self.db.exec(sql, params![if status < 0 { self.db.failed_status() } else { status }, chat, id]);
        }
        self.touch_chats();
        self.emit(&Event::Status { chat, ids, status });
    }
}
