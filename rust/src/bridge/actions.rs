//! The settings of a chat, as WhatsApp keeps them in its app state. A change is made here first, then sent, and undone if
//! WhatsApp refuses it.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::appstate::{Action, Collection, Mutation, Operation, Patch};
use crate::proto::sync_action::SyncActionMessageRange;
use crate::{Error, Jid, Server};
use rusqlite::params;

use crate::bridge::dialect::Cmd;
use crate::bridge::engine::Bridge;
use crate::bridge::event::Event;
use crate::bridge::names::{jid, skip};
use crate::bridge::out::lock;
use crate::bridge::queue::go;
use crate::bridge::storage::By;
use crate::bridge::time::{now, now_ms};

const FOREVER: i64 = -1;
const MAX_PINNED: i64 = 3;
/// One full read answers for everything that failed around it.
const REPAIR_FOR: Duration = Duration::from_secs(60);
const ASK_EVERY: Duration = Duration::from_secs(3600);
pub const OUT_OF_SYNC: &str = "out of sync with your phone; asked it for a new copy, try again in a moment";

#[derive(Default)]
pub struct Repairs {
    /// When each collection was read in full, and if that repaired it.
    done: Mutex<HashMap<Collection, (Instant, bool)>>,
    asked: Mutex<HashMap<Collection, Instant>>,
    missing: Mutex<HashMap<Collection, Instant>>,
}

fn is_broken(error: &Error) -> bool {
    matches!(error, Error::AppState(error) if error.is_broken_copy())
}

/// Where a range ends: at its newest message, else when it was made.
fn end_of(range: Option<&SyncActionMessageRange>, mutation: &Mutation) -> i64 {
    range.and_then(|range| range.last_message_timestamp).filter(|ts| *ts > 0).unwrap_or(mutation.timestamp_ms / 1000)
}

pub fn collection_of(action: &str) -> Option<Collection> {
    match action {
        "archive" | "unarchive" | "pin" | "unpin" | "unread" => Some(Collection::RegularLow),
        "mute" | "unmute" | "favorite" | "unfavorite" | "clear" | "delete" => Some(Collection::RegularHigh),
        _ => None,
    }
}

#[derive(Clone)]
pub struct Settings {
    pub pinned: i64,
    pub archived: bool,
    pub mute: i64,
    pub unread: i64,
    pub marked: bool,
    favorite: i64,
    favorite_id: String,
}

impl Bridge {
    /// Once more after a full read, when the copy that the patch was made on is broken.
    pub fn send_state(&'static self, patch: &Patch) -> Result<(), String> {
        match self.cli.send_app_state(patch) {
            Err(error) if is_broken(&error) => {
                log::warn!("app state {}: {error}", patch.collection.as_str());
                self.repair(patch.collection)?;
                self.cli.send_app_state(patch).map_err(|error| error.to_string())
            }
            result => result.map_err(|error| error.to_string()),
        }
    }

    fn repair(&'static self, name: Collection) -> Result<(), String> {
        let mut done = lock(&self.repairs.done);
        if let Some((at, good)) = done.get(&name)
            && at.elapsed() < REPAIR_FOR
        {
            return if *good { Ok(()) } else { Err(OUT_OF_SYNC.to_owned()) };
        }
        let good = match self.cli.fetch_app_state(name, true, false) {
            Ok(()) => true,
            Err(error) if is_broken(&error) => false,
            Err(error) => return Err(error.to_string()),
        };
        done.insert(name, (Instant::now(), good));
        if good { Ok(()) } else { Err(OUT_OF_SYNC.to_owned()) }
    }

    /// The full read fails too: the phone has a good copy, and the library reads it when it comes.
    fn ask_phone(&'static self, name: Collection) {
        let mut asked = lock(&self.repairs.asked);
        if asked.get(&name).is_some_and(|at| at.elapsed() < ASK_EVERY) {
            return;
        }
        match self.cli.request_app_state_recovery(name) {
            Ok(_) => {
                asked.insert(name, Instant::now());
            }
            Err(error) => log::warn!("app state {}: asking the phone: {error}", name.as_str()),
        }
    }

    pub fn state_error(&'static self, name: Collection, error: &Error, full: bool) {
        if is_broken(error) {
            go(move || {
                if full {
                    self.ask_phone(name);
                } else if let Err(error) = self.repair(name) {
                    log::warn!("app state {}: {error}", name.as_str());
                }
            });
        }
    }

    pub fn state_synced(&'static self, name: Collection, recovery: bool) {
        if recovery {
            self.touch_chats();
            go(move || {
                lock(&self.repairs.done).remove(&name);
            });
        }
    }

    pub fn synced(&'static self, name: Collection) -> bool {
        !matches!(self.cli.app_state_version(name), Ok(None | Some(0)))
    }

    /// Until a collection has a version, WhatsApp refuses every change to it.
    pub fn repair_missing(&'static self) {
        for name in [Collection::RegularLow, Collection::RegularHigh, Collection::Regular] {
            if self.synced(name) {
                continue;
            }
            {
                let mut missing = lock(&self.repairs.missing);
                if missing.get(&name).is_some_and(|at| at.elapsed() < REPAIR_FOR) {
                    continue;
                }
                missing.insert(name, Instant::now());
            }
            match self.cli.fetch_app_state(name, false, true) {
                Ok(()) => self.touch_chats(),
                Err(error) if is_broken(&error) => self.ask_phone(name),
                Err(error) => log::warn!("app state {}: {error}", name.as_str()),
            }
        }
    }

    /// What earlier programs passed over comes back by a full read, one time for each account.
    pub fn read_state_once(&'static self) {
        let rounds: [(&str, &[Collection]); 3] = [
            ("resynced", &[Collection::RegularLow, Collection::RegularHigh]),
            ("calls", self.profile.call_collections),
            ("stickers", &[Collection::RegularLow]),
        ];
        for (meta, names) in rounds {
            if !self.db.meta(meta).is_empty() {
                continue;
            }
            let failed = names.iter().find_map(|name| self.cli.fetch_app_state(*name, true, false).err());
            match failed {
                Some(error) => log::warn!("app state for {meta}: {error}"),
                None => {
                    self.db.set_meta(meta, "1");
                    self.touch_chats();
                }
            }
        }
        if self.profile.can.admit {
            self.repair_missing();
        }
    }

    fn state_chat(&'static self, wa: &Jid) -> Option<String> {
        let chat = self.norm(wa);
        if skip(&chat) {
            return None;
        }
        let chat = chat.to_string();
        self.db.exec(
            "INSERT INTO chats (jid, wa_jid) VALUES (?, ?) ON CONFLICT (jid) DO UPDATE SET wa_jid = excluded.wa_jid",
            [&chat, &wa.to_non_ad().to_string()],
        );
        Some(chat)
    }

    fn keep_version(&'static self, prefix: &str, mutation: &Mutation) {
        if mutation.version > 0 {
            self.db.set_meta(&format!("{prefix}_version"), &mutation.version.to_string());
            self.db.set_meta(&format!("{prefix}_patch"), mutation.collection.as_str());
        }
    }

    pub fn mutation(&'static self, mutation: &Mutation) {
        match &mutation.action {
            Action::Pin { chat, action } => {
                let Some(chat) = self.state_chat(chat) else { return };
                let pin = if action.pinned == Some(true) { (mutation.timestamp_ms / 1000).max(1) } else { 0 };
                self.db.exec("UPDATE chats SET pinned = ? WHERE jid = ?", params![pin, chat]);
            }
            Action::Archive { chat, action } => {
                let Some(chat) = self.state_chat(chat) else { return };
                self.set_archived(&chat, action.archived == Some(true));
            }
            Action::Mute { chat, action } => {
                let Some(chat) = self.state_chat(chat) else { return };
                let until = match action.mute_end_timestamp {
                    _ if action.muted != Some(true) => 0,
                    Some(end) if end >= 0 => end / 1000,
                    _ => FOREVER,
                };
                self.db.exec("UPDATE chats SET mute_until = ? WHERE jid = ?", params![until, chat]);
            }
            Action::MarkChatAsRead { chat, action } => {
                let Some(chat) = self.state_chat(chat) else { return };
                if action.read == Some(true) {
                    let newer = self.newer_than(&chat, end_of(action.message_range.as_deref(), mutation));
                    self.read_up_to(&chat, newer);
                } else {
                    self.db.exec("UPDATE chats SET marked = 1, unread = max(unread, 1) WHERE jid = ?", [&chat]);
                }
            }
            Action::ClearChat { chat, action, .. } => {
                let Some(chat) = self.state_chat(chat) else { return };
                self.forget_chat(&chat, end_of(action.message_range.as_deref(), mutation), false);
            }
            Action::DeleteChat { chat, action, .. } => {
                let Some(chat) = self.state_chat(chat) else { return };
                self.forget_chat(&chat, end_of(action.message_range.as_deref(), mutation), true);
            }
            Action::DeleteForMe { chat, id, .. } => {
                let Some(chat) = self.state_chat(chat) else { return };
                self.remove_msgs(&chat, std::slice::from_ref(id));
            }
            Action::Star { chat, id, action, .. } => {
                let Some(chat) = self.state_chat(chat) else { return };
                self.db.exec(
                    "UPDATE messages SET starred = ? WHERE chat = ? AND id = ?",
                    params![action.starred == Some(true), chat, id],
                );
                self.emit_msg(&chat, id);
            }
            Action::UnarchiveChats(on) => return self.db.set_meta("unarchive", if *on { "1" } else { "0" }),
            Action::PushName(_) => return self.emit(&Event::Me(self.account())),
            Action::Contact { .. } => {}
            Action::Other => return self.other_mutation(mutation),
        }
        self.touch_chats();
    }

    fn other_mutation(&'static self, mutation: &Mutation) {
        let argument = mutation.index.get(1).map(String::as_str).unwrap_or("");
        match mutation.index.first().map(String::as_str) {
            Some("call_log") => {
                if let Some(record) =
                    mutation.value.call_log_action.as_deref().and_then(|action| action.call_log_record.as_deref())
                    && let Some(msg) = self.call_record(record)
                {
                    self.emit(&Event::Message { msg: &msg, new: false });
                }
            }
            Some("favoriteSticker") => {
                self.keep_version("sticker", mutation);
                match &mutation.value.sticker_action {
                    _ if mutation.operation == Operation::Remove => self.drop_favorite(argument),
                    Some(action) => self.keep_favorite(argument, action),
                    None => {}
                }
            }
            Some("favorites") => {
                self.keep_version("fav", mutation);
                if let Some(action) =
                    mutation.value.favorites_action.as_deref().filter(|_| mutation.operation == Operation::Set)
                {
                    let ids: Vec<&str> =
                        action.favorites.iter().filter_map(|favorite| favorite.id.as_deref()).collect();
                    self.take_favorites(&ids);
                }
            }
            _ => {}
        }
    }

    /// The phone's list, whole each time.
    fn take_favorites(&'static self, ids: &[&str]) {
        self.db.exec("UPDATE chats SET favorite = 0, fav_id = ''", []);
        for (index, id) in ids.iter().enumerate() {
            let Some(chat) = jid(id).map(|wa| self.norm(&wa)).filter(|chat| !skip(chat)) else { continue };
            self.db.exec(
                "INSERT INTO chats (jid, favorite, fav_id) VALUES (?, ?, ?)
                ON CONFLICT (jid) DO UPDATE SET favorite = excluded.favorite, fav_id = excluded.fav_id",
                params![chat.to_string(), index as i64 + 1, id],
            );
        }
        self.touch_chats();
    }

    /// An archived chat is not pinned.
    fn set_archived(&'static self, chat: &str, on: bool) {
        self.db.exec(
            if on {
                "UPDATE chats SET archived = 1, pinned = 0 WHERE jid = ?"
            } else {
                "UPDATE chats SET archived = 0 WHERE jid = ?"
            },
            [chat],
        );
    }

    /// Drops the messages up to a time. A deleted chat goes too, if nothing newer is there; a cleared one stays, empty.
    fn forget_chat(&'static self, chat: &str, up_to: i64, deleted: bool) {
        let ids: Vec<String> =
            self.db.rows("SELECT id FROM messages WHERE chat = ? AND ts <= ?", params![chat, up_to], |row| row.get(0));
        let done = self.db.transaction(|db| {
            for id in &ids {
                self.db.forget(db, chat, id)?;
            }
            db.execute("DELETE FROM messages WHERE chat = ? AND ts <= ?", params![chat, up_to])?;
            Ok(())
        });
        if let Err(error) = done {
            log::error!("clear: {error}");
            return;
        }
        let empty = !self.db.exists("SELECT 1 FROM messages WHERE chat = ? LIMIT 1", [chat]);
        if empty {
            self.db.exec("UPDATE chats SET unread = 0, marked = 0 WHERE jid = ?", [chat]);
        }
        if empty && deleted {
            self.db.exec("UPDATE chats SET pinned = 0, archived = 0, cleared = 0 WHERE jid = ?", [chat]);
        }
        if !ids.is_empty() {
            if !deleted {
                self.db.exec("UPDATE chats SET cleared = ? WHERE jid = ?", params![up_to.max(1), chat]);
            }
            self.player.expire(chat, &ids);
            self.downloads.forget(chat, &ids);
            self.drop_files(chat, &ids);
            self.emit(&Event::Cleared { chat, deleted: deleted && empty });
        }
        self.touch_chats();
    }

    pub fn remove_msgs(&'static self, chat: &str, ids: &[String]) {
        if ids.is_empty() {
            return;
        }
        let done = self.db.transaction(|db| {
            for id in ids {
                self.db.forget(db, chat, id)?;
                db.prepare_cached("DELETE FROM messages WHERE chat = ? AND id = ?")?.execute([chat, id.as_str()])?;
            }
            Ok(())
        });
        if let Err(error) = done {
            log::error!("remove: {error}");
        }
        self.player.expire(chat, ids);
        self.downloads.forget(chat, ids);
        self.drop_files(chat, ids);
        self.touch_chats();
        self.emit(&Event::Removed { chat, ids, expired: false, deleted: By::Nobody });
    }

    /// By the hidden id when the others in the list go by it, else as WhatsApp knows the chat.
    fn favorite_id(&'static self, chat: &str) -> String {
        if self.db.exists("SELECT 1 FROM chats WHERE fav_id LIKE '%@lid'", [])
            && let Some(number) = jid(chat).filter(|chat| chat.server == Server::User)
            && let Ok(Some(lid)) = self.cli.store.with(|db| db.lid_for_pn(&number))
        {
            return lid.to_non_ad().to_string();
        }
        self.wa_jid(chat).map(|wa| wa.to_string()).unwrap_or_default()
    }

    pub fn settings(&'static self, chat: &str) -> Option<Settings> {
        self.db.one(
            "SELECT pinned, archived, mute_until, unread, marked, favorite, fav_id FROM chats WHERE jid = ?",
            [chat],
            |row| {
                Ok(Settings {
                    pinned: row.get(0)?,
                    archived: row.get(1)?,
                    mute: row.get(2)?,
                    unread: row.get(3)?,
                    marked: row.get(4)?,
                    favorite: row.get(5)?,
                    favorite_id: row.get(6)?,
                })
            },
        )
    }

    pub fn chat_action(&'static self, cmd: &Cmd) {
        let chat = cmd.chat.as_str();
        let (Some(old), Some(wa)) = (self.settings(chat), self.wa_jid(chat)) else { return };
        let last = self.last_message(chat);
        let newest = last.timestamp.max(now());
        let mut undo = true;
        let (patch, code) = match cmd.action.as_str() {
            action @ ("archive" | "unarchive") => {
                let on = action == "archive";
                self.set_archived(chat, on);
                (Patch::archive(&wa, on, last), "archive")
            }
            action @ ("pin" | "unpin") => {
                let on = action == "pin";
                let others = self.db.one("SELECT count(*) FROM chats WHERE pinned > 0 AND jid != ?", [chat], |row| {
                    row.get::<_, i64>(0)
                });
                if on && others.unwrap_or(0) >= MAX_PINNED {
                    self.fail("pin_limit", "");
                    return;
                }
                self.db.exec("UPDATE chats SET pinned = ? WHERE jid = ?", params![if on { now() } else { 0 }, chat]);
                (Patch::pin(&wa, on), "pin")
            }
            "read" => {
                self.mark_read(chat, cmd.quiet, true, "");
                self.flush();
                return;
            }
            "unread" => {
                self.db.exec("UPDATE chats SET marked = 1, unread = max(unread, 1) WHERE jid = ?", [chat]);
                (Patch::mark_chat_as_read(&wa, false, last), "unread")
            }
            action @ ("mute" | "unmute") => {
                let on = action == "mute";
                let length = Some(cmd.secs).filter(|secs| on && *secs > 0);
                let until = length.map(|secs| now().saturating_add(secs));
                self.db.exec(
                    "UPDATE chats SET mute_until = ? WHERE jid = ?",
                    params![until.unwrap_or(if on { FOREVER } else { 0 }), chat],
                );
                (Patch::mute(&wa, on, length.map(|secs| now_ms().saturating_add(secs.saturating_mul(1000)))), "mute")
            }
            action @ ("favorite" | "unfavorite") => {
                if action == "favorite" {
                    self.db.exec(
                        "UPDATE chats SET favorite = (SELECT coalesce(max(favorite), 0) + 1 FROM chats), fav_id = ? WHERE jid = ?",
                        [&self.favorite_id(chat), chat],
                    );
                } else {
                    self.db.exec("UPDATE chats SET favorite = 0, fav_id = '' WHERE jid = ?", [chat]);
                }
                let version = self.db.meta("fav_version").parse().unwrap_or(0);
                let Some(collection) = Collection::from_name(&self.db.meta("fav_patch")).filter(|_| version > 0) else {
                    log::warn!("favorites: kept only here, the phone has sent no list yet");
                    self.flush();
                    return;
                };
                let ids: Vec<String> = self.db.rows(
                    "SELECT fav_id FROM chats WHERE favorite > 0 AND fav_id != '' ORDER BY favorite",
                    [],
                    |row| row.get(0),
                );
                (Patch::favorites(&ids, version, collection), "favorite")
            }
            "clear" => {
                undo = false;
                self.forget_chat(chat, newest, false);
                (Patch::clear_chat(&wa, last), "clear")
            }
            "delete" => {
                undo = false;
                self.forget_chat(chat, newest, true);
                (Patch::delete_chat(&wa, last, false), "delete_chat")
            }
            _ => return,
        };
        self.flush();
        if let Err(error) = self.send_state(&patch) {
            self.fail(code, error);
            if undo {
                self.db.exec(
                    "UPDATE chats SET pinned = ?, archived = ?, mute_until = ?, unread = ?, marked = ?, favorite = ?, fav_id = ? WHERE jid = ?",
                    params![old.pinned, old.archived, old.mute, old.unread, old.marked, old.favorite, old.favorite_id, chat],
                );
                self.flush();
            }
        }
    }
}
