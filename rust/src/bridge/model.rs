//! Messages as the app reads them.

use std::collections::HashMap;
use std::fmt::Write as _;

use crate::proto;
use crate::proto::e2e::{ContextInfoPairedMediaType, Message};
use rusqlite::{Params, params, params_from_iter};

use crate::bridge::engine::Bridge;
use crate::bridge::event::Event;
use crate::bridge::files;
use crate::bridge::json::Value;
use crate::bridge::json::obj;
use crate::bridge::names::{Mention, Seen, with_mentions};
use crate::bridge::out::lock;
use crate::bridge::picture;
use crate::bridge::storage::By;

#[derive(Clone, Default, PartialEq)]
pub struct Media {
    pub kind: String,
    pub mime: String,
    pub seconds: u32,
    pub ptt: bool,
    pub width: u32,
    pub height: u32,
    pub thumb: String,
    pub gif: bool,
    pub file: String,
    pub size: u64,
    pub name: String,
    pub pages: u32,
    pub wave: Vec<u8>,
    pub animated: bool,
    pub paired_image: bool,
}

#[derive(Clone, Default)]
pub struct Quote {
    pub id: String,
    pub from: String,
    pub name: String,
    pub kind: String,
    pub text: String,
    pub thumb: String,
}

/// Who reacted with an emoji, or picked an option.
#[derive(Clone, Default)]
pub struct Tally {
    pub emoji: String,
    pub mine: bool,
    pub by: Vec<(String, String)>,
}

/// A message. `name` is empty for you, `~name` for a name that you did not save.
#[derive(Clone, Default)]
pub struct Msg {
    pub chat: String,
    pub id: String,
    pub sender: String,
    pub name: String,
    pub from_me: bool,
    pub ts: i64,
    pub expires_at: i64,
    pub kind: String,
    pub text: String,
    pub edited: bool,
    pub status: i64,
    pub forwarded: i64,
    pub starred: bool,
    pub deleted: By,
    pub quote: Option<Quote>,
    pub mentions: Vec<Mention>,
    pub reactions: Vec<Tally>,
    /// One per option of a poll, or none before the first vote.
    pub votes: Vec<Tally>,
    pub media: Option<Media>,
    pub x: Value,
    pub card: Value,
}

/// The newest message of a chat, for its row.
#[derive(Default)]
pub struct Last {
    pub id: String,
    pub expires_at: i64,
    pub from_me: bool,
    pub status: i64,
    pub kind: String,
    pub text: String,
    pub who: String,
    pub seconds: u32,
    pub file: String,
    pub edited: bool,
    pub deleted: By,
    pub x: Value,
}

#[derive(Default)]
pub struct Chat {
    pub jid: String,
    pub name: String,
    pub kind: &'static str,
    pub phone: String,
    pub ts: i64,
    pub unread: i64,
    pub marked: bool,
    pub pin: i64,
    pub archived: bool,
    pub mute: i64,
    pub favorite: i64,
    pub read_only: String,
    pub verified: bool,
    pub last: Option<Last>,
}

/// What one line about a message needs.
#[derive(Clone, Copy)]
pub struct Said<'a> {
    pub kind: &'a str,
    pub text: &'a str,
    pub x: &'a Value,
    pub seconds: u32,
    pub file: &'a str,
    pub from_me: bool,
    pub edited: bool,
}

impl Default for Said<'_> {
    fn default() -> Self {
        Self { kind: "", text: "", x: &Value::Null, seconds: 0, file: "", from_me: false, edited: false }
    }
}

impl Msg {
    pub fn said(&self) -> Said<'_> {
        Said {
            kind: &self.kind,
            text: &self.text,
            x: &self.x,
            seconds: self.media.as_ref().map_or(0, |media| media.seconds),
            file: self.media.as_ref().map_or("", |media| &media.name),
            from_me: self.from_me,
            edited: self.edited,
        }
    }
}

impl Last {
    pub fn said(&self) -> Said<'_> {
        Said {
            kind: &self.kind,
            text: &self.text,
            x: &self.x,
            seconds: self.seconds,
            file: &self.file,
            from_me: self.from_me,
            edited: self.edited,
        }
    }
}

pub fn people(by: &[(String, String)]) -> Vec<Value> {
    by.iter().map(|(jid, name)| obj! {"jid": jid, "name": name}).collect()
}

pub fn part_of(blob: Option<&[u8]>) -> Option<Message> {
    blob.filter(|blob| !blob.is_empty()).and_then(|blob| proto::decode(blob).ok())
}

pub fn poll_options(x: &Value) -> (Vec<String>, bool) {
    let Some(poll) = x.get("poll") else { return Default::default() };
    (poll.list("options").iter().filter_map(Value::as_str).map(str::to_owned).collect(), poll.bool("multi"))
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::with_capacity(bytes.len() * 2), |mut text, byte| {
        let _ = write!(text, "{byte:02x}");
        text
    })
}

pub fn option_hash(name: &str) -> [u8; 32] {
    crate::crypto::sha256(&[name.as_bytes()])
}

struct Row {
    msg: Msg,
    push: String,
    x: String,
    card: String,
    quote: Quote,
    media: Media,
    part: Option<Vec<u8>>,
}

impl Bridge {
    pub fn load(&'static self, chat: &str, id: &str) -> Option<Msg> {
        self.query("WHERE chat = ? AND id = ?", [chat, id]).pop()
    }

    /// `rest` starts with WHERE. Rows that expired or are hidden never come back.
    pub fn query(&'static self, rest: &str, args: impl Params) -> Vec<Msg> {
        let sql = "SELECT chat, id, sender, push_name, from_me, ts, messages.kind, {text}, x, edited, quote_id, quote_from, quote_kind, quote_text,
            quote_thumb, status, card, forwarded, starred, expires_at, COALESCE(media.kind, ''), COALESCE(mime, ''), COALESCE(seconds, 0),
            COALESCE(ptt, 0), proto, CASE WHEN messages.kind = 'revoked' AND deleted = 0 THEN 1 + from_me ELSE deleted END FROM (SELECT * FROM messages WHERE {live}) AS messages LEFT JOIN media USING (chat, id) "
            .to_owned()
            + rest;
        let rows = self.db.rows(&sql, args, |row| {
            Ok(Row {
                msg: Msg {
                    chat: row.get(0)?,
                    id: row.get(1)?,
                    sender: row.get(2)?,
                    from_me: row.get(4)?,
                    ts: row.get(5)?,
                    kind: row.get(6)?,
                    text: row.get(7)?,
                    edited: row.get(9)?,
                    status: row.get(15)?,
                    forwarded: row.get(17)?,
                    starred: row.get(18)?,
                    expires_at: row.get(19)?,
                    deleted: By::from(row.get::<_, i64>(25)?),
                    ..Msg::default()
                },
                push: row.get(3)?,
                x: row.get(8)?,
                card: row.get(16)?,
                quote: Quote {
                    id: row.get(10)?,
                    from: row.get(11)?,
                    kind: row.get(12)?,
                    text: row.get(13)?,
                    thumb: row.get(14)?,
                    name: String::new(),
                },
                media: Media {
                    kind: row.get(20)?,
                    mime: row.get(21)?,
                    seconds: row.get(22)?,
                    ptt: row.get(23)?,
                    ..Media::default()
                },
                part: row.get(24)?,
            })
        });
        let mut seen = Seen::default();
        let mut messages: Vec<Msg> = rows
            .into_iter()
            .map(|row| {
                let Row { mut msg, push, x, card, mut quote, mut media, part } = row;
                msg.x = Value::parse(&x).unwrap_or_default();
                msg.card = Value::parse(&card).unwrap_or_default();
                if !media.kind.is_empty() {
                    self.fill(&mut media, &msg.chat, &msg.id, part_of(part.as_deref()));
                    msg.media = Some(media);
                }
                msg.name = self.sender_name_seen(&msg.sender, &push, &mut seen);
                if !quote.id.is_empty() && !self.gone(&msg.chat, &quote.id) {
                    quote.name = self.quote_name_seen(&quote.from, &mut seen);
                    let mentions = self.mentions(&quote.text, &mut seen);
                    quote.text = with_mentions(&quote.text, &mentions);
                    if !files::exists(quote.thumb.as_ref()) {
                        quote.thumb.clear();
                    }
                    msg.quote = Some(quote);
                }
                msg.mentions = self.mentions(&msg.text, &mut seen);
                msg
            })
            .collect();
        self.add_reactions(&mut messages, &mut seen);
        self.add_votes(&mut messages, &mut seen);
        messages
    }

    fn fill(&'static self, media: &mut Media, chat: &str, id: &str, part: Option<Message>) {
        let _guard = lock(&self.media_mu);
        if !self.live(chat, id) {
            return;
        }
        let path = self.media_file(chat, id, &media.mime);
        if files::seen(&path) {
            media.file = files::text(&path);
        }
        let Some(part) = part else { return };
        let thumb = if let Some(image) = part.image_message {
            let paired = image.context_info.as_ref().and_then(|context| context.paired_media_type);
            media.paired_image =
                self.profile.can.hide_copies && paired == Some(ContextInfoPairedMediaType::SD_IMAGE_PARENT);
            media.width = image.width.unwrap_or(0);
            media.height = image.height.unwrap_or(0);
            media.size = image.file_length.unwrap_or(0);
            image.jpeg_thumbnail
        } else if let Some(video) = part.video_message.or(part.ptv_message) {
            media.width = video.width.unwrap_or(0);
            media.height = video.height.unwrap_or(0);
            media.size = video.file_length.unwrap_or(0);
            media.gif = video.gif_playback.unwrap_or(false);
            let frame = self.thumb_file(chat, id, "frame");
            if files::seen(&frame) {
                media.thumb = files::text(&frame);
                return;
            }
            if !media.file.is_empty() {
                self.poster(chat, id, &path);
            }
            video.jpeg_thumbnail
        } else if let Some(audio) = part.audio_message {
            media.size = audio.file_length.unwrap_or(0);
            media.wave = audio.waveform.unwrap_or_default();
            return;
        } else if let Some(document) = part.document_message {
            media.width = document.thumbnail_width.unwrap_or(0);
            media.height = document.thumbnail_height.unwrap_or(0);
            media.size = document.file_length.unwrap_or(0);
            media.pages = document.page_count.unwrap_or(0);
            let name = document.file_name.filter(|name| !name.is_empty()).or(document.title);
            media.name = files::safe_name(&name.unwrap_or_default());
            document.jpeg_thumbnail
        } else {
            if let Some(sticker) = part.sticker_message {
                media.width = sticker.width.unwrap_or(0);
                media.height = sticker.height.unwrap_or(0);
                media.size = sticker.file_length.unwrap_or(0);
                media.animated = sticker.is_animated.unwrap_or(false);
            }
            return;
        };
        let path = self.thumb_file(chat, id, "thumb");
        files::seen(&path);
        if picture::save_thumb(&path, &thumb.unwrap_or_default()) {
            media.thumb = files::text(&path);
        }
    }

    fn add_reactions(&'static self, messages: &mut [Msg], seen: &mut Seen) {
        let me = self.me_text();
        let mut chats: HashMap<String, Vec<usize>> = HashMap::new();
        for (index, msg) in messages.iter().enumerate() {
            chats.entry(msg.chat.clone()).or_default().push(index);
        }
        for (chat, indexes) in chats {
            for indexes in indexes.chunks(400) {
                let at: HashMap<String, usize> =
                    indexes.iter().map(|index| (messages[*index].id.clone(), *index)).collect();
                let marks = vec!["?"; indexes.len()].join(",");
                let args =
                    std::iter::once(chat.as_str()).chain(indexes.iter().map(|index| messages[*index].id.as_str()));
                let rows = self.db.rows(
                    &format!("SELECT id, sender, emoji FROM reactions WHERE chat = ? AND id IN ({marks}) ORDER BY ts"),
                    params_from_iter(args),
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?)),
                );
                for (id, sender, emoji) in rows {
                    let Some(msg) = at.get(&id).map(|index| &mut messages[*index]) else { continue };
                    let place =
                        msg.reactions.iter().position(|reaction| reaction.emoji == emoji).unwrap_or_else(|| {
                            msg.reactions.push(Tally { emoji, ..Tally::default() });
                            msg.reactions.len() - 1
                        });
                    let reaction = &mut msg.reactions[place];
                    reaction.mine |= sender == me;
                    let name = self.quote_name_seen(&sender, seen);
                    reaction.by.push((sender, name));
                }
            }
        }
        for msg in messages {
            msg.reactions.sort_by_key(|reaction| std::cmp::Reverse(reaction.by.len()));
        }
    }

    fn add_votes(&'static self, messages: &mut [Msg], seen: &mut Seen) {
        let me = self.me_text();
        for msg in messages.iter_mut().filter(|msg| msg.kind == "poll") {
            let options: Vec<String> = poll_options(&msg.x).0.iter().map(|name| hex(&option_hash(name))).collect();
            let rows = self.db.rows(
                "SELECT voter, options FROM votes WHERE chat = ? AND id = ? AND options != '' ORDER BY ts",
                params![msg.chat, msg.id],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
            );
            let mut votes = vec![Tally::default(); options.len()];
            for (voter, picked) in rows {
                let name = self.quote_name_seen(&voter, seen);
                for hash in picked.split(',') {
                    if let Some(index) = options.iter().position(|option| option == hash)
                        && votes[index].by.iter().all(|(jid, _)| *jid != voter)
                    {
                        votes[index].mine |= voter == me;
                        votes[index].by.push((voter.clone(), name.clone()));
                    }
                }
            }
            if votes.iter().any(|vote| !vote.by.is_empty()) {
                msg.votes = votes;
            }
        }
    }

    pub fn emit_msg(&'static self, chat: &str, id: &str) {
        if let Some(msg) = self.load(chat, id) {
            self.emit(&Event::Message { msg: &msg, new: false });
        }
    }
}
