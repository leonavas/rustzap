//! Media comes on demand: the keys are in the database, the files in the cache.

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use crate::media::{Downloadable, Error as MediaError, FileRef, MediaRetry, MediaType};
use crate::message::build_history_request;
use crate::net::Trust;
use crate::net::http::{Cancel, Client, Options, Url};
use crate::proto;
use crate::proto::e2e::Message;
use crate::proto::mms_retry::MediaRetryNotificationResultType;
use crate::{Jid, Server};
use rusqlite::params;

use crate::bridge::engine::Bridge;
use crate::bridge::event::{Event, File};
use crate::bridge::files;
use crate::bridge::model::part_of;
use crate::bridge::names::jid;
use crate::bridge::out::lock;
use crate::bridge::picture::{PHOTO, STICKER, THUMB};
use crate::bridge::preview::is_public;
use crate::bridge::process;
use crate::bridge::queue::{Pool, go};
use crate::bridge::send::message_info;
use crate::bridge::time::now;

/// A slow line can need long for two gigabytes; the connection has its own limit without progress.
pub const WHOLE_UPLOAD: Duration = Duration::from_secs(2 * 3600);
const MOST: u64 = 2 << 30;

type Key = (String, String);

pub struct Downloads {
    pool: Pool,
    posters: Pool,
    /// If somebody waits for the answer: such a command may come while an `auto` one works.
    busy: Mutex<HashMap<Key, bool>>,
    /// Too large, or not what it says it is: not again until a restart.
    refused: Mutex<HashSet<Key>>,
    /// The phone was asked to upload it again.
    asked: Mutex<HashMap<String, Asked>>,
    /// The phone was asked for the message, whose keys are not here.
    recovering: Mutex<HashSet<Key>>,
    frames: Mutex<HashSet<PathBuf>>,
    official: OnceLock<Client>,
}

struct Asked {
    key: Key,
    path: PathBuf,
    part: Message,
    media_key: Vec<u8>,
}

impl Default for Downloads {
    fn default() -> Self {
        Self {
            pool: Pool::new(3, 4096),
            posters: Pool::new(1, 1024),
            busy: Mutex::default(),
            refused: Mutex::default(),
            asked: Mutex::default(),
            recovering: Mutex::default(),
            frames: Mutex::default(),
            official: OnceLock::new(),
        }
    }
}

impl Downloads {
    pub fn forget(&self, chat: &str, ids: &[String]) {
        lock(&self.asked).retain(|id, asked| asked.key.0 != chat || !ids.contains(id));
        lock(&self.recovering).retain(|(known, id)| known != chat || !ids.contains(id));
    }

    /// Whether a click waits for the keys that just came.
    pub fn recovered(&self, chat: &str, id: &str) -> bool {
        lock(&self.recovering).remove(&(chat.to_owned(), id.to_owned()))
    }
}

enum Failed {
    /// Never again.
    Refused,
    /// No longer on the server.
    Expired,
    Other(String),
}

impl From<crate::Error> for Failed {
    fn from(error: crate::Error) -> Self {
        match error {
            crate::Error::Media(MediaError::Status(404 | 410)) => Self::Expired,
            crate::Error::Media(MediaError::TooLarge) => Self::Refused,
            error => Self::Other(error.to_string()),
        }
    }
}

impl std::fmt::Display for Failed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Refused => "refused",
            Self::Expired => "expired",
            Self::Other(error) => error,
        })
    }
}

/// Where the file is, when the keys are complete.
pub fn file_of(part: &Message) -> Option<FileRef<'_>> {
    any(part)?.file_ref()
}

fn any(part: &Message) -> Option<&dyn Downloadable> {
    macro_rules! first {
        ($($field:ident)*) => { $(if let Some(file) = part.$field.as_deref() { return Some(file); })* };
    }
    first!(audio_message image_message video_message ptv_message document_message sticker_message);
    None
}

fn media_key(part: &Message) -> Vec<u8> {
    macro_rules! first {
        ($($field:ident)*) => { $(if let Some(file) = part.$field.as_deref() { return file.media_key.clone().unwrap_or_default(); })* };
    }
    first!(audio_message image_message video_message ptv_message document_message sticker_message);
    Vec::new()
}

fn set_direct_path(part: &mut Message, path: String) {
    macro_rules! first {
        ($($field:ident)*) => { $(if let Some(file) = part.$field.as_deref_mut() { file.direct_path = Some(path); return; })* };
    }
    first!(audio_message image_message video_message ptv_message document_message sticker_message);
}

/// The size that the message says, with room for the padding; less for audio, whose bubble shows no size.
fn most_bytes(part: &Message, length: u64) -> u64 {
    let said = if length > 0 && length < MOST { length + (64 << 10) } else { MOST };
    match &part.audio_message {
        Some(audio) => said.min(if audio.ptt == Some(true) { 64 << 20 } else { 256 << 20 }),
        None => said,
    }
}

/// One file that has everything inside: a playlist or a list of files would open others.
fn video_input(path: &Path) -> Option<[String; 6]> {
    let mut head = [0; 8];
    std::fs::File::open(path).ok()?.read_exact(&mut head).ok()?;
    if &head[4..] != b"ftyp" && head[..4] != [0x1a, 0x45, 0xdf, 0xa3] {
        return None;
    }
    let options = ["-protocol_whitelist", "file", "-format_whitelist", "mov,mp4,m4a,3gp,3g2,mj2,matroska,webm", "-i"]
        .map(str::to_owned);
    let [a, b, c, d, e] = options;
    Some([a, b, c, d, e, format!("file:{}", files::text(path))])
}

fn check_video(path: &Path) -> Result<(), Failed> {
    let input = video_input(path).ok_or(Failed::Refused)?;
    let mut args = vec!["-v", "error", "-nostdin", "-max_pixels", "16777216"];
    args.extend(input.iter().map(String::as_str));
    args.extend(["-map", "0:v", "-f", "null", "-"]);
    match process::errors_of("ffmpeg", &args, 64 << 10, Duration::from_secs(120)) {
        Ok(errors) if errors.contains("max pixel count") || errors.contains("get_buffer() failed") => {
            Err(Failed::Refused)
        }
        Ok(_) => Ok(()),
        Err(error) if matches!(error.kind(), std::io::ErrorKind::TimedOut | std::io::ErrorKind::NotFound) => {
            Err(Failed::Other(error.to_string()))
        }
        Err(_) => Err(Failed::Refused),
    }
}

impl Bridge {
    /// Also while the phone was asked for it.
    pub fn is_downloading(&'static self, chat: &str, id: &str) -> bool {
        let key = (chat.to_owned(), id.to_owned());
        lock(&self.downloads.busy).contains_key(&key)
            || lock(&self.downloads.recovering).contains(&key)
            || lock(&self.downloads.asked).contains_key(id)
    }

    fn media_event(&'static self, chat: &str, id: &str, file: File<'_>) {
        self.emit(&Event::Media { chat, id, file });
    }

    fn media_failed(&'static self, chat: &str, id: &str) {
        self.media_event(chat, id, File::Failed("unavailable"));
    }

    /// `auto`: for a photo on the screen. It gives up where the phone would have to be asked.
    pub fn download(&'static self, chat: String, id: String, auto: bool) {
        let key = (chat, id);
        match lock(&self.downloads.busy).entry(key.clone()) {
            Entry::Occupied(mut asked) => {
                *asked.get_mut() |= !auto;
                return;
            }
            Entry::Vacant(place) => {
                place.insert(!auto);
            }
        }
        let job = key.clone();
        let taken = self.downloads.pool.offer(move || {
            self.download_now(&job.0, &job.1, auto);
            let asked = lock(&self.downloads.busy).remove(&job) == Some(true);
            if auto && asked {
                self.download(job.0, job.1, false);
            }
        });
        if !taken {
            lock(&self.downloads.busy).remove(&key);
            self.media_event(&key.0, &key.1, if auto { File::Skipped } else { File::Failed("unavailable") });
        }
    }

    fn download_now(&'static self, chat: &str, id: &str, auto: bool) {
        let give_up = || self.media_event(chat, id, if auto { File::Skipped } else { File::Failed("unavailable") });
        let row = self.db.one(
            "SELECT COALESCE(mime, ''), proto, COALESCE(media.wa_chat, ''), COALESCE(media.wa_sender, ''), sender, from_me, ts
            FROM messages LEFT JOIN media USING (chat, id) WHERE chat = ? AND id = ? AND {live}",
            [chat, id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<Vec<u8>>>(1)?,
                    [row.get::<_, String>(2)?, row.get::<_, String>(3)?],
                    row.get::<_, String>(4)?,
                    row.get::<_, bool>(5)?,
                    row.get::<_, i64>(6)?,
                ))
            },
        );
        let Some((mime, blob, source, sender, from_me, ts)) = row else { return give_up() };
        let path = self.media_file(chat, id, &mime);
        let part = part_of(blob.as_deref()).filter(|part| any(part).is_some());
        if !mime.is_empty() && files::seen(&path) {
            files::seen(&self.thumb_file(chat, id, "frame"));
            return self.downloaded(chat, id, &path, part.as_ref());
        }
        let Some(part) = part else {
            // Stored before the keys were kept: the phone has them.
            return if auto { give_up() } else { self.recover(chat, id, &sender, ts) };
        };
        match self.fetch(chat, id, &part, &path) {
            Ok(()) => self.downloaded(chat, id, &path, Some(&part)),
            Err(Failed::Expired) if !auto => {
                if !self.ask_upload(chat, id, path, part, &source, from_me) {
                    self.media_failed(chat, id);
                }
            }
            Err(error) => {
                log::warn!("download {id}: {error}");
                give_up();
            }
        }
    }

    fn downloaded(&'static self, chat: &str, id: &str, path: &Path, part: Option<&Message>) {
        if !self.live(chat, id) {
            return;
        }
        self.media_event(chat, id, File::Here(&files::text(path)));
        if part.is_some_and(|part| part.video_message.is_some() || part.ptv_message.is_some()) {
            self.poster(chat, id, path);
        }
    }

    fn fetch(&'static self, chat: &str, id: &str, part: &Message, path: &Path) -> Result<(), Failed> {
        let key = (chat.to_owned(), id.to_owned());
        if lock(&self.downloads.refused).contains(&key) {
            return Err(Failed::Refused);
        }
        let result = self.fetch_file(chat, id, part, path);
        if matches!(result, Err(Failed::Refused)) {
            lock(&self.downloads.refused).insert(key);
        }
        result
    }

    fn fetch_file(&'static self, chat: &str, id: &str, part: &Message, path: &Path) -> Result<(), Failed> {
        let gone = || Failed::Other("the message is gone".to_owned());
        if !self.live(chat, id) {
            return Err(gone());
        }
        let cancel = Cancel::after(Duration::from_secs(120));
        let rule =
            if part.sticker_message.is_some() { Some(STICKER) } else { part.image_message.is_some().then_some(PHOTO) };
        let file = any(part).ok_or_else(gone)?;
        let length = file.file_ref().and_then(|file| file.length).unwrap_or(0);
        let max = rule.map_or_else(|| most_bytes(part, length).min(self.profile.max_file), |rule| rule.max_len);
        let next = files::temporary(path);
        let done = match self.official_file(chat, id, part) {
            Some((url, file)) => {
                self.cli.download_url_to_file(self.official_client(), &url, &file, &next, max, &cancel)
            }
            None => self.cli.download_to_file(file, &next, max, &cancel),
        };
        let result = done.map_err(Failed::from).and_then(|_| {
            if let Some(rule) = rule {
                let data = std::fs::read(&next).map_err(|error| Failed::Other(error.to_string()))?;
                let _guard = lock(&self.media_mu);
                if !self.live(chat, id) {
                    return Err(gone());
                }
                return rule.save(path, &data).map(drop).ok_or(Failed::Refused);
            }
            if self.profile.can.check_videos && (part.video_message.is_some() || part.ptv_message.is_some()) {
                check_video(&next)?;
            }
            let _guard = lock(&self.media_mu);
            if !self.live(chat, id) {
                return Err(gone());
            }
            std::fs::rename(&next, path).map_err(|error| Failed::Other(error.to_string()))
        });
        let _ = std::fs::remove_file(&next);
        result
    }

    /// Announcements of the official account have no path, only a public address on one known host.
    fn official_file<'a>(&'static self, chat: &str, id: &str, part: &'a Message) -> Option<(String, FileRef<'a>)> {
        let none = |path: &Option<String>| path.as_deref().unwrap_or("").is_empty();
        let (url, media_type, media_key, sha256, enc, length) = if let Some(x) =
            part.image_message.as_deref().filter(|x| none(&x.direct_path))
        {
            (x.static_url.as_ref()?, MediaType::Image, &x.media_key, &x.file_sha256, &x.file_enc_sha256, x.file_length)
        } else {
            let x = part.video_message.as_deref().filter(|x| none(&x.direct_path))?;
            (x.static_url.as_ref()?, MediaType::Video, &x.media_key, &x.file_sha256, &x.file_enc_sha256, x.file_length)
        };
        let known = Url::parse(url).ok().filter(|url| {
            url.is_secure() && url.port() == 443 && url.host().eq_ignore_ascii_case("static.whatsapp.net")
        });
        let official = Jid::psa();
        let sender = self.db.one(
            "SELECT sender FROM messages WHERE chat = ? AND id = ? AND from_me = 0 AND {live}",
            [chat, id],
            |row| row.get::<_, String>(0),
        )?;
        if known.is_none() || jid(chat).as_ref() != Some(&official) || !self.same_sender(&sender, &official) {
            return None;
        }
        let file = FileRef {
            media_type,
            direct_path: "",
            url: None,
            media_key: media_key.as_deref()?,
            sha256: sha256.as_deref(),
            enc_sha256: enc.as_deref().unwrap_or_default(),
            length,
        };
        Some((url.clone(), file))
    }

    fn official_client(&'static self) -> &'static Client {
        self.downloads.official.get_or_init(|| {
            let mut options = Options::new(Trust::WebPki);
            options.allow = Box::new(is_public);
            options.max_redirects = 0;
            options.connect_timeout = Duration::from_secs(10);
            Client::new(options)
        })
    }

    /// A frame of a video that is here, sharper than the picture in its message.
    pub fn poster(&'static self, chat: &str, id: &str, path: &Path) {
        let out = self.thumb_file(chat, id, "frame");
        if files::exists(&out) || !lock(&self.downloads.frames).insert(out.clone()) {
            return;
        }
        let (chat, id, path, waiting) = (chat.to_owned(), id.to_owned(), path.to_owned(), out.clone());
        let taken = self.downloads.posters.offer(move || {
            // One that fails stays in the set, so it is not tried again.
            let Some(input) = video_input(&path) else { return };
            let mut args = vec!["-v", "error", "-nostdin", "-max_pixels", "16777216"];
            args.extend(input.iter().map(String::as_str));
            args.extend(["-vf", "scale='min(720,iw)':-2,thumbnail=30", "-frames:v", "1", "-f", "mjpeg", "-"]);
            let Ok(data) = process::run("ffmpeg", &args, None, THUMB.max_len as usize, Duration::from_secs(30)) else {
                return;
            };
            let guard = lock(&self.media_mu);
            let saved = self.live(&chat, &id) && THUMB.save(&out, &data).is_some();
            drop(guard);
            if saved {
                lock(&self.downloads.frames).remove(&out);
                self.emit(&Event::Thumb { chat: &chat, id: &id, path: &files::text(&out) });
            }
        });
        if !taken {
            lock(&self.downloads.frames).remove(&waiting);
        }
    }

    fn ask_upload(
        &'static self,
        chat: &str,
        id: &str,
        path: PathBuf,
        part: Message,
        [wa_chat, wa_sender]: &[String; 2],
        from_me: bool,
    ) -> bool {
        let Some(wa_chat) = jid(wa_chat).filter(|_| self.live(chat, id)) else { return false };
        let sender = jid(wa_sender).unwrap_or_else(|| wa_chat.clone());
        let media_key = media_key(&part);
        let info = message_info(wa_chat, sender, id, from_me, now());
        lock(&self.downloads.asked).insert(
            id.to_owned(),
            Asked { key: (chat.to_owned(), id.to_owned()), path, part, media_key: media_key.clone() },
        );
        if let Err(error) = self.cli.send_media_retry_receipt(&info, &media_key) {
            log::warn!("media retry {id}: {error}");
            return lock(&self.downloads.asked).remove(id).is_none();
        }
        let id = id.to_owned();
        go(move || {
            std::thread::sleep(Duration::from_secs(30));
            let asked = lock(&self.downloads.asked).remove(&id);
            if let Some(asked) = asked {
                self.media_failed(&asked.key.0, &id);
            }
        });
        true
    }

    /// The phone's answer: the new path, or that the file is gone.
    pub fn media_retry(&'static self, retry: &MediaRetry) {
        let Some(mut asked) = lock(&self.downloads.asked).remove(&retry.message_id) else { return };
        let path = match retry.decrypt(&asked.media_key) {
            Ok(answer) if answer.result == Some(MediaRetryNotificationResultType::SUCCESS) => {
                answer.direct_path.unwrap_or_default()
            }
            Ok(answer) => {
                log::warn!("media retry {}: result {:?}", retry.message_id, answer.result);
                String::new()
            }
            Err(error) => {
                log::warn!("media retry {}: {error}", retry.message_id);
                String::new()
            }
        };
        self.later("download", move |bridge| {
            let (chat, id) = &asked.key;
            if path.is_empty() {
                return bridge.media_failed(chat, id);
            }
            set_direct_path(&mut asked.part, path);
            bridge.db.exec(
                "UPDATE media SET proto = ? WHERE chat = ? AND id = ?",
                params![proto::encode(&asked.part), chat, id],
            );
            match bridge.fetch(chat, id, &asked.part, &asked.path) {
                Ok(()) => bridge.downloaded(chat, id, &asked.path, Some(&asked.part)),
                Err(error) => {
                    log::warn!("download {id} again: {error}");
                    bridge.media_failed(chat, id);
                }
            }
        });
    }

    /// Asks the phone in two ways: for the message, and for the history around it. The first answer stores
    /// the keys, and `store_media` goes on with the download.
    fn recover(&'static self, chat: &str, id: &str, sender: &str, ts: i64) {
        let key = (chat.to_owned(), id.to_owned());
        if !lock(&self.downloads.recovering).insert(key.clone()) {
            return;
        }
        go(move || {
            std::thread::sleep(Duration::from_secs(20));
            if self.downloads.recovered(&key.0, &key.1) {
                self.media_failed(&key.0, &key.1);
            }
        });
        let Some(wa) = jid(chat) else { return };
        let other =
            if wa.server == Server::User { self.cli.store.with(|db| db.lid_for_pn(&wa)).ok().flatten() } else { None };
        let sender = jid(sender);
        let next = self.db.one(
            "SELECT id, from_me, ts FROM messages WHERE chat = ?1 AND (ts > ?2 OR (ts = ?2 AND id > ?3)) AND kind NOT IN ('system', 'call')
            ORDER BY ts, id LIMIT 1",
            params![chat, ts, id],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, bool>(1)?, row.get::<_, i64>(2)?)),
        );
        let (next_id, next_mine, next_ts) = next.unwrap_or_else(|| (self.cli.generate_message_id(), true, now()));
        for chat in std::iter::once(wa).chain(other) {
            let asks = [
                self.cli.build_unavailable_request(&chat, sender.as_ref(), id),
                build_history_request(&message_info(chat.clone(), chat.clone(), &next_id, next_mine, next_ts), 10),
            ];
            for ask in &asks {
                if let Err(error) = self.cli.send_peer_message(ask) {
                    log::warn!("recover {id}: {error}");
                }
            }
        }
    }

    pub fn cache_copy(&'static self, chat: &str, id: &str, from: &Path, to: &Path) -> std::io::Result<()> {
        let _guard = lock(&self.media_mu);
        if !self.live(chat, id) {
            return Err(std::io::Error::other("the message is gone"));
        }
        files::link_or_copy(from, to)
    }
}
