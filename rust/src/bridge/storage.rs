//! The history on disk: one set of columns for the engine, in the two databases that the apps already have.
//!
//! `Kinds` keeps a kind and raw texts. `Labels` keeps ready texts: the engine adds its own columns, and also fills the old
//! ones, so the earlier program can open the file again.
//! In a query, `{text}` is the column of the raw text and `{live}` the filter of the messages that may be shown.

use std::borrow::Cow;
use std::path::Path;
use std::sync::Mutex;

use crate::proto;
use crate::store::make_private;
use rusqlite::{Connection, Params, Row as Record, params};

use crate::bridge::content::context_slot;
use crate::bridge::dialect::{label, text};
use crate::bridge::expiry::forget_quote;
use crate::bridge::json::Value;
use crate::bridge::json::obj;
use crate::bridge::model::{Said, part_of};
use crate::bridge::out::lock;
use crate::bridge::profile::{Deleted, Deletions, Profile};

pub use rusqlite::Result;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Schema {
    Kinds,
    Labels,
}

impl Schema {
    pub fn file(self) -> &'static str {
        match self {
            Self::Kinds => "app.db",
            Self::Labels => "whatstui.db",
        }
    }
}

pub struct Db {
    connection: Mutex<Connection>,
    schema: Schema,
    live: String,
    /// The part of `live` that hides deleted messages.
    pub shown: String,
}

/// A new row of `messages`.
#[derive(Default)]
pub struct Row<'a> {
    pub chat: &'a str,
    pub id: &'a str,
    pub sender: &'a str,
    pub push_name: &'a str,
    pub from_me: bool,
    pub ts: i64,
    pub kind: &'a str,
    pub text: &'a str,
    pub x: &'a str,
    pub quote_id: &'a str,
    pub quote_from: &'a str,
    pub quote_kind: &'a str,
    pub quote_text: &'a str,
    pub quote_thumb: &'a str,
    pub status: i64,
    pub wa_sender: &'a str,
    pub card: &'a str,
    pub forwarded: i64,
    pub expires_at: i64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Conflict {
    Keep,
    /// A later copy fills what the first one lacks, and never undoes an edit.
    Merge,
}

const TABLES: &str = "
CREATE TABLE IF NOT EXISTS chats (
	jid TEXT PRIMARY KEY,
	name TEXT NOT NULL DEFAULT '',
	last_ts INTEGER NOT NULL DEFAULT 0,
	unread INTEGER NOT NULL DEFAULT 0,
	pinned INTEGER NOT NULL DEFAULT 0,
	archived INTEGER NOT NULL DEFAULT 0,
	mute_until INTEGER NOT NULL DEFAULT 0,
	read_only TEXT NOT NULL DEFAULT '',
	wa_jid TEXT NOT NULL DEFAULT '',
	favorite INTEGER NOT NULL DEFAULT 0,
	fav_id TEXT NOT NULL DEFAULT '',
	marked INTEGER NOT NULL DEFAULT 0,
	cleared INTEGER NOT NULL DEFAULT 0,
	verified TEXT NOT NULL DEFAULT '',
	biz_name TEXT NOT NULL DEFAULT ''
);
CREATE TABLE IF NOT EXISTS media (
	chat TEXT NOT NULL,
	id TEXT NOT NULL,
	kind TEXT NOT NULL,
	mime TEXT NOT NULL DEFAULT '',
	seconds INTEGER NOT NULL DEFAULT 0,
	ptt INTEGER NOT NULL DEFAULT 0,
	proto BLOB,
	wa_chat TEXT NOT NULL DEFAULT '',
	wa_sender TEXT NOT NULL DEFAULT '',
	PRIMARY KEY (chat, id)
);
CREATE TABLE IF NOT EXISTS reactions (
	chat TEXT NOT NULL,
	id TEXT NOT NULL,
	sender TEXT NOT NULL,
	emoji TEXT NOT NULL,
	ts INTEGER NOT NULL,
	PRIMARY KEY (chat, id, sender)
);
CREATE TABLE IF NOT EXISTS votes (
	chat TEXT NOT NULL,
	id TEXT NOT NULL,
	voter TEXT NOT NULL,
	options TEXT NOT NULL,
	ts INTEGER NOT NULL,
	PRIMARY KEY (chat, id, voter)
);
CREATE TABLE IF NOT EXISTS receipts (
	chat TEXT NOT NULL,
	id TEXT NOT NULL,
	user TEXT NOT NULL,
	delivered INTEGER NOT NULL DEFAULT 0,
	read INTEGER NOT NULL DEFAULT 0,
	played INTEGER NOT NULL DEFAULT 0,
	PRIMARY KEY (chat, id, user)
);
CREATE TABLE IF NOT EXISTS fav_stickers (
	hash TEXT PRIMARY KEY,
	enc_hash TEXT NOT NULL DEFAULT '',
	action BLOB
);
CREATE TABLE IF NOT EXISTS meta (
	k TEXT PRIMARY KEY,
	v TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS raw (
	chat TEXT NOT NULL,
	id TEXT NOT NULL,
	proto BLOB NOT NULL,
	PRIMARY KEY (chat, id)
);
CREATE TABLE IF NOT EXISTS waiting (
	chat TEXT NOT NULL,
	id TEXT NOT NULL,
	sender TEXT NOT NULL,
	push_name TEXT NOT NULL,
	from_me INTEGER NOT NULL,
	ts INTEGER NOT NULL,
	wa_chat TEXT NOT NULL,
	wa_sender TEXT NOT NULL,
	since INTEGER NOT NULL,
	read INTEGER NOT NULL DEFAULT 0,
	shown INTEGER NOT NULL DEFAULT 0,
	PRIMARY KEY (chat, id)
);";

const KINDS: &str = "
CREATE TABLE IF NOT EXISTS messages (
	chat TEXT NOT NULL,
	id TEXT NOT NULL,
	sender TEXT NOT NULL,
	push_name TEXT NOT NULL DEFAULT '',
	from_me INTEGER NOT NULL,
	ts INTEGER NOT NULL,
	kind TEXT NOT NULL DEFAULT 'text',
	text TEXT NOT NULL DEFAULT '',
	x TEXT NOT NULL DEFAULT '',
	edited INTEGER NOT NULL DEFAULT 0,
	quote_id TEXT NOT NULL DEFAULT '',
	quote_from TEXT NOT NULL DEFAULT '',
	quote_kind TEXT NOT NULL DEFAULT '',
	quote_text TEXT NOT NULL DEFAULT '',
	quote_thumb TEXT NOT NULL DEFAULT '',
	status INTEGER NOT NULL DEFAULT 0,
	wa_sender TEXT NOT NULL DEFAULT '',
	card TEXT NOT NULL DEFAULT '',
	forwarded INTEGER NOT NULL DEFAULT 0,
	starred INTEGER NOT NULL DEFAULT 0,
	expires_at INTEGER NOT NULL DEFAULT 0,
	PRIMARY KEY (chat, id)
);
CREATE INDEX IF NOT EXISTS messages_chat_ts ON messages (chat, ts);";

const LABELS: &str = "
CREATE TABLE IF NOT EXISTS messages (
	chat TEXT NOT NULL,
	id TEXT NOT NULL,
	sender TEXT NOT NULL,
	push_name TEXT NOT NULL DEFAULT '',
	from_me INTEGER NOT NULL,
	ts INTEGER NOT NULL,
	text TEXT NOT NULL,
	quote TEXT NOT NULL DEFAULT '',
	quote_from TEXT NOT NULL DEFAULT '',
	quote_id TEXT NOT NULL DEFAULT '',
	status INTEGER NOT NULL DEFAULT 0,
	wa_sender TEXT NOT NULL DEFAULT '',
	card TEXT NOT NULL DEFAULT '',
	forwarded INTEGER NOT NULL DEFAULT 0,
	call TEXT NOT NULL DEFAULT '',
	expires_at INTEGER NOT NULL DEFAULT 0,
	kept INTEGER NOT NULL DEFAULT 0,
	poll TEXT NOT NULL DEFAULT '',
	PRIMARY KEY (chat, id)
);
CREATE INDEX IF NOT EXISTS messages_chat_ts ON messages (chat, ts);
CREATE TABLE IF NOT EXISTS places (
	chat TEXT NOT NULL,
	id TEXT NOT NULL,
	lat REAL NOT NULL DEFAULT 0,
	lon REAL NOT NULL DEFAULT 0,
	name TEXT NOT NULL DEFAULT '',
	addr TEXT NOT NULL DEFAULT '',
	url TEXT NOT NULL DEFAULT '',
	thumb BLOB,
	PRIMARY KEY (chat, id)
);";

const KINDS_COLUMNS: &str = "messages starred INTEGER NOT NULL DEFAULT 0
messages expires_at INTEGER NOT NULL DEFAULT 0
chats biz_name TEXT NOT NULL DEFAULT ''
messages kept INTEGER NOT NULL DEFAULT 0
messages deleted INTEGER NOT NULL DEFAULT 0
messages kept_by TEXT NOT NULL DEFAULT ''";

const LABELS_COLUMNS: &str = "chats read_only TEXT NOT NULL DEFAULT ''
chats wa_jid TEXT NOT NULL DEFAULT ''
chats favorite INTEGER NOT NULL DEFAULT 0
chats fav_id TEXT NOT NULL DEFAULT ''
chats marked INTEGER NOT NULL DEFAULT 0
chats cleared INTEGER NOT NULL DEFAULT 0
messages wa_sender TEXT NOT NULL DEFAULT ''
messages card TEXT NOT NULL DEFAULT ''
chats verified TEXT NOT NULL DEFAULT ''
chats biz_name TEXT NOT NULL DEFAULT ''
messages quote_from TEXT NOT NULL DEFAULT ''
messages quote_id TEXT NOT NULL DEFAULT ''
messages forwarded INTEGER NOT NULL DEFAULT 0
messages call TEXT NOT NULL DEFAULT ''
messages expires_at INTEGER NOT NULL DEFAULT 0
messages kept INTEGER NOT NULL DEFAULT 0
messages poll TEXT NOT NULL DEFAULT ''
messages kind TEXT NOT NULL DEFAULT ''
messages body TEXT NOT NULL DEFAULT ''
messages x TEXT NOT NULL DEFAULT ''
messages edited INTEGER NOT NULL DEFAULT 0
messages starred INTEGER NOT NULL DEFAULT 0
messages quote_kind TEXT NOT NULL DEFAULT ''
messages quote_text TEXT NOT NULL DEFAULT ''
messages quote_thumb TEXT NOT NULL DEFAULT ''
messages deleted INTEGER NOT NULL DEFAULT 0
messages kept_by TEXT NOT NULL DEFAULT ''";

const LIVE: &str = "messages.kind != 'expired' AND (messages.expires_at = 0 OR messages.expires_at > unixepoch())";
const LIVE_NO_COPIES: &str =
    "messages.kind NOT IN ('expired','hd_copy') AND (messages.expires_at = 0 OR messages.expires_at > unixepoch())";

/// Who deleted a message for everyone, as `messages.deleted` has it. A row that the earlier program emptied has 0, and
/// there the author deleted it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum By {
    #[default]
    Nobody = 0,
    Other = 1,
    User = 2,
}

impl From<i64> for By {
    fn from(value: i64) -> Self {
        match value {
            1 => Self::Other,
            2 => Self::User,
            _ => Self::Nobody,
        }
    }
}

impl By {
    pub fn text(self) -> &'static str {
        match self {
            Self::Nobody => "",
            Self::Other => "other",
            Self::User => "own",
        }
    }
}

/// The rows that the app may see, by what it wants of deleted messages.
fn shown(deleted: &Deletions) -> String {
    let hides = |by: By, policy: Deleted| {
        let author = i64::from(by == By::User);
        let by = by as i64;
        let row = format!(
            " AND messages.deleted != {by} AND NOT (messages.kind = 'revoked' AND messages.deleted = 0 AND messages.from_me = {author})"
        );
        if policy == Deleted::Vanish { row } else { String::new() }
    };
    "1".to_owned() + &hides(By::Other, deleted.by_other) + &hides(By::User, deleted.by_user)
}

const READ_ONLY: [(&str, &str); 4] = [
    ("official", "Only WhatsApp can send messages"),
    ("admins", "Only admins can send messages"),
    ("left", "You can't send messages to this group because you're no longer a participant"),
    ("cant", "You can't send messages to this chat"),
];

pub const EVERY_TABLE: [&str; 6] = ["media", "raw", "reactions", "votes", "receipts", "waiting"];

impl Db {
    /// Rows of an older version point into `old_cache`.
    pub fn open(folder: &Path, profile: &Profile, cache: &str, old_cache: Option<&str>) -> Result<Self> {
        let (own, columns) = match profile.schema {
            Schema::Kinds => (KINDS, KINDS_COLUMNS),
            Schema::Labels => (LABELS, LABELS_COLUMNS),
        };
        let path = folder.join(profile.schema.file());
        let connection = Connection::open(&path)?;
        make_private(&path);
        connection.set_prepared_statement_cache_capacity(48);
        connection.busy_timeout(std::time::Duration::from_secs(5))?;
        connection.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA secure_delete=ON; PRAGMA cache_size=-1024; PRAGMA journal_size_limit=4194304;",
        )?;
        connection.execute_batch(TABLES)?;
        connection.execute_batch(own)?;
        for column in columns.lines() {
            let (table, column) = column.split_once(' ').unwrap_or_default();
            match connection.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column}")) {
                Err(error) if !error.to_string().contains("duplicate column") => return Err(error),
                _ => {}
            }
        }
        let live = if profile.can.hide_copies { LIVE_NO_COPIES } else { LIVE };
        let shown = shown(&profile.deleted);
        let db = Self {
            connection: Mutex::new(connection),
            schema: profile.schema,
            live: format!("{live} AND {shown}"),
            shown,
        };
        match profile.schema {
            Schema::Kinds => db.migrate_kinds(profile.can.hide_copies, live, cache, old_cache)?,
            Schema::Labels => db.migrate_labels(cache)?,
        }
        Ok(db)
    }

    fn migrate_kinds(&self, hide_copies: bool, live: &str, cache: &str, old_cache: Option<&str>) -> Result<()> {
        let mut script = "CREATE INDEX IF NOT EXISTS messages_expiry ON messages (expires_at) WHERE expires_at > 0 AND kind != 'expired';".to_owned();
        for (name, when) in [("insert", "INSERT"), ("update", "UPDATE OF quote_id, quote_text, quote_thumb")] {
            script += &format!(
                "CREATE TRIGGER IF NOT EXISTS expired_quote_{name} AFTER {when} ON messages
                WHEN NEW.quote_id != '' AND NEW.quote_kind != 'expired' AND EXISTS (
                    SELECT 1 FROM messages WHERE chat=NEW.chat AND id=NEW.quote_id AND NOT ({live}))
                BEGIN
                    UPDATE messages SET quote_from='',quote_kind='expired',quote_text='',quote_thumb='' WHERE chat=NEW.chat AND id=NEW.id;
                END;"
            );
        }
        lock(&self.connection).execute_batch(&script)?;
        if let Some(old) = old_cache {
            self.once("renamed", |db| {
                let (old, new) = (format!("{old}/media/"), format!("{cache}/media/"));
                for column in ["x", "quote_thumb"] {
                    db.execute(
                        &format!("UPDATE messages SET {column} = replace({column}, ?1, ?2) WHERE instr({column}, ?1)"),
                        [&old, &new],
                    )?;
                }
                Ok(())
            })?;
        }
        if hide_copies {
            self.once("lab_hd_copies", |db| {
                db.execute_batch(
                    "UPDATE messages AS u SET kind = 'hd_copy' WHERE u.kind = 'unsupported'
                    AND u.text = '' AND u.starred = 0 AND u.quote_id = ''
                    AND NOT EXISTS (SELECT 1 FROM reactions r WHERE r.chat = u.chat AND r.id = u.id)
                    AND EXISTS (SELECT 1 FROM messages p WHERE p.chat = u.chat AND p.sender = u.sender
                        AND p.kind IN ('image', 'video', 'gif', 'ptv') AND p.ts BETWEEN u.ts - 60 AND u.ts)",
                )
            })?;
            self.once("lab_otp", |db| {
                db.execute_batch(
                    "UPDATE messages SET kind = 'otp' WHERE kind = 'placeholder' AND from_me = 0 AND push_name = ''
                    AND chat IN (SELECT jid FROM chats WHERE biz_name != '')",
                )
            })?;
        }
        Ok(())
    }

    /// Gives a kind to the rows that only have a label: those of the earlier program.
    fn migrate_labels(&self, cache: &str) -> Result<()> {
        self.transaction(|db| {
            db.execute_batch(
                "CREATE INDEX IF NOT EXISTS messages_expiry ON messages (expires_at) WHERE expires_at > 0;
                CREATE INDEX IF NOT EXISTS messages_no_kind ON messages (chat) WHERE kind = '';
                UPDATE messages SET kept = expires_at, expires_at = 0 WHERE kept = 1 AND expires_at > 0;",
            )?;
            db.execute("UPDATE chats SET read_only = ? WHERE jid = '0@s.whatsapp.net'", [text::tr(READ_ONLY[0].1)])?;
            let old = db
                .prepare(
                    "SELECT m.rowid, m.chat, m.id, m.text, m.quote, m.quote_id, m.call, m.poll, m.card, COALESCE(d.kind, ''), COALESCE(d.ptt, 0), d.proto,
                    p.lat, p.lon, p.name, p.addr, p.url, p.thumb FROM messages m LEFT JOIN media d USING (chat, id) LEFT JOIN places p USING (chat, id)
                    WHERE m.kind = ''",
                )?
                .query_map([], |row| {
                    let place = row.get::<_, Option<f64>>(12)?.is_some().then(|| {
                        Ok::<_, rusqlite::Error>(obj! {
                            "lat": row.get::<_, f64>(12)?, "lon": row.get::<_, f64>(13)?, "name": row.get::<_, String>(14)?,
                            "addr": row.get::<_, String>(15)?, "url": row.get::<_, String>(16)?,
                        })
                    });
                    Ok(Labelled {
                        rowid: row.get(0)?,
                        chat: row.get(1)?,
                        id: row.get(2)?,
                        text: row.get(3)?,
                        quote: row.get(4)?,
                        quote_id: row.get(5)?,
                        call: row.get(6)?,
                        poll: row.get(7)?,
                        card: row.get(8)?,
                        media: row.get(9)?,
                        ptt: row.get(10)?,
                        proto: row.get(11)?,
                        place: place.transpose()?,
                        map: row.get(17)?,
                    })
                })?
                .collect::<Result<Vec<_>>>()?;
            for row in old {
                let (kind, body, x, edited) = row.facts(cache);
                let quote_kind = if row.quote_id.is_empty() && row.quote.is_empty() { "" } else { "text" };
                db.prepare_cached("UPDATE messages SET kind = ?, body = ?, x = ?, edited = ?, quote_kind = ?, quote_text = quote WHERE rowid = ?")?
                    .execute(params![kind, body, if x == Value::Null { String::new() } else { x.to_string() }, edited, quote_kind, row.rowid])?;
            }
            Ok(())
        })
    }

    fn once(&self, key: &str, work: impl FnOnce(&Connection) -> Result<()>) -> Result<()> {
        if !self.meta(key).is_empty() {
            return Ok(());
        }
        self.transaction(|db| {
            work(db)?;
            set_meta(db, key, "1")
        })
    }

    pub fn sql<'a>(&self, sql: &'a str) -> Cow<'a, str> {
        if !sql.contains('{') {
            return sql.into();
        }
        let text = if self.schema == Schema::Kinds { "text" } else { "body" };
        sql.replace("{live}", &self.live).replace("{text}", text).into()
    }

    pub fn transaction<T>(&self, work: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        let mut connection = lock(&self.connection);
        let transaction = connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let result = work(&transaction)?;
        transaction.commit()?;
        Ok(result)
    }

    pub fn try_exec(&self, sql: &str, params: impl Params) -> Result<usize> {
        lock(&self.connection).prepare_cached(&self.sql(sql))?.execute(params)
    }

    pub fn exec(&self, sql: &str, params: impl Params) -> usize {
        self.try_exec(sql, params).unwrap_or_else(|error| {
            log::error!("history: {error}");
            0
        })
    }

    pub fn one<T>(&self, sql: &str, params: impl Params, map: impl FnOnce(&Record<'_>) -> Result<T>) -> Option<T> {
        let connection = lock(&self.connection);
        match connection.prepare_cached(&self.sql(sql)).and_then(|mut statement| statement.query_row(params, map)) {
            Ok(value) => Some(value),
            Err(rusqlite::Error::QueryReturnedNoRows) => None,
            Err(error) => {
                log::error!("history: {error}");
                None
            }
        }
    }

    pub fn rows<T>(&self, sql: &str, params: impl Params, map: impl FnMut(&Record<'_>) -> Result<T>) -> Vec<T> {
        let connection = lock(&self.connection);
        connection
            .prepare_cached(&self.sql(sql))
            .and_then(|mut statement| statement.query_map(params, map)?.collect())
            .unwrap_or_else(|error| {
                log::error!("history: {error}");
                Vec::new()
            })
    }

    pub fn exists(&self, sql: &str, params: impl Params) -> bool {
        self.one(sql, params, |_| Ok(())).is_some()
    }

    pub fn meta(&self, key: &str) -> String {
        self.one("SELECT v FROM meta WHERE k = ?", [key], |row| row.get(0)).unwrap_or_default()
    }

    pub fn set_meta(&self, key: &str, value: &str) {
        if let Err(error) = set_meta(&lock(&self.connection), key, value) {
            log::error!("history: {error}");
        }
    }

    pub fn wipe(&self) -> Result<()> {
        self.transaction(|db| {
            for table in self.tables().chain(["chats", "fav_stickers", "meta"]) {
                db.execute_batch(&format!("DELETE FROM {table}"))?;
            }
            Ok(())
        })?;
        lock(&self.connection)
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE); VACUUM; PRAGMA wal_checkpoint(TRUNCATE);")
    }

    pub fn put(&self, row: &Row<'_>, conflict: Conflict) -> Result<bool> {
        let old_text = if self.schema == Schema::Labels { (", text", ", ''") } else { ("", "") };
        let merge = "UPDATE SET kind = CASE WHEN kind = 'revoked' THEN kind ELSE excluded.kind END,
            {text} = CASE WHEN kind = 'revoked' OR edited = 1 THEN {text} ELSE excluded.{text} END,
            x = CASE WHEN kind = 'revoked' THEN x ELSE excluded.x END,
            status = max(status, excluded.status), card = excluded.card,
            push_name = CASE WHEN excluded.push_name != '' THEN excluded.push_name ELSE push_name END,
            quote_id = CASE WHEN quote_id = '' THEN excluded.quote_id ELSE quote_id END,
            quote_from = CASE WHEN quote_from = '' THEN excluded.quote_from ELSE quote_from END,
            quote_kind = CASE WHEN quote_kind = '' THEN excluded.quote_kind ELSE quote_kind END,
            quote_text = CASE WHEN quote_text = '' THEN excluded.quote_text ELSE quote_text END,
            quote_thumb = CASE WHEN quote_thumb = '' THEN excluded.quote_thumb ELSE quote_thumb END,
            forwarded = max(forwarded, excluded.forwarded),
            expires_at = CASE WHEN kept > 0 THEN 0 WHEN expires_at = 0 THEN excluded.expires_at
                WHEN excluded.expires_at = 0 THEN expires_at ELSE min(expires_at, excluded.expires_at) END";
        let sql = format!(
            "INSERT INTO messages (chat, id, sender, push_name, from_me, ts, kind, {{text}}, x, quote_id, quote_from, quote_kind, quote_text,
            quote_thumb, status, wa_sender, card, forwarded, expires_at{}) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?{})
            ON CONFLICT (chat, id) DO {}",
            old_text.0,
            old_text.1,
            if conflict == Conflict::Merge { merge } else { "NOTHING" }
        );
        let done = self.try_exec(
            &sql,
            params![
                row.chat,
                row.id,
                row.sender,
                row.push_name,
                row.from_me,
                row.ts,
                row.kind,
                row.text,
                row.x,
                row.quote_id,
                row.quote_from,
                row.quote_kind,
                row.quote_text,
                row.quote_thumb,
                row.status,
                row.wa_sender,
                row.card,
                row.forwarded,
                row.expires_at
            ],
        );
        let changed = done? > 0;
        self.mirror(row.chat, row.id);
        Ok(changed)
    }

    /// For a message that expired before it came: an older copy must not show it later.
    pub fn tombstone(&self, chat: &str, id: &str, sender: &str, from_me: bool, ts: i64, expires: i64) {
        if self.schema == Schema::Kinds {
            self.exec(
                "INSERT INTO messages (chat, id, sender, from_me, ts, kind, expires_at) VALUES (?, ?, ?, ?, ?, 'expired', ?)
                ON CONFLICT (chat, id) DO UPDATE SET expires_at = excluded.expires_at",
                params![chat, id, sender, from_me, ts, expires],
            );
        }
    }

    /// The labels schema has no value for a message that was not sent: it stays pending.
    pub fn failed_status(&self) -> i64 {
        if self.schema == Schema::Kinds { -1 } else { 0 }
    }

    pub fn forget_meta(&self, keys: &[&str]) {
        for key in keys {
            self.exec("DELETE FROM meta WHERE k = ?", [key]);
        }
    }

    /// Every table with rows of messages.
    pub fn tables(&self) -> impl Iterator<Item = &'static str> {
        let places: &[&str] = if self.schema == Schema::Labels { &["places"] } else { &[] };
        ["messages"].into_iter().chain(EVERY_TABLE).chain(places.iter().copied())
    }

    /// Writes the texts that the earlier program reads. After each change of a message.
    pub fn mirror(&self, chat: &str, id: &str) {
        if self.schema == Schema::Kinds {
            return;
        }
        let row = self.one(
            "SELECT messages.kind, body, x, edited, from_me, quote_kind, quote_text, COALESCE(seconds, 0), proto FROM messages LEFT JOIN media
            USING (chat, id) WHERE chat = ? AND id = ?",
            [chat, id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, bool>(3)?,
                    row.get::<_, bool>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, String>(6)?,
                    row.get::<_, u32>(7)?,
                    row.get::<_, Option<Vec<u8>>>(8)?,
                ))
            },
        );
        let Some((kind, body, x, edited, from_me, quote_kind, quote_text, seconds, proto)) = row else { return };
        let x = Value::parse(&x).unwrap_or_default();
        let file = part_of(proto.as_deref()).and_then(|part| part.document_message?.file_name).unwrap_or_default();
        let text = label(&Said { kind: &kind, text: &body, x: &x, seconds, file: &file, from_me, edited });
        let quote = label(&Said { kind: &quote_kind, text: &quote_text, ..Said::default() });
        let call = x.get("call").map(Value::to_string).unwrap_or_default();
        let poll = if kind == "poll" {
            let (options, multi) = crate::bridge::model::poll_options(&x);
            let options: Vec<Value> = options.iter().map(|name| obj! {"name": name, "count": 0}).collect();
            obj! {"name": &body, "multi"?: multi, "options": options}.to_string()
        } else {
            String::new()
        };
        self.exec(
            "UPDATE messages SET text = ?, quote = ?, call = ?, poll = ? WHERE chat = ? AND id = ?",
            params![text, quote, call, poll, chat, id],
        );
        if let Some(place) = x.get("loc") {
            let title = Some(place.str("name")).filter(|title| !title.is_empty()).unwrap_or(&body);
            self.exec(
                "INSERT INTO places (chat, id, lat, lon, name, addr, url) VALUES (?, ?, ?, ?, ?, ?, ?) ON CONFLICT (chat, id) DO NOTHING",
                params![
                    chat,
                    id,
                    place.float("lat").unwrap_or(0.0),
                    place.float("lon").unwrap_or(0.0),
                    title,
                    place.str("addr"),
                    place.str("url")
                ],
            );
        }
    }

    pub fn read_only_code(&self, stored: String) -> String {
        if self.schema == Schema::Kinds || stored.is_empty() {
            return stored;
        }
        READ_ONLY
            .iter()
            .find(|(_, key)| text::all(key).any(|text| text == stored))
            .map_or("cant", |(code, _)| code)
            .to_owned()
    }

    pub fn read_only_stored(&self, code: &'static str) -> &'static str {
        match self.schema {
            Schema::Kinds => code,
            Schema::Labels => READ_ONLY.iter().find(|(name, _)| *name == code).map_or("", |(_, key)| text::tr(key)),
        }
    }

    /// An expired message leaves only its id, so an old page of history cannot bring it back.
    /// The labels schema has no place for that mark: its row goes.
    /// Gives the ids of the replies that changed.
    pub fn bury(&self, db: &Connection, chat: &str, id: &str) -> Result<Vec<String>> {
        let replies = self.strip_copies(db, chat, id, "expired")?;
        match self.schema {
            Schema::Kinds => db.prepare_cached(
                "UPDATE messages SET kind = 'expired', text = '', x = '', card = '', push_name = '', quote_id = '', quote_from = '', quote_kind = '',
                quote_text = '', quote_thumb = '', edited = 0, starred = 0, forwarded = 0 WHERE chat = ? AND id = ?",
            )?,
            Schema::Labels => db.prepare_cached("DELETE FROM messages WHERE chat = ? AND id = ?")?,
        }
        .execute([chat, id])?;
        self.forget(db, chat, id)?;
        Ok(replies)
    }

    /// Everything about a message but its row.
    pub fn forget(&self, db: &Connection, chat: &str, id: &str) -> Result<()> {
        for table in self.tables().skip(1) {
            db.prepare_cached(&format!("DELETE FROM {table} WHERE chat = ? AND id = ?"))?.execute([chat, id])?;
        }
        Ok(())
    }

    /// The replies carry a full copy of what they quote: in their columns, their media and their original bytes.
    pub fn strip_copies(&self, db: &Connection, chat: &str, id: &str, kind: &str) -> Result<Vec<String>> {
        let replies = db
            .prepare_cached(
                "SELECT id, media.proto FROM messages LEFT JOIN media USING (chat, id) WHERE chat = ? AND quote_id = ?",
            )?
            .query_map([chat, id], |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<Vec<u8>>>(1)?)))?
            .collect::<Result<Vec<_>>>()?;
        let mut changed = Vec::with_capacity(replies.len());
        for (reply, blob) in replies {
            db.prepare_cached("DELETE FROM raw WHERE chat = ? AND id = ?")?.execute([chat, &reply])?;
            if let Some(mut part) = part_of(blob.as_deref())
                && let Some(context) = context_slot(&mut part).and_then(Option::as_mut)
            {
                forget_quote(context);
                db.prepare_cached("UPDATE media SET proto = ? WHERE chat = ? AND id = ?")?.execute(params![
                    proto::encode(&part),
                    chat,
                    reply
                ])?;
            }
            changed.push(reply);
        }
        let old = match (self.schema, kind) {
            (Schema::Kinds, _) => "",
            (Schema::Labels, "revoked") => ", quote = ''",
            (Schema::Labels, _) => ", quote = '', quote_id = ''",
        };
        db.prepare_cached(&format!(
            "UPDATE messages SET quote_from = '', quote_kind = ?, quote_text = '', quote_thumb = ''{old} WHERE chat = ? AND quote_id = ?"
        ))?
        .execute([kind, chat, id])?;
        Ok(changed)
    }
}

fn set_meta(db: &Connection, key: &str, value: &str) -> Result<()> {
    db.prepare_cached("INSERT INTO meta (k, v) VALUES (?, ?) ON CONFLICT (k) DO UPDATE SET v = excluded.v")?
        .execute(params![key, value])?;
    Ok(())
}

/// A row that only has the texts of the plain dialect.
struct Labelled {
    rowid: i64,
    chat: String,
    id: String,
    text: String,
    quote: String,
    quote_id: String,
    call: String,
    poll: String,
    card: String,
    media: String,
    ptt: bool,
    proto: Option<Vec<u8>>,
    place: Option<Value>,
    map: Option<Vec<u8>>,
}

impl Labelled {
    fn facts(&self, cache: &str) -> (&'static str, String, Value, bool) {
        let revoked = ["🚫 You deleted this message", "🚫 This message was deleted"]
            .into_iter()
            .any(|key| text::all(key).any(|text| text == self.text));
        if revoked {
            return ("revoked", String::new(), Value::Null, false);
        }
        let edited = text::all(" (edited)").find_map(|mark| self.text.strip_suffix(mark));
        let body = edited.unwrap_or(&self.text);
        let edited = edited.is_some();
        if let Some(call) = Value::parse(&self.call).filter(|call| !call.is_zero()) {
            return ("call", String::new(), obj! {"call": call}, false);
        }
        if let Some(poll) = Value::parse(&self.poll).filter(|poll| !poll.is_zero()) {
            let options: Vec<&str> = poll.list("options").iter().map(|option| option.str("name")).collect();
            return (
                "poll",
                poll.str("name").to_owned(),
                obj! {"poll": obj! {"options": options, "multi": poll.bool("multi")}},
                false,
            );
        }
        if let Some(place) = &self.place {
            let live = text::all("📍 Live location").any(|text| text == body);
            let mut x = obj! {"loc": place};
            let path = Path::new(cache)
                .join("media")
                .join(format!("{}.x.jpg", crate::bridge::files::key(&self.chat, &self.id)));
            if self.map.as_ref().is_some_and(|map| crate::bridge::picture::save_thumb(&path, map)) {
                x.put("thumb", crate::bridge::files::text(&path));
            }
            return (if live { "live_location" } else { "location" }, String::new(), x, false);
        }
        if !self.card.is_empty() {
            return ("card", body.to_owned(), Value::Null, edited);
        }
        let caption = |label: Option<&str>| {
            let label = label.unwrap_or("");
            body.strip_prefix(label).and_then(|rest| rest.strip_prefix(" · ")).unwrap_or("").to_owned()
        };
        let starts = |key| text::all(key).find(|label| body.starts_with(label));
        let part = part_of(self.proto.as_deref());
        match self.media.as_str() {
            "audio" => (if self.ptt { "ptt" } else { "audio" }, String::new(), Value::Null, edited),
            "image" => ("image", caption(starts("📷 Photo")), Value::Null, edited),
            "video" => {
                let gif = part.as_ref().and_then(|part| part.video_message.as_ref()?.gif_playback) == Some(true);
                (if gif { "gif" } else { "video" }, caption(starts("🎥 Video")), Value::Null, edited)
            }
            "document" => {
                let name = part
                    .as_ref()
                    .and_then(|part| part.document_message.as_ref()?.file_name.clone())
                    .unwrap_or_default();
                ("document", caption(Some(&format!("📄 {name}"))), Value::Null, edited)
            }
            "sticker" => ("sticker", String::new(), Value::Null, false),
            _ => match body.strip_prefix("👤 ") {
                Some(name) => (
                    "contact",
                    String::new(),
                    obj! {"contacts": vec![obj! {"name": name, "phones": Vec::<Value>::new()}]},
                    false,
                ),
                None => ("text", body.to_owned(), Value::Null, edited),
            },
        }
    }
}
