//! Favorite stickers, as WhatsApp keeps them in its app state, and the sticker panel.

use std::path::PathBuf;
use std::time::Duration;

use crate::appstate::{Collection, Patch};
use crate::net::http::Cancel;
use crate::proto;
use crate::proto::e2e::StickerMessage;
use crate::proto::sync_action::StickerAction;
use data_encoding::{BASE64, BASE64URL_NOPAD};
use rusqlite::params;

use crate::bridge::engine::Bridge;
use crate::bridge::event::Event;
use crate::bridge::files;
use crate::bridge::json::Value;
use crate::bridge::json::obj;
use crate::bridge::model::part_of;
use crate::bridge::picture::STICKER;
use crate::bridge::time::now;

const VERSION: i32 = 7;

pub fn base64(data: &[u8]) -> String {
    BASE64.encode(data)
}

fn message(hash: &str, action: StickerAction) -> StickerMessage {
    StickerMessage {
        url: action.url,
        file_sha256: BASE64.decode(hash.as_bytes()).ok(),
        file_enc_sha256: action.file_enc_sha256,
        media_key: action.media_key,
        mimetype: action.mimetype,
        height: action.height,
        width: action.width,
        direct_path: action.direct_path,
        file_length: action.file_length,
        is_animated: Some(false),
        media_key_timestamp: Some(now()),
        ..StickerMessage::default()
    }
}

impl Bridge {
    pub fn sticker_file(&'static self, hash: &[u8]) -> PathBuf {
        self.cache.join("stickers").join(BASE64URL_NOPAD.encode(hash) + ".webp")
    }

    pub fn keep_favorite(&'static self, hash: &str, action: &StickerAction) {
        if hash.is_empty() {
            return;
        }
        if action.is_favorite == Some(false) {
            self.drop_favorite(hash);
            return;
        }
        let enc = base64(action.file_enc_sha256.as_deref().unwrap_or_default());
        self.db.exec(
            "INSERT OR REPLACE INTO fav_stickers (hash, enc_hash, action) VALUES (?, ?, ?)",
            params![hash, enc, proto::encode(action)],
        );
    }

    pub fn drop_favorite(&'static self, hash: &str) {
        self.db.exec("DELETE FROM fav_stickers WHERE hash = ?", [hash]);
    }

    pub fn sticker_of(&'static self, chat: &str, id: &str) -> Option<StickerMessage> {
        let blob = self.db.one(
            "SELECT proto FROM media JOIN messages USING (chat, id) WHERE chat = ? AND id = ? AND media.kind = 'sticker' AND {live}",
            [chat, id],
            |row| row.get::<_, Option<Vec<u8>>>(0),
        )?;
        let sticker = *part_of(blob.as_deref())?.sticker_message?;
        let full = |field: &Option<Vec<u8>>| field.as_ref().is_some_and(|field| !field.is_empty());
        (full(&sticker.file_sha256) && full(&sticker.media_key)).then_some(sticker)
    }

    pub fn favorite_as_message(&'static self, hash: &str) -> Option<StickerMessage> {
        let blob = self
            .db
            .one("SELECT action FROM fav_stickers WHERE hash = ?", [hash], |row| row.get::<_, Option<Vec<u8>>>(0))??;
        Some(message(hash, proto::decode(&blob).ok()?))
    }

    /// Another action than `favorite` or `unfavorite` only asks.
    pub fn sticker_fav(&'static self, chat: &str, id: &str, action: &str) {
        let Some(sticker) = self.sticker_of(chat, id) else { return };
        let hash = base64(sticker.file_sha256.as_deref().unwrap_or_default());
        let enc = base64(sticker.file_enc_sha256.as_deref().unwrap_or_default());
        let stored = self.db.one(
            "SELECT hash, action FROM fav_stickers WHERE hash = ?1 OR (enc_hash != '' AND enc_hash = ?2) ORDER BY hash != ?1",
            [&hash, &enc],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<Vec<u8>>>(1)?)),
        );
        let tell = |on: bool| self.emit(&Event::Plain("sticker_fav", obj! {"chat": chat, "id": id, "fav": on}));
        let on = action == "favorite";
        if (!on && action != "unfavorite") || on == stored.is_some() {
            tell(stored.is_some());
            return;
        }
        let built = StickerAction {
            url: sticker.url,
            file_enc_sha256: sticker.file_enc_sha256,
            media_key: sticker.media_key,
            mimetype: sticker.mimetype,
            height: sticker.height,
            width: sticker.width,
            direct_path: sticker.direct_path,
            file_length: sticker.file_length,
            is_lottie: sticker.is_lottie,
            is_avatar_sticker: sticker.is_avatar,
            is_favorite: Some(true),
            ..StickerAction::default()
        };
        // Taken out as the phone put it in.
        let (key, mut change) = match stored {
            Some((key, blob)) => (key, blob.and_then(|blob| proto::decode(&blob).ok()).unwrap_or(built)),
            None => (hash, built),
        };
        let undo = StickerAction { is_favorite: Some(true), ..change.clone() };
        if on {
            self.keep_favorite(&key, &change)
        } else {
            self.drop_favorite(&key)
        }
        tell(on);
        change.is_favorite = Some(on);
        let version = self.db.meta("sticker_version").parse().ok().filter(|version| *version > 0).unwrap_or(VERSION);
        let collection = Collection::from_name(&self.db.meta("sticker_patch")).unwrap_or(Collection::RegularLow);
        if let Err(error) = self.send_state(&Patch::favorite_sticker(&key, change, version, collection)) {
            if on {
                self.drop_favorite(&key)
            } else {
                self.keep_favorite(&key, &undo)
            }
            self.fail("sticker_fav", error);
            tell(!on);
        }
    }

    fn sticker_path(&'static self, sticker: &StickerMessage) -> Option<String> {
        let path = self.sticker_file(sticker.file_sha256.as_deref()?);
        if STICKER.cached(&path).is_some() {
            files::seen(&path);
            return Some(files::text(&path));
        }
        let data = self.cli.download_with(sticker, STICKER.max_len, &Cancel::after(Duration::from_secs(30))).ok()?;
        files::make_dir(path.parent()?).ok()?;
        STICKER.save(&path, &data).map(|_| files::text(&path))
    }

    /// The favorites, then the recent ones.
    pub fn sticker_list(&'static self) {
        let mut list: Vec<Value> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for hash in self.db.rows("SELECT hash FROM fav_stickers LIMIT 200", [], |row| row.get::<_, String>(0)) {
            if let Some(path) = self.favorite_as_message(&hash).and_then(|sticker| self.sticker_path(&sticker)) {
                list.push(obj! {"hash": &hash, "path": path, "fav": true});
                seen.insert(hash);
            }
        }
        let recent = self.db.rows(
            "SELECT chat, id FROM messages JOIN media USING (chat, id) WHERE media.kind = 'sticker' AND expires_at = 0 AND {live} ORDER BY ts DESC LIMIT 120",
            [],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        );
        let mut left = 40;
        for (chat, id) in recent {
            let Some(sticker) = self.sticker_of(&chat, &id) else { continue };
            if left == 0 || !seen.insert(base64(sticker.file_sha256.as_deref().unwrap_or_default())) {
                continue;
            }
            left -= 1;
            if let Some(path) = self.sticker_path(&sticker) {
                list.push(obj! {"chat": chat, "id": id, "path": path});
            }
        }
        self.emit(&Event::Plain("stickers", obj! {"stickers": list}));
    }
}
