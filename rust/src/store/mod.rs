// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

//! One account per database file. Tables follow whatsmeow's `store/sqlstore` (MPL-2.0), without
//! the account column: the file is the account. The file can also hold the `whatsmeow_*` tables of
//! the Go bridge, which are only ever read, so the user can go back to it.

mod appstate;
mod contacts;
mod device;
mod legacy;
mod messages;
mod signal;

pub use appstate::{AppStateKey, AppStateMac, LtHash};
pub use contacts::{ContactName, MUTED_FOREVER};
pub use device::Device;
pub use legacy::{Adopted, Imported, has_unused_device};
pub use messages::{Decrypted, MessageSecret, PrivacyToken};

use std::fmt;
use std::fs::{self, OpenOptions, Permissions};
use std::io::ErrorKind;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::types::FromSql;
use rusqlite::{Connection, OptionalExtension, Params, Row, TransactionBehavior};

use crate::net::lock;

const VERSION: i64 = 1;

#[derive(Debug)]
pub enum StoreError {
    Sqlite(rusqlite::Error),
    Io(std::io::Error),
    /// The account was logged out; open the file again to pair a new one.
    Deleted,
    /// Written by a newer version, or by another program.
    UnknownVersion(i64),
    /// A stored value has a shape the schema does not allow.
    Corrupt(&'static str),
    InvalidJid,
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sqlite(error) => write!(f, "store: {error}"),
            Self::Io(error) => write!(f, "store: {error}"),
            Self::Deleted => f.write_str("the device was deleted from the store"),
            Self::UnknownVersion(version) => write!(f, "store has unknown version {version}"),
            Self::Corrupt(what) => write!(f, "store has an invalid {what}"),
            Self::InvalidJid => f.write_str("invalid JID for this store"),
        }
    }
}

impl std::error::Error for StoreError {}

impl From<rusqlite::Error> for StoreError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Sqlite(error)
    }
}

impl From<std::io::Error> for StoreError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

pub type Result<T> = std::result::Result<T, StoreError>;

pub struct Store {
    connection: Mutex<Connection>,
    device: RwLock<Arc<Device>>,
    deleted: AtomicBool,
}

/// Typed queries on the locked connection. Inside `Store::with` and `Store::transaction` use only
/// this handle: calling the store again from the closure deadlocks.
#[derive(Clone, Copy)]
pub struct Db<'a> {
    connection: &'a Connection,
}

impl Store {
    /// Opens or creates the file, private to the user, and loads the device or makes a new one.
    pub fn open(path: &Path) -> Result<Self> {
        OpenOptions::new().create(true).append(true).mode(0o600).open(path)?;
        make_private(path);
        let mut connection = Connection::open(path)?;
        connection.busy_timeout(Duration::from_secs(5))?;
        connection.set_prepared_statement_cache_capacity(64);
        connection.execute_batch("PRAGMA journal_mode = WAL; PRAGMA cache_size = -512; PRAGMA temp_store = MEMORY;")?;
        migrate(&mut connection)?;
        let device = Db { connection: &connection }.device()?.unwrap_or_else(Device::generate);
        Ok(Self {
            connection: Mutex::new(connection),
            device: RwLock::new(Arc::new(device)),
            deleted: AtomicBool::new(false),
        })
    }

    /// Runs queries under one lock, each in its own implicit transaction.
    pub fn with<T, E: From<StoreError>>(
        &self,
        run: impl FnOnce(Db<'_>) -> std::result::Result<T, E>,
    ) -> std::result::Result<T, E> {
        let connection = lock(&self.connection);
        self.check()?;
        run(Db { connection: &connection })
    }

    /// Commits when `run` returns `Ok`, rolls back when it returns `Err`.
    pub fn transaction<T, E: From<StoreError>>(
        &self,
        run: impl FnOnce(Db<'_>) -> std::result::Result<T, E>,
    ) -> std::result::Result<T, E> {
        let mut connection = lock(&self.connection);
        self.check()?;
        let transaction =
            connection.transaction_with_behavior(TransactionBehavior::Immediate).map_err(StoreError::from)?;
        let value = run(Db { connection: &transaction })?;
        transaction.commit().map_err(StoreError::from)?;
        Ok(value)
    }

    fn check(&self) -> Result<()> {
        if self.is_deleted() { Err(StoreError::Deleted) } else { Ok(()) }
    }

    pub fn is_deleted(&self) -> bool {
        self.deleted.load(Ordering::Acquire)
    }

    pub fn device(&self) -> Arc<Device> {
        self.device.read().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Changes the device in memory, and on disk once it is paired. A failed write changes nothing.
    pub fn update_device(&self, change: impl FnOnce(&mut Device)) -> Result<()> {
        self.with(|db| {
            let mut slot = self.device.write().unwrap_or_else(PoisonError::into_inner);
            let mut device = Device::clone(&slot);
            change(&mut device);
            if device.jid.is_some() {
                db.put_device(&device)?;
            }
            *slot = Arc::new(device);
            Ok(())
        })
    }

    /// Logs out: erases every table. All later calls return `StoreError::Deleted`.
    pub fn delete(&self) -> Result<()> {
        let mut connection = lock(&self.connection);
        if self.deleted.swap(true, Ordering::AcqRel) {
            return Ok(());
        }
        let erase = |connection: &mut Connection| -> Result<()> {
            connection.execute_batch("PRAGMA secure_delete = ON;")?;
            let transaction = connection.transaction()?;
            self::erase(&transaction)?;
            Db { connection: &transaction }.retire_previous()?;
            transaction.commit()?;
            connection.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")?;
            Ok(())
        };
        let result = erase(&mut connection);
        if result.is_err() {
            self.deleted.store(false, Ordering::Release);
        }
        result
    }
}

const TABLES: [&str; 15] = [
    "waport_device",
    "waport_identity",
    "waport_session",
    "waport_prekey",
    "waport_sender_key",
    "waport_app_state_key",
    "waport_app_state_version",
    "waport_app_state_mac",
    "waport_contact",
    "waport_chat_setting",
    "waport_message_secret",
    "waport_privacy_token",
    "waport_lid_map",
    "waport_decrypted",
    "waport_sent",
];

fn erase(connection: &Connection) -> Result<()> {
    for table in TABLES {
        connection.execute(&format!("DELETE FROM {table}"), [])?;
    }
    Ok(())
}

/// Only the user may read the database and its journals, also when an earlier program made them.
pub fn make_private(database: &Path) {
    for suffix in ["", "-wal", "-shm"] {
        let mut path = database.as_os_str().to_owned();
        path.push(suffix);
        let result = fs::symlink_metadata(&path).and_then(|details| match details.permissions().mode() & 0o077 {
            0 => Ok(()),
            _ if !details.is_file() => Ok(()),
            _ => fs::set_permissions(&path, Permissions::from_mode(0o600)),
        });
        if let Err(error) = result.or_else(|error| if error.kind() == ErrorKind::NotFound { Ok(()) } else { Err(error) }) {
            log::warn!("a database stays open to other users: {error}");
        }
    }
}

/// Our own version row, not `user_version`: the file also belongs to the Go bridge.
fn migrate(connection: &mut Connection) -> Result<()> {
    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let version = match has_table(&transaction, "waport_meta")? {
        true => transaction.query_row("SELECT value FROM waport_meta WHERE key = 'version'", [], |row| row.get(0))?,
        false => 0,
    };
    match version {
        VERSION => Ok(()),
        0 => {
            transaction.execute_batch(include_str!("schema.sql"))?;
            transaction.execute("INSERT INTO waport_meta VALUES ('version', ?1)", [VERSION])?;
            Ok(transaction.commit()?)
        }
        other => Err(StoreError::UnknownVersion(other)),
    }
}

fn has_table(connection: &Connection, name: &str) -> Result<bool> {
    let sql = "SELECT count(*) FROM sqlite_schema WHERE type = 'table' AND name = ?1";
    Ok(connection.query_row(sql, [name], |row| row.get::<_, i64>(0))? != 0)
}

impl Db<'_> {
    fn run(&self, sql: &str, params: impl Params) -> Result<usize> {
        Ok(self.connection.prepare_cached(sql)?.execute(params)?)
    }

    fn row<T>(
        &self,
        sql: &str,
        params: impl Params,
        read: impl FnOnce(&Row<'_>) -> rusqlite::Result<T>,
    ) -> Result<Option<T>> {
        Ok(self.connection.prepare_cached(sql)?.query_row(params, read).optional()?)
    }

    fn value<T: FromSql>(&self, sql: &str, params: impl Params) -> Result<Option<T>> {
        self.row(sql, params, |row| row.get(0))
    }

    fn rows<T>(
        &self,
        sql: &str,
        params: impl Params,
        read: impl FnMut(&Row<'_>) -> rusqlite::Result<T>,
    ) -> Result<Vec<T>> {
        let mut statement = self.connection.prepare_cached(sql)?;
        let rows = statement.query_map(params, read)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}

/// Unix seconds.
pub fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}
