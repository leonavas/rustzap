//! What goes out: the row and its event first, then the network, in one queue per chat.

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::appstate::{LastMessage, MessageRef, Patch};
use crate::media::{MediaType, Upload};
use crate::message::{SendOptions, build_edit, build_history_request, hash_poll_options};
use crate::net::http::Cancel;
use crate::proto::e2e::{
    AudioMessage, ContextInfo, DocumentMessage, ExtendedTextMessage, ImageMessage, Message, StickerMessage,
    VideoMessage,
};
use crate::types::{ChatPresence, ChatPresenceMedia, EditAttribute, MessageInfo, MessageSource, Presence, ReceiptType};
use crate::{Jid, Server};
use rusqlite::params;

use crate::bridge::content::{content_of, context_slot, first_url, media_of};
use crate::bridge::dialect::Cmd;
use crate::bridge::engine::Bridge;
use crate::bridge::event::Event;
use crate::bridge::files;
use crate::bridge::json::Value;
use crate::bridge::json::obj;
use crate::bridge::media::WHOLE_UPLOAD;
use crate::bridge::model::{Quote, part_of, poll_options};
use crate::bridge::names::{all_at, jid, mention_at, skip};
use crate::bridge::picture;
use crate::bridge::preview::Preview;
use crate::bridge::process;
use crate::bridge::storage::{By, Conflict, Row};
use crate::bridge::time::now;

/// What WhatsApp plays or shows in the chat. Another type goes as a document.
pub const INLINE: [(&str, &[&str]); 5] = [
    ("image", &["image/jpeg", "image/png"]),
    ("video", &["video/mp4", "video/3gpp"]),
    ("audio", &["audio/mpeg", "audio/mp4", "audio/aac", "audio/ogg", "audio/amr", "audio/x-m4a"]),
    ("ptt", &["audio/ogg"]),
    ("sticker", &["image/webp"]),
];

/// The message that a reply answers: what to store, and what to send.
pub struct Reply {
    pub quote: Quote,
    pub context: Box<ContextInfo>,
}

struct Outgoing {
    cmd: Cmd,
    chat: Jid,
    id: String,
    kind: &'static str,
    message: Message,
    after: String,
}

pub fn message_info(chat: Jid, sender: Jid, id: &str, from_me: bool, timestamp: i64) -> MessageInfo {
    MessageInfo {
        source: MessageSource::new(chat, sender, from_me),
        id: id.to_owned(),
        kind: String::new(),
        push_name: String::new(),
        timestamp,
        category: String::new(),
        multicast: false,
        media_type: String::new(),
        edit: EditAttribute::None,
        bot: None,
        meta: None,
        verified_name: None,
        device_sent: None,
    }
}

fn some(text: &str) -> Option<String> {
    (!text.is_empty()).then(|| text.to_owned())
}

impl Bridge {
    pub fn read_only(&'static self, chat: &str) -> String {
        let stored =
            self.db.one("SELECT read_only FROM chats WHERE jid = ?", [chat], |row| row.get(0)).unwrap_or_default();
        self.db.read_only_code(stored)
    }

    pub fn may_write(&'static self, chat: &str) -> bool {
        let code = self.read_only(chat);
        if !code.is_empty() {
            self.fail(&format!("read_only_{code}"), "");
        }
        code.is_empty()
    }

    pub fn send_result(&'static self, cmd: &Cmd, ok: bool) {
        if self.profile.can.admit && cmd.ask.is_empty() {
            self.emit(&Event::Plain("send_result", obj! {"chat": &cmd.chat, "ok": ok}));
        }
    }

    pub fn reply_to(&'static self, chat: &str, id: &str) -> Option<Reply> {
        if id.is_empty() {
            return None;
        }
        let (sender, raw_sender, blob) = self.db.one(
            "SELECT sender, messages.wa_sender, proto FROM messages LEFT JOIN media USING (chat, id) WHERE chat = ? AND id = ? AND deleted = 0 AND {live}",
            [chat, id],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, Option<Vec<u8>>>(2)?)),
        )?;
        let msg = self.load(chat, id)?;
        let by = jid(&raw_sender).or_else(|| jid(&sender)).map(|by| by.to_string()).unwrap_or_else(|| self.me_text());
        let quoted = match part_of(blob.as_deref()) {
            Some(mut part) => {
                if let Some(slot) = context_slot(&mut part) {
                    *slot = None;
                }
                part
            }
            None => Message { conversation: Some(msg.text.clone()), ..Message::default() },
        };
        let (kind, text) = self.profile.dialect.quote(&msg.said());
        Some(Reply {
            quote: Quote {
                id: id.to_owned(),
                from: sender,
                name: String::new(),
                kind,
                text,
                thumb: self.quote_thumb(chat, id),
            },
            context: Box::new(ContextInfo {
                stanza_id: Some(id.to_owned()),
                participant: Some(by),
                quoted_message: Some(Box::new(quoted)),
                ..ContextInfo::default()
            }),
        })
    }

    /// A pending row of ours, and its chat.
    fn store_pending(
        &'static self,
        chat: &str,
        id: &str,
        kind: &str,
        text: &str,
        x: &str,
        quote: &Quote,
        forwarded: i64,
        expires_at: i64,
    ) -> bool {
        let ts = now();
        let row = Row {
            chat,
            id,
            sender: &self.me_text(),
            from_me: true,
            ts,
            kind,
            text,
            x,
            quote_id: &quote.id,
            quote_from: &quote.from,
            quote_kind: &quote.kind,
            quote_text: &quote.text,
            quote_thumb: &quote.thumb,
            forwarded,
            expires_at,
            ..Row::default()
        };
        if let Err(error) = self.db.put(&row, Conflict::Keep) {
            self.fail("send", error);
            return false;
        }
        let archived = if self.profile.can.unarchive_on_send && forwarded == 0 { ", archived = 0" } else { "" };
        self.db.exec(
            &format!(
                "INSERT INTO chats (jid, last_ts) VALUES (?, ?) ON CONFLICT (jid) DO UPDATE SET last_ts = max(last_ts, excluded.last_ts), cleared = 0{archived}"
            ),
            params![chat, ts],
        );
        if expires_at > 0 {
            self.wake_clock();
        }
        true
    }

    fn deliver(&'static self, chat: &Jid, id: &str, message: &Message, code: &str) -> bool {
        let options = SendOptions { id: Some(id.to_owned()), ..SendOptions::default() };
        let (chat_text, ids) = (chat.to_string(), [id.to_owned()]);
        match self.cli.send_message(chat, message, options) {
            Ok(_) => {
                self.set_status(&chat_text, &ids, 1);
                true
            }
            Err(error) => {
                self.set_status(&chat_text, &ids, -1);
                self.fail(code, error);
                false
            }
        }
    }

    /// The people of the `@` numbers. An `@all` waits for `add_everyone`.
    fn mentioned(&'static self, chat: &Jid, text: &str) -> (Vec<String>, bool) {
        let (mut people, mut all) = (Vec::new(), false);
        for (at, _) in text.match_indices('@') {
            if chat.is_group() && all_at(text, at) {
                all = true;
            } else if let Some(user) = mention_at(text, at) {
                let person = Jid::new(user, if user.len() > 13 { Server::Lid } else { Server::User }).to_string();
                if !people.contains(&person) {
                    people.push(person);
                }
            }
        }
        (people, all)
    }

    /// Apps that know only mentions by number need every member in the list.
    fn add_everyone(&'static self, chat: &Jid, people: &mut Vec<String>) {
        let Ok(group) = self.wa_group_info(chat, Duration::from_secs(20)) else { return };
        for person in &group.participants {
            let own = [Some(&person.jid), person.phone_number.as_ref()].into_iter().flatten().any(|jid| self.mine(jid));
            let text = person.jid.to_string();
            let phone = person.phone_number.as_ref().map(Jid::to_string);
            if !own && !people.contains(&text) && phone.is_none_or(|phone| !people.contains(&phone)) {
                people.push(text);
            }
        }
    }

    pub fn send(&'static self, cmd: Cmd) -> Option<String> {
        let text = cmd.text.trim().to_owned();
        let Some(chat) = jid(&cmd.chat).filter(|_| !text.is_empty() && self.stored()) else {
            self.send_result(&cmd, false);
            return None;
        };
        if !self.may_write(&cmd.chat) {
            self.send_result(&cmd, false);
            return None;
        }
        let id = self.cli.generate_message_id();
        let reply = self.reply_to(&cmd.chat, &cmd.reply);
        let (quote, context) = reply.map_or_else(Default::default, |reply| (reply.quote, Some(reply.context)));
        let (people, all) = self.mentioned(&chat, &text);
        let link = first_url(&text);
        let mut message = Message { conversation: Some(text.clone()), ..Message::default() };
        let (mut x, mut large) = (Value::Null, None);
        if context.is_some() || !people.is_empty() || all || !link.is_empty() {
            let mut context = context.unwrap_or_default();
            context.mentioned_jid = people;
            context.non_jid_mentions = all.then_some(1);
            let mut extended = ExtendedTextMessage {
                text: Some(text.clone()),
                matched_text: some(&link),
                context_info: Some(context),
                ..Default::default()
            };
            if let Some(preview) = Preview::from_app(&cmd.preview).filter(|preview| text.contains(&preview.url)) {
                (x, large) = self.with_preview(&mut extended, preview, &cmd.chat, &id);
            }
            message = Message { extended_text_message: Some(Box::new(extended)), ..Message::default() };
        }
        let expires = self.outgoing_deadline(&cmd.chat, &mut message, now());
        let x = if x == Value::Null { String::new() } else { x.to_string() };
        if !self.store_pending(&cmd.chat, &id, "text", &text, &x, &quote, 0, expires) {
            self.send_result(&cmd, false);
            return None;
        }
        self.emit_msg(&cmd.chat, &id);
        self.flush();
        let key = cmd.chat.clone();
        let sent = id.clone();
        self.sends.push(&key, move || {
            if let Some(extended) = message.extended_text_message.as_deref_mut() {
                if all && let Some(context) = extended.context_info.as_deref_mut() {
                    self.add_everyone(&chat, &mut context.mentioned_jid);
                }
                if let Some(large) = large {
                    self.upload_link_picture(extended, &large);
                }
            }
            let ok = self.live(&cmd.chat, &sent) && self.deliver(&chat, &sent, &message, "send");
            self.send_result(&cmd, ok);
        });
        Some(id)
    }

    pub fn send_file(&'static self, cmd: Cmd) -> Option<String> {
        let refused = |cmd: &Cmd| {
            if cmd.temp {
                let _ = std::fs::remove_file(&cmd.path);
            }
            self.send_result(cmd, false);
            None
        };
        let Some(chat) = jid(&cmd.chat).filter(|_| !cmd.path.is_empty() && self.stored()) else { return refused(&cmd) };
        if !self.may_write(&cmd.chat) {
            return refused(&cmd);
        }
        let mime = match mime_of_file(Path::new(&cmd.path), &cmd.path) {
            Ok(mime) => mime,
            Err(error) => {
                self.fail("send_file", error);
                return refused(&cmd);
            }
        };
        let kind = INLINE
            .iter()
            .find(|(kind, types)| *kind == cmd.kind && types.contains(&mime))
            .map_or("document", |(kind, _)| kind);
        let caption = cmd.caption.trim();
        let mimetype = Some(mime.to_owned());
        let mut message = Message::default();
        let mut after = String::new();
        match kind {
            "image" => {
                message.image_message =
                    Some(Box::new(ImageMessage { mimetype, caption: some(caption), ..Default::default() }))
            }
            "video" => {
                message.video_message =
                    Some(Box::new(VideoMessage { mimetype, caption: some(caption), ..Default::default() }))
            }
            "audio" | "ptt" => {
                let ptt = kind == "ptt";
                let mimetype = if ptt { Some("audio/ogg; codecs=opus".to_owned()) } else { mimetype };
                message.audio_message = Some(Box::new(AudioMessage { mimetype, ptt: Some(ptt), ..Default::default() }));
                after = caption.to_owned();
            }
            "sticker" => {
                message.sticker_message = Some(Box::new(StickerMessage { mimetype, ..Default::default() }));
                after = caption.to_owned();
            }
            _ => {
                let name = if cmd.name.is_empty() {
                    Path::new(&cmd.path).file_name().and_then(|name| name.to_str()).unwrap_or("")
                } else {
                    &cmd.name
                };
                let title = Path::new(name).file_stem().and_then(|stem| stem.to_str()).unwrap_or(name);
                message.document_message = Some(Box::new(DocumentMessage {
                    mimetype,
                    file_name: Some(name.to_owned()),
                    title: Some(title.to_owned()),
                    caption: some(caption),
                    ..Default::default()
                }));
            }
        }
        let quote = self.set_reply(&mut message, &cmd);
        let expires = self.outgoing_deadline(&cmd.chat, &mut message, now());
        let id = self.cli.generate_message_id();
        let content = content_of(&message, false)?;
        if !self.store_pending(&cmd.chat, &id, content.kind, &content.text, "", &quote, 0, expires) {
            return refused(&cmd);
        }
        if let Some((media, _)) = media_of(&message) {
            let _ = self.store_media(&cmd.chat, &id, &media, None, &chat.to_string(), &self.me_text());
        }
        self.touch_chats();
        self.emit_msg(&cmd.chat, &id);
        let key = cmd.chat.clone();
        let out = Outgoing { cmd, chat, id: id.clone(), kind, message, after };
        self.sends.push(&key, move || self.upload_and_send(out));
        Some(id)
    }

    fn set_reply(&'static self, message: &mut Message, cmd: &Cmd) -> Quote {
        let Some(reply) = self.reply_to(&cmd.chat, &cmd.reply) else { return Quote::default() };
        if let Some(slot) = context_slot(message) {
            *slot = Some(reply.context);
        }
        reply.quote
    }

    fn upload_and_send(&'static self, mut out: Outgoing) {
        let path = PathBuf::from(&out.cmd.path);
        let ok = self.live(&out.cmd.chat, &out.id) && {
            match self.upload_outgoing(&mut out, &path) {
                Ok(()) => {
                    self.live(&out.cmd.chat, &out.id) && self.deliver(&out.chat, &out.id, &out.message, "send_file")
                }
                Err(error) => {
                    self.set_status(&out.cmd.chat, std::slice::from_ref(&out.id), -1);
                    self.fail("send_file", error);
                    false
                }
            }
        };
        if out.cmd.temp {
            let _ = std::fs::remove_file(&path);
        }
        self.send_result(&out.cmd, ok);
        if ok && !out.after.is_empty() {
            self.send(Cmd {
                c: "send".to_owned(),
                chat: out.cmd.chat,
                text: out.after,
                ask: "-".to_owned(),
                ..Cmd::default()
            });
        }
    }

    fn upload_outgoing(&'static self, out: &mut Outgoing, path: &Path) -> crate::Result<()> {
        let (chat, id) = (out.cmd.chat.as_str(), out.id.as_str());
        if let Some((media, _)) = media_of(&out.message)
            && let Err(error) = self.cache_copy(chat, id, path, &self.media_file(chat, id, &media.mime))
        {
            log::warn!("media cache: {error}");
        }
        let mut look = match out.kind {
            "image" => picture::still(path, 96, false),
            "video" => picture::still(path, 96, true),
            _ => picture::Still::default(),
        };
        let seconds = if matches!(out.kind, "video" | "audio" | "ptt") { duration(path) } else { 0 };
        let waveform = if out.kind == "ptt" { waveform(path) } else { None };
        let kind = match out.kind {
            "image" | "sticker" => MediaType::Image,
            "video" => MediaType::Video,
            "audio" | "ptt" => MediaType::Audio,
            _ => MediaType::Document,
        };
        if out.kind == "sticker" {
            (look.width, look.height) = (512, 512);
        }
        let up = self.cli.upload_file(path, kind, &Cancel::after(WHOLE_UPLOAD))?;
        let Upload {
            url, direct_path, media_key, file_sha256, file_enc_sha256, file_length, streaming_sidecar, ..
        } = up;
        macro_rules! fill {
            ($part:expr) => {{
                let part = $part;
                part.url = Some(url);
                part.direct_path = Some(direct_path);
                part.media_key = Some(media_key.to_vec());
                part.file_sha256 = Some(file_sha256.to_vec());
                part.file_enc_sha256 = Some(file_enc_sha256.to_vec());
                part.file_length = Some(file_length);
                part.media_key_timestamp = Some(now());
                part
            }};
        }
        let size = (look.width > 0).then_some((look.width, look.height));
        let message = &mut out.message;
        if let Some(part) = message.image_message.as_deref_mut() {
            let part = fill!(part);
            (part.width, part.height) = size.unzip();
            part.jpeg_thumbnail = look.thumb;
        } else if let Some(part) = message.video_message.as_deref_mut() {
            let part = fill!(part);
            (part.width, part.height) = size.unzip();
            part.jpeg_thumbnail = look.thumb;
            part.seconds = Some(seconds);
            part.streaming_sidecar = streaming_sidecar;
        } else if let Some(part) = message.audio_message.as_deref_mut() {
            let part = fill!(part);
            part.seconds = Some(seconds);
            part.waveform = waveform;
        } else if let Some(part) = message.sticker_message.as_deref_mut() {
            let part = fill!(part);
            (part.width, part.height) = size.unzip();
        } else if let Some(part) = message.document_message.as_deref_mut() {
            fill!(part);
        }
        if let Some((media, part)) = media_of(&out.message) {
            let _ = self.store_media(chat, id, &media, Some(&part), &out.chat.to_string(), &self.me_text());
            self.emit_msg(chat, id);
        }
        Ok(())
    }

    /// Sends a sticker again with the keys it has: nothing to upload.
    pub fn send_sticker(&'static self, cmd: &Cmd) {
        let ok = self.try_sticker(cmd);
        self.send_result(cmd, ok);
    }

    fn try_sticker(&'static self, cmd: &Cmd) -> bool {
        let Some(chat) = jid(&cmd.chat).filter(|_| self.stored()) else { return false };
        if !self.may_write(&cmd.chat) {
            return false;
        }
        let sticker =
            if cmd.id.is_empty() { self.favorite_as_message(&cmd.name) } else { self.sticker_of(&cmd.from, &cmd.id) };
        let Some(mut sticker) = sticker else {
            self.fail("sticker", "");
            return false;
        };
        sticker.context_info = None;
        let hash = sticker.file_sha256.clone().unwrap_or_default();
        let mut message = Message { sticker_message: Some(Box::new(sticker)), ..Message::default() };
        let quote = self.set_reply(&mut message, cmd);
        let expires = self.outgoing_deadline(&cmd.chat, &mut message, now());
        let id = self.cli.generate_message_id();
        if !self.store_pending(&cmd.chat, &id, "sticker", "", "", &quote, 0, expires) {
            return false;
        }
        if let Some((media, part)) = media_of(&message) {
            let _ = self.store_media(&cmd.chat, &id, &media, Some(&part), &chat.to_string(), &self.me_text());
        }
        let file = self.sticker_file(&hash);
        if files::exists(&file) {
            let _ = self.cache_copy(&cmd.chat, &id, &file, &self.media_file(&cmd.chat, &id, "image/webp"));
        }
        self.emit_msg(&cmd.chat, &id);
        self.flush();
        self.deliver(&chat, &id, &message, "send")
    }

    /// The message to forward, from its original bytes when they are here, and its score so far.
    pub fn forward_source(&'static self, chat: &str, id: &str) -> Option<(Message, i64, i64)> {
        let (text, card, score, ts, kind, media, blob, raw) = self.db.one(
            "SELECT {text}, card, forwarded, ts, messages.kind, media.kind, media.proto, raw.proto FROM messages LEFT JOIN media USING (chat, id)
            LEFT JOIN raw USING (chat, id) WHERE chat = ? AND id = ? AND {live}",
            [chat, id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, Option<String>>(5)?,
                    row.get::<_, Option<Vec<u8>>>(6)?,
                    row.get::<_, Option<Vec<u8>>>(7)?,
                ))
            },
        )?;
        if !card.is_empty()
            || matches!(
                kind.as_str(),
                "view_once" | "revoked" | "system" | "call" | "placeholder" | "poll" | "event" | "otp"
            )
        {
            return None;
        }
        let mut message = if media.is_some() {
            let part = part_of(blob.as_deref())?;
            crate::bridge::media::file_of(&part)?;
            part
        } else if let Some(raw) =
            part_of(raw.as_deref()).filter(|raw| kind != "text" || raw.extended_text_message.is_some())
        {
            raw
        } else if kind == "text" && !text.trim().is_empty() {
            Message {
                extended_text_message: Some(Box::new(ExtendedTextMessage { text: Some(text), ..Default::default() })),
                ..Default::default()
            }
        } else {
            return None;
        };
        let context = ContextInfo {
            is_forwarded: Some(true),
            forwarding_score: Some(score as u32 + 1),
            ..ContextInfo::default()
        };
        match context_slot(&mut message) {
            Some(slot) => *slot = Some(Box::new(context)),
            None => *extra_slot(&mut message)? = Some(Box::new(context)),
        }
        Some((message, score, ts))
    }

    pub fn forward(&'static self, chat: &str, ids: &[String], to: &[String]) {
        let mut found: Vec<(&String, Message, i64, i64)> = ids
            .iter()
            .filter_map(|id| self.forward_source(chat, id).map(|(message, score, ts)| (id, message, score, ts)))
            .collect();
        if found.len() < ids.len() {
            self.fail("forward_some", "");
        }
        found.sort_by_key(|(_, _, _, ts)| *ts);
        for target in to {
            let Some(target_jid) = jid(target).filter(|target| !skip(target)) else { continue };
            if !self.may_write(target) {
                continue;
            }
            for (old, message, score, _) in &found {
                let id = self.cli.generate_message_id();
                let mut message = message.clone();
                let expires = self.outgoing_deadline(target, &mut message, now());
                let Some(content) = content_of(&message, false) else { continue };
                let x = if content.x.is_zero() { String::new() } else { content.x.to_string() };
                if !self.store_pending(
                    target,
                    &id,
                    content.kind,
                    &content.text,
                    &x,
                    &Quote::default(),
                    score + 1,
                    expires,
                ) {
                    continue;
                }
                if let Some((media, part)) = media_of(&message) {
                    let _ =
                        self.store_media(target, &id, &media, Some(&part), &target_jid.to_string(), &self.me_text());
                    let pairs = [
                        (self.media_file(chat, old, &media.mime), self.media_file(target, &id, &media.mime)),
                        (self.thumb_file(chat, old, "frame"), self.thumb_file(target, &id, "frame")),
                        (self.thumb_file(chat, old, "thumb"), self.thumb_file(target, &id, "thumb")),
                    ];
                    for (from, to) in pairs.iter().filter(|(from, _)| files::exists(from)) {
                        let _ = self.cache_copy(target, &id, from, to);
                    }
                }
                self.touch_chats();
                self.emit_msg(target, &id);
                let target_jid = target_jid.clone();
                self.sends.push(target, move || {
                    if self.live(&target_jid.to_string(), &id) {
                        self.deliver(&target_jid, &id, &message, "forward");
                    }
                });
            }
        }
    }

    /// Who wrote a message, as WhatsApp names them.
    fn raw_author(&'static self, chat: &str, id: &str) -> Option<(Jid, bool)> {
        let (from_me, sender, raw) = self.db.one(
            "SELECT from_me, sender, wa_sender FROM messages WHERE chat = ? AND id = ? AND deleted = 0 AND {live}",
            [chat, id],
            |row| Ok((row.get::<_, bool>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?)),
        )?;
        Some((jid(&raw).or_else(|| jid(&sender)).or_else(|| self.me())?, from_me))
    }

    pub fn send_reaction(&'static self, chat: &str, id: &str, emoji: &str) -> bool {
        let Some((author, from_me)) = self.raw_author(chat, id) else { return false };
        let Some(to) = jid(chat) else { return false };
        let me = self.me_text();
        let mine = [chat, id, &me];
        let old = self.db.one("SELECT emoji FROM reactions WHERE chat = ? AND id = ? AND sender = ?", mine, |row| {
            row.get::<_, String>(0)
        });
        let ts = now();
        self.react(chat, id, &me, emoji, ts);
        self.emit_msg(chat, id);
        let message = self.cli.build_reaction(&to, (!from_me).then_some(&author), id, emoji);
        if let Err(error) = self.cli.send_message(&to, &message, SendOptions::default()) {
            self.react(chat, id, &me, &old.unwrap_or_default(), ts);
            self.emit_msg(chat, id);
            self.fail("react", error);
            return false;
        }
        true
    }

    pub fn send_vote(&'static self, chat: &str, id: &str, picked: &[String]) {
        let Some((author, from_me)) = self.raw_author(chat, id) else { return };
        let Some(to) = jid(chat) else { return };
        let Some(msg) = self.load(chat, id).filter(|msg| msg.kind == "poll") else { return };
        let (options, multi) = poll_options(&msg.x);
        let names: Vec<&str> = options
            .iter()
            .filter(|option| picked.contains(option))
            .map(String::as_str)
            .take(if multi { usize::MAX } else { 1 })
            .collect();
        let me = self.me_text();
        let old = self.db.one(
            "SELECT options, ts FROM votes WHERE chat = ? AND id = ? AND voter = ?",
            [chat, id, &me],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
        );
        let hashes: Vec<Vec<u8>> = hash_poll_options(&names).iter().map(|hash| hash.to_vec()).collect();
        self.vote(chat, id, &me, &hashes, now());
        self.emit_msg(chat, id);
        let info = message_info(to.clone(), author, id, from_me, msg.ts);
        let sent = self
            .cli
            .build_poll_vote(&info, &names)
            .and_then(|message| self.cli.send_message(&to, &message, SendOptions::default()));
        if let Err(error) = sent {
            match old {
                Some((options, ts)) => self.db.exec(
                    "UPDATE votes SET options = ?, ts = ? WHERE chat = ? AND id = ? AND voter = ?",
                    params![options, ts, chat, id, me],
                ),
                None => self.db.exec("DELETE FROM votes WHERE chat = ? AND id = ? AND voter = ?", [chat, id, &me]),
            };
            self.emit_msg(chat, id);
            self.fail("vote", error);
        }
    }

    pub fn edit(&'static self, chat: &str, id: &str, text: &str) -> bool {
        let text = text.trim();
        let Some(to) = jid(chat).filter(|_| !text.is_empty()) else { return false };
        let row = self.db.one(
            "SELECT {text}, messages.kind, edited, proto FROM messages LEFT JOIN media USING (chat, id)
            WHERE chat = ? AND id = ? AND from_me = 1 AND deleted = 0 AND {live}",
            [chat, id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, bool>(2)?,
                    row.get::<_, Option<Vec<u8>>>(3)?,
                ))
            },
        );
        let Some((old, kind, edited, blob)) = row else { return false };
        let content = if kind == "text" {
            Message { conversation: Some(text.to_owned()), ..Message::default() }
        } else {
            let Some(mut part) = part_of(blob.as_deref()) else { return false };
            let caption = if let Some(x) = part.image_message.as_deref_mut() {
                &mut x.caption
            } else if let Some(x) = part.video_message.as_deref_mut() {
                &mut x.caption
            } else if let Some(x) = part.document_message.as_deref_mut() {
                &mut x.caption
            } else {
                return false;
            };
            *caption = Some(text.to_owned());
            part
        };
        self.set_text(chat, id, text, true);
        self.emit_msg(chat, id);
        self.touch_chats();
        if let Err(error) = self.cli.send_message(&to, &build_edit(&to, id, content), SendOptions::default()) {
            self.set_text(chat, id, &old, edited);
            self.emit_msg(chat, id);
            self.fail("edit", error);
            return false;
        }
        true
    }

    pub fn delete_msgs(&'static self, chat: &str, ids: &[String], everyone: bool) -> bool {
        if everyone { self.revoke(chat, ids) } else { self.delete_for_me(chat, ids) }
    }

    fn revoke(&'static self, chat: &str, ids: &[String]) -> bool {
        let Some(to) = jid(chat) else { return false };
        let mut ok = true;
        for id in ids {
            if !self.db.exists(
                "SELECT 1 FROM messages WHERE chat = ? AND id = ? AND from_me = 1 AND deleted = 0",
                [chat, id.as_str()],
            ) {
                continue;
            }
            match self.cli.send_message(&to, &self.cli.build_revoke(&to, None, id), SendOptions::default()) {
                Ok(_) => self.delete_marked(chat, id, By::User),
                Err(error) => {
                    ok = false;
                    self.fail("revoke", error);
                }
            }
            self.emit_msg(chat, id);
        }
        self.touch_chats();
        ok
    }

    /// The key of a message in the app state. Its author counts only for others' messages in a group.
    fn state_ref(&'static self, wa: &Jid, chat: &str, id: &str) -> Option<(MessageRef, i64)> {
        let (from_me, ts, sender, raw) = self.db.one(
            "SELECT from_me, ts, sender, wa_sender FROM messages WHERE chat = ? AND id = ?",
            [chat, id],
            |row| {
                Ok((row.get::<_, bool>(0)?, row.get::<_, i64>(1)?, row.get::<_, String>(2)?, row.get::<_, String>(3)?))
            },
        )?;
        let sender = if from_me || !wa.is_group() { None } else { jid(&raw).or_else(|| jid(&sender)) };
        Some((MessageRef { id: id.to_owned(), is_from_me: from_me, sender }, ts))
    }

    fn delete_for_me(&'static self, chat: &str, ids: &[String]) -> bool {
        let Some(wa) = self.wa_jid(chat) else { return false };
        let refs: Vec<_> = ids.iter().filter_map(|id| self.state_ref(&wa, chat, id)).collect();
        self.remove_msgs(chat, ids);
        self.flush();
        if refs.is_empty() {
            return true;
        }
        if let Err(error) = self.send_state(&Patch::delete_for_me(&wa, &refs, false)) {
            self.fail("delete_for_me", error);
            return false;
        }
        true
    }

    pub fn star(&'static self, chat: &str, ids: &[String], on: bool) {
        let Some(wa) = self.wa_jid(chat) else { return };
        let mut refs = Vec::new();
        for id in ids {
            if on && self.db.exists("SELECT 1 FROM messages WHERE chat = ? AND id = ? AND deleted != 0", [chat, id]) {
                continue;
            }
            let Some((message, _)) = self.state_ref(&wa, chat, id) else { continue };
            self.db.exec("UPDATE messages SET starred = ? WHERE chat = ? AND id = ?", params![on, chat, id]);
            self.emit_msg(chat, id);
            refs.push(message);
        }
        if !refs.is_empty()
            && let Err(error) = self.send_state(&Patch::star(&wa, &refs, on))
        {
            self.fail("star", error);
        }
    }

    /// The newest message that WhatsApp also knows, for the range of an app state change.
    pub fn last_message(&'static self, chat: &str) -> LastMessage {
        let last = self.db.one(
            "SELECT id, from_me, ts, sender, wa_sender FROM messages WHERE chat = ? AND kind NOT IN ('system', 'call', 'expired', 'placeholder')
            AND status >= 0 ORDER BY ts DESC, id DESC LIMIT 1",
            [chat],
            |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, bool>(1)?, row.get::<_, i64>(2)?, row.get::<_, String>(3)?, row.get::<_, String>(4)?))
            },
        );
        let Some(((id, from_me, timestamp, sender, raw), wa)) = last.zip(self.wa_jid(chat)) else {
            return LastMessage { timestamp: 0, key: None };
        };
        let sender = if from_me { None } else { jid(&raw).or_else(|| jid(&sender)) };
        LastMessage { timestamp, key: Some(self.cli.message_key(&wa, sender.as_ref(), &id)) }
    }

    /// `through`: only when this is still the newest message, and nothing else changed meanwhile.
    pub fn mark_read(&'static self, chat: &str, quiet: bool, patch: bool, through: &str) {
        let row = self.db.one("SELECT unread, marked FROM chats WHERE jid = ?", [chat], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, bool>(1)?))
        });
        let Some((unread, marked)) = row.filter(|(unread, marked)| *unread > 0 || *marked) else { return };
        let Some(chat_jid) = jid(chat).filter(|jid| !skip(jid)) else { return };
        let unseen: Vec<(String, String, String)> = self.db.rows(
            "SELECT id, sender, wa_sender FROM messages WHERE chat = ? AND from_me = 0 AND kind NOT IN ('system', 'placeholder', 'call') AND {live}
            ORDER BY ts DESC, id DESC LIMIT ?",
            params![chat, unread.clamp(1, 50)],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        );
        let changed = self.db.try_exec(
            "UPDATE chats SET unread = 0, marked = 0 WHERE jid = ?1 AND unread = ?2 AND marked = ?3
            AND (?4 = '' OR ?4 = (SELECT id FROM messages WHERE chat = ?1 AND {live} ORDER BY ts DESC, id DESC LIMIT 1))",
            params![chat, unread, marked, through],
        );
        match changed {
            Ok(0) => return,
            Ok(_) => {}
            Err(error) => {
                self.read_failed("read", &error);
                return;
            }
        }
        self.touch_chats();
        let wa = self.wa_jid(chat).unwrap_or_else(|| chat_jid.clone());
        if (marked || patch)
            && let Err(error) = self.send_state(&Patch::mark_chat_as_read(&wa, true, self.last_message(chat)))
        {
            self.read_failed("read_sync", &error);
        }
        let mut by_sender: Vec<(Option<Jid>, Vec<String>)> = Vec::new();
        for (id, sender, raw) in unseen {
            let sender = if chat_jid.is_group() { jid(&raw).or_else(|| jid(&sender)) } else { None };
            match by_sender.iter_mut().find(|(known, _)| *known == sender) {
                Some((_, ids)) => ids.push(id),
                None => by_sender.push((sender, vec![id])),
            }
        }
        let kind = if quiet { ReceiptType::ReadSelf } else { ReceiptType::Read };
        for (sender, ids) in by_sender {
            if let Err(error) = self.cli.mark_read(&ids, now(), &wa, sender.as_ref(), kind.clone()) {
                self.read_failed("read_sync", &error);
            }
        }
    }

    fn read_failed(&'static self, code: &str, error: &dyn std::fmt::Display) {
        if self.profile.can.swap_read {
            self.fail(code, error);
        } else {
            log::warn!("{code}: {error}");
        }
    }

    pub fn mark_played(&'static self, chat: &str, id: &str) {
        let row = self.db.one(
            "SELECT messages.wa_sender, COALESCE(ptt, 0) FROM messages LEFT JOIN media USING (chat, id) WHERE chat = ? AND id = ? AND from_me = 0 AND {live}",
            [chat, id],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, bool>(1)?)),
        );
        let (Some((sender, true)), Some(wa)) = (row, self.wa_jid(chat)) else { return };
        let sender = jid(&sender).filter(|_| wa.is_group());
        if let Err(error) = self.cli.mark_read(&[id.to_owned()], now(), &wa, sender.as_ref(), ReceiptType::Played) {
            log::warn!("played: {error}");
        }
    }

    pub fn typing(&'static self, chat: &str, state: &str) {
        let Some(chat) = jid(chat).filter(|_| self.cli.is_connected()) else { return };
        let (state, media) = match state {
            "composing" => (ChatPresence::Composing, ChatPresenceMedia::Text),
            "recording" => (ChatPresence::Composing, ChatPresenceMedia::Audio),
            _ => (ChatPresence::Paused, ChatPresenceMedia::Text),
        };
        if let Err(error) = self.cli.send_chat_presence(&chat, &state, media) {
            log::warn!("typing: {error}");
        }
    }

    pub fn set_presence(&'static self, available: bool) {
        self.online.store(available, std::sync::atomic::Ordering::Relaxed);
        if !self.cli.is_connected() || self.cli.store.device().push_name.is_empty() {
            return;
        }
        if let Err(error) = self.cli.send_presence(if available { Presence::Available } else { Presence::Unavailable })
        {
            log::warn!("presence: {error}");
        }
    }

    pub fn subscribe(&'static self, chat: &str) {
        let Some(chat) = jid(chat).filter(|chat| chat.server == Server::User && self.cli.is_connected()) else {
            return;
        };
        if let Err(error) = self.cli.subscribe_presence(&chat) {
            log::warn!("subscribe: {error}");
        }
    }

    pub fn older(&'static self, chat: &str) {
        let oldest = self.db.one(
            "SELECT id, from_me, ts FROM messages WHERE chat = ? AND kind NOT IN ('system', 'call') ORDER BY ts, id LIMIT 1",
            [chat],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, bool>(1)?, row.get::<_, i64>(2)?)),
        );
        let asked = oldest.zip(self.wa_jid(chat)).is_some_and(|((id, from_me, ts), wa)| {
            let info = message_info(wa.clone(), wa, &id, from_me, ts);
            match self.cli.send_peer_message(&build_history_request(&info, 50)) {
                Ok(_) => true,
                Err(error) => {
                    log::warn!("older: {error}");
                    false
                }
            }
        });
        self.emit(&Event::Plain("older", obj! {"chat": chat, "asked": asked}));
    }
}

/// The context of the kinds that only a forward sends.
fn extra_slot(message: &mut Message) -> Option<&mut Option<Box<ContextInfo>>> {
    if let Some(x) = &mut message.location_message {
        Some(&mut x.context_info)
    } else if let Some(x) = &mut message.contact_message {
        Some(&mut x.context_info)
    } else if let Some(x) = &mut message.contacts_array_message {
        Some(&mut x.context_info)
    } else {
        None
    }
}

/// By the name, else by the first bytes.
pub fn mime_of_file(path: &Path, name: &str) -> std::io::Result<&'static str> {
    use std::io::Read as _;
    let mut head = Vec::new();
    std::fs::File::open(path)?.take(512).read_to_end(&mut head)?;
    if let Some(mime) = files::mime_of(name) {
        return Ok(mime);
    }
    Ok(match head.as_slice() {
        [b'O', b'g', b'g', b'S', ..] => "audio/ogg",
        [b'%', b'P', b'D', b'F', ..] => "application/pdf",
        [b'P', b'K', 3, 4, ..] => "application/zip",
        [_, _, _, _, b'f', b't', b'y', b'p', ..] => "video/mp4",
        [0x1a, 0x45, 0xdf, 0xa3, ..] => "video/webm",
        [b'I', b'D', b'3', ..] => "audio/mpeg",
        head => match picture::header(head) {
            Some(header) => header.format.mime(),
            None if !head.contains(&0)
                && std::str::from_utf8(head).map_or_else(|error| error.error_len().is_none(), |_| true) =>
            {
                "text/plain"
            }
            None => "application/octet-stream",
        },
    })
}

const AUDIO: &str = "mov,mp4,m4a,3gp,3g2,mj2,matroska,webm,ogg,mp3,aac,amr,flac,wav";

fn duration(path: &Path) -> u32 {
    let args = [
        "-v",
        "error",
        "-protocol_whitelist",
        "file",
        "-format_whitelist",
        AUDIO,
        "-show_entries",
        "format=duration",
        "-of",
        "csv=p=0",
        &files::text(path),
    ];
    let output = process::run("ffprobe", &args, None, 1024, Duration::from_secs(30)).unwrap_or_default();
    std::str::from_utf8(&output)
        .ok()
        .and_then(|text| text.trim().parse::<f64>().ok())
        .map_or(0, |seconds| (seconds + 0.5) as u32)
}

/// 64 levels, 0 to 100: the loudness of each part, against the loudest.
fn waveform(path: &Path) -> Option<Vec<u8>> {
    const BARS: usize = 64;
    let args = [
        "-v",
        "error",
        "-nostdin",
        "-protocol_whitelist",
        "file",
        "-format_whitelist",
        AUDIO,
        "-i",
        &files::text(path),
        "-ac",
        "1",
        "-ar",
        "8000",
        "-f",
        "s16le",
        "-",
    ];
    let samples = process::run("ffmpeg", &args, None, 64 << 20, Duration::from_secs(60)).ok()?;
    let count = samples.len() / 2;
    if count < BARS {
        return None;
    }
    let levels: Vec<f64> = (0..BARS)
        .map(|bar| {
            let part = &samples[bar * count / BARS * 2..(bar + 1) * count / BARS * 2];
            let sum: f64 =
                part.chunks_exact(2).map(|pair| f64::from(i16::from_le_bytes([pair[0], pair[1]])).powi(2)).sum();
            (sum / (part.len() / 2).max(1) as f64).sqrt()
        })
        .collect();
    let top = levels.iter().copied().fold(0.0, f64::max);
    Some(levels.iter().map(|level| if top > 0.0 { (level / top * 100.0).round() as u8 } else { 0 }).collect())
}
