// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

//! What a file left by the Go bridge still gives: its linked device, and the data in a format of
//! whatsmeow itself. Sessions, sender keys and the identities of others are never read: their
//! blobs are of a GPL library.

use std::path::Path;
use std::sync::{Arc, PoisonError};
use std::time::Duration;

use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior};

use super::appstate::LtHash;
use super::{Db, Device, Result, Store, StoreError, has_table, now};
use crate::appstate::hash::LtSum;
use crate::binary::Jid;
use crate::crypto::{DJB_TYPE, KeyPair, PreKey, random, sha256, verify};
use crate::net::lock;
use crate::proto::adv::ADVSignedDeviceIdentity;
use crate::signal::Address;

const DAY: i64 = 24 * 60 * 60;

/// Rows copied from the tables of the Go bridge.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Imported {
    pub prekeys: usize,
    pub app_state_keys: usize,
    /// Collections that go on from their version. The others get a full sync.
    pub collections: usize,
    pub chat_settings: usize,
    pub contacts: usize,
    pub lid_mappings: usize,
    pub message_secrets: usize,
    pub privacy_tokens: usize,
    pub decrypted: usize,
    pub sent: usize,
}

/// What `Store::adopt_previous` found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Adopted {
    Nothing,
    Device(Imported),
    /// There is a device, but its keys cannot work. A pairing is the only way on. The next start
    /// tries again.
    Unusable,
}

/// The first device of the Go bridge, the one that it uses.
struct Previous {
    jid: String,
    fingerprint: [u8; 32],
}

/// What the previous device still means for us.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Standing {
    /// Nobody tried it.
    Unused,
    /// The server refused it. Its history stays for the next pairing of the same account.
    Refused,
    /// We have a device: this one, or a newer one.
    Replaced,
    LoggedOut,
}

fn previous_device(connection: &Connection) -> Result<Option<Previous>> {
    if !has_table(connection, "whatsmeow_device")? {
        return Ok(None);
    }
    let sql = "SELECT jid, CAST(noise_key AS BLOB) FROM whatsmeow_device ORDER BY rowid LIMIT 1";
    let read = |row: &rusqlite::Row<'_>| {
        Ok(Previous { jid: row.get(0)?, fingerprint: sha256(&[&row.get::<_, Vec<u8>>(1)?]) })
    };
    Ok(connection.query_row(sql, [], read).optional()?)
}

fn standing(connection: &Connection, previous: &Previous) -> Result<Standing> {
    if !has_table(connection, "waport_meta")? {
        return Ok(Standing::Unused);
    }
    let db = Db { connection };
    if db.value::<i64>("SELECT id FROM waport_device", [])?.is_some() {
        return Ok(Standing::Replaced);
    }
    let retired: Option<Vec<u8>> = db.value("SELECT value FROM waport_meta WHERE key = 'retired'", [])?;
    Ok(match retired {
        Some(retired) if retired == previous.fingerprint => match db.has_mark("refused")? {
            true => Standing::Refused,
            false => Standing::LoggedOut,
        },
        None if db.has_mark("logged_in_once")? => Standing::LoggedOut,
        _ => Standing::Unused,
    })
}

/// If the first start with this file would take over the device of the Go bridge. It changes nothing.
pub fn has_unused_device(path: &Path) -> Result<bool> {
    if !path.exists() {
        return Ok(false);
    }
    let connection = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    connection.busy_timeout(Duration::from_secs(5))?;
    let Some(previous) = previous_device(&connection)? else { return Ok(false) };
    Ok(standing(&connection, &previous)? == Standing::Unused)
}

fn has_column(connection: &Connection, table: &str, column: &str) -> Result<bool> {
    let sql = "SELECT count(*) FROM pragma_table_info(?1) WHERE name = ?2";
    Ok(connection.query_row(sql, [table, column], |row| row.get::<_, i64>(0))? != 0)
}

/// `None` when the row cannot be a working device.
fn read_device(connection: &Connection) -> Result<Option<Device>> {
    const TABLE: &str = "whatsmeow_device";
    if !has_column(connection, TABLE, "adv_account_sig")? {
        return Ok(None);
    }
    let optional = |name: &str| -> Result<String> {
        Ok(if has_column(connection, TABLE, name)? { name.to_owned() } else { "NULL".to_owned() })
    };
    let sql = format!(
        "SELECT jid, {}, registration_id, noise_key, identity_key, signed_pre_key, signed_pre_key_id,
		        signed_pre_key_sig, adv_key, adv_details, adv_account_sig, adv_account_sig_key, adv_device_sig,
		        platform, business_name, push_name, {}, {}
		 FROM whatsmeow_device ORDER BY rowid LIMIT 1",
        optional("lid")?,
        optional("lid_migration_ts")?,
        optional("companion_meta_nonce")?,
    );
    let read = |row: &rusqlite::Row<'_>| {
        let text = |index| Ok::<_, rusqlite::Error>(row.get::<_, Option<String>>(index)?.unwrap_or_default());
        let parse = |text: String| text.parse::<Jid>().ok();
        Ok(Device {
            jid: parse(row.get(0)?),
            lid: parse(text(1)?).filter(|lid| !lid.user.is_empty()),
            registration_id: row.get(2)?,
            noise_key: KeyPair::from_private(row.get(3)?),
            identity_key: KeyPair::from_private(row.get(4)?),
            signed_prekey: PreKey {
                id: row.get(6)?,
                pair: KeyPair::from_private(row.get(5)?),
                signature: Some(row.get(7)?),
            },
            adv_secret: row.get::<_, Vec<u8>>(8)?.try_into().unwrap_or_else(|_| random()),
            account: ADVSignedDeviceIdentity {
                details: Some(row.get(9)?),
                account_signature: Some(row.get(10)?),
                account_signature_key: Some(row.get(11)?),
                device_signature: Some(row.get(12)?),
                ..Default::default()
            },
            platform: text(13)?,
            business_name: text(14)?,
            push_name: text(15)?,
            lid_migration_timestamp: row.get::<_, Option<i64>>(16)?.unwrap_or(0),
            meta_nonce: text(17)?,
        })
    };
    let device = match connection.query_row(&sql, [], read).optional() {
        Err(error @ rusqlite::Error::SqliteFailure(..)) => return Err(error.into()),
        Err(error) => {
            log::warn!("the device of the earlier program is not valid: {error}");
            return Ok(None);
        }
        Ok(device) => device,
    };
    Ok(device.filter(|device| {
        let prekey = &device.signed_prekey;
        let signature = prekey.signature.unwrap_or([0; 64]);
        let is_signed = verify(device.identity_key.public(), &[&[DJB_TYPE], prekey.pair.public()], &signature);
        device.jid.is_some() && is_signed
    }))
}

/// `INSERT ... SELECT` from a table of `account`. `{column}` becomes `optional`, or NULL in a file
/// of an older version. No table, no rows.
fn copy(connection: &Connection, account: &str, from: &str, optional: &str, sql: &str) -> Result<usize> {
    if !has_table(connection, from)? {
        return Ok(0);
    }
    let column = if has_column(connection, from, optional)? { optional } else { "NULL" };
    let copied = connection.execute(&sql.replace("{column}", column), [account]);
    optional_part(from, copied.map_err(StoreError::from))
}

/// Everything but the device can come again or be missed, so a table with an unknown shape does not
/// stop the import. A full disk does: the next start has to try again.
fn optional_part(table: &str, result: Result<usize>) -> Result<usize> {
    use rusqlite::ErrorCode::{ConstraintViolation, TypeMismatch, Unknown};
    match result {
        Err(StoreError::Sqlite(rusqlite::Error::SqliteFailure(error, text)))
            if !matches!(error.code, ConstraintViolation | TypeMismatch | Unknown) =>
        {
            Err(rusqlite::Error::SqliteFailure(error, text).into())
        }
        Err(StoreError::Sqlite(error)) => {
            log::warn!("skipped {table} of the earlier program: {error}");
            Ok(0)
        }
        result => result,
    }
}

/// The names and secrets, which do not depend on the device. Rows of ours win.
fn copy_common(connection: &Connection, account: &str) -> Result<Imported> {
    let copy = |from, optional, sql| copy(connection, account, from, optional, sql);
    Ok(Imported {
        contacts: copy(
            "whatsmeow_contacts",
            "redacted_phone",
            "INSERT INTO waport_contact
			 SELECT their_jid, first_name, full_name, push_name, business_name, {column}
			 FROM whatsmeow_contacts WHERE our_jid = ?1
			 ON CONFLICT DO UPDATE SET first_name = coalesce(first_name, excluded.first_name),
			        full_name = coalesce(full_name, excluded.full_name),
			        push_name = coalesce(push_name, excluded.push_name),
			        business_name = coalesce(business_name, excluded.business_name),
			        redacted_phone = coalesce(redacted_phone, excluded.redacted_phone)",
        )?,
        lid_mappings: copy(
            "whatsmeow_lid_map",
            "",
            "INSERT OR IGNORE INTO waport_lid_map SELECT lid, pn FROM whatsmeow_lid_map WHERE ?1 <> ''",
        )?,
        message_secrets: copy(
            "whatsmeow_message_secrets",
            "",
            "INSERT OR IGNORE INTO waport_message_secret
			 SELECT message_id, chat_jid, sender_jid, key FROM whatsmeow_message_secrets WHERE our_jid = ?1",
        )?,
        privacy_tokens: copy(
            "whatsmeow_privacy_tokens",
            "sender_timestamp",
            "INSERT OR IGNORE INTO waport_privacy_token
			 SELECT their_jid, token, timestamp, {column} FROM whatsmeow_privacy_tokens WHERE our_jid = ?1",
        )?,
        ..Imported::default()
    })
}

/// The keys, the app state and the buffers of the device itself.
fn copy_device_data(connection: &Connection, account: &str) -> Result<Imported> {
    let copy = |from, optional, sql: &str| copy(connection, account, from, optional, sql);
    let mut imported = copy_common(connection, account)?;
    imported.prekeys = copy(
        "whatsmeow_pre_keys",
        "",
        "INSERT OR IGNORE INTO waport_prekey SELECT key_id, key, uploaded <> 0 FROM whatsmeow_pre_keys WHERE jid = ?1",
    )?;
    imported.app_state_keys = copy(
        "whatsmeow_app_state_sync_keys",
        "",
        "INSERT OR IGNORE INTO waport_app_state_key
		 SELECT key_id, key_data, fingerprint, timestamp FROM whatsmeow_app_state_sync_keys WHERE jid = ?1",
    )?;
    if imported.app_state_keys > 0 {
        let copied = copy_collections(connection, account);
        let is_broken = copied.is_err();
        imported.collections = optional_part("the app state", copied)?;
        if is_broken {
            connection.execute("DELETE FROM waport_app_state_mac", [])?;
            connection.execute("DELETE FROM waport_app_state_version", [])?;
        }
    }
    imported.chat_settings = copy(
        "whatsmeow_chat_settings",
        "wasa_root_secret_id",
        "INSERT OR IGNORE INTO waport_chat_setting
		 SELECT chat_jid, muted_until, pinned <> 0, archived <> 0, coalesce({column}, '')
		 FROM whatsmeow_chat_settings WHERE our_jid = ?1",
    )?;
    copy(
        "whatsmeow_nct_salt",
        "",
        "UPDATE waport_device SET nct_salt = (SELECT salt FROM whatsmeow_nct_salt WHERE our_jid = ?1)",
    )?;
    // These two have milliseconds there.
    imported.decrypted = copy(
        "whatsmeow_event_buffer",
        "",
        &format!(
            "INSERT OR IGNORE INTO waport_decrypted
			 SELECT ciphertext_hash, plaintext, server_timestamp, insert_timestamp / 1000 FROM whatsmeow_event_buffer
			 WHERE our_jid = ?1 AND insert_timestamp / 1000 > {}",
            now() - 14 * DAY
        ),
    )?;
    imported.sent = copy(
        "whatsmeow_retry_buffer",
        "",
        &format!(
            "INSERT OR IGNORE INTO waport_sent
			 SELECT chat_jid, message_id, plaintext, timestamp / 1000 FROM whatsmeow_retry_buffer
			 WHERE our_jid = ?1 AND format = 'wa' AND timestamp / 1000 > {}",
            now() - 7 * DAY
        ),
    )?;
    Ok(imported)
}

/// Only the collections whose MACs give their hash: with a wrong one each later patch would fail.
fn copy_collections(connection: &Connection, account: &str) -> Result<usize> {
    const MACS: &str = "whatsmeow_app_state_mutation_macs";
    if !has_table(connection, "whatsmeow_app_state_version")? || !has_table(connection, MACS)? {
        return Ok(0);
    }
    let mut versions = connection
        .prepare("SELECT name, version, hash FROM whatsmeow_app_state_version WHERE jid = ?1 AND version > 0")?;
    let versions = versions
        .query_map([account], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
        .collect::<rusqlite::Result<Vec<(String, i64, LtHash)>>>()?;
    // SQLite gives the other columns of the row that has the maximum.
    let mut macs = connection.prepare(
        "SELECT value_mac, max(version) FROM whatsmeow_app_state_mutation_macs
		 WHERE jid = ?1 AND name = ?2 GROUP BY index_mac",
    )?;
    let mut count = 0;
    for (name, version, hash) in versions {
        let mut sum = LtSum::new(&[0; 128]);
        let mut rows = macs.query([account, &name])?;
        while let Some(row) = rows.next()? {
            sum.add(&row.get(0)?);
        }
        if sum.hash() != hash {
            log::warn!("the saved state of {name} does not match its hash; it gets a full sync");
            continue;
        }
        connection.execute(
            "INSERT INTO waport_app_state_version VALUES (?1, ?2, ?3)",
            rusqlite::params![name, version, hash],
        )?;
        connection.execute(
            "INSERT INTO waport_app_state_mac SELECT name, index_mac, max(version), value_mac
			 FROM whatsmeow_app_state_mutation_macs WHERE jid = ?1 AND name = ?2 GROUP BY index_mac",
            [account, &name],
        )?;
        count += 1;
    }
    Ok(count)
}

impl Store {
    /// The account of the Go bridge, without the device, while its history waits for a login of
    /// ours. With no device and `None` the account is logged out.
    pub fn previous_account(&self) -> Result<Option<Jid>> {
        let connection = lock(&self.connection);
        self.check()?;
        let Some(previous) = previous_device(&connection)? else { return Ok(None) };
        let is_over = match standing(&connection, &previous)? {
            Standing::Unused | Standing::Refused => false,
            Standing::Replaced => Db { connection: &connection }.has_mark("logged_in_once")?,
            Standing::LoggedOut => true,
        };
        if is_over {
            return Ok(None);
        }
        let jid: Jid = previous.jid.parse().map_err(|_| StoreError::Corrupt("previous device JID"))?;
        Ok(Some(jid.to_non_ad()))
    }

    /// Takes over the linked device of the Go bridge, with its keys and its data, when nobody did
    /// it before. An error changes nothing, and the next start tries again.
    pub fn adopt_previous(&self) -> Result<Adopted> {
        let mut connection = lock(&self.connection);
        self.check()?;
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let db = Db { connection: &transaction };
        let Some(previous) = previous_device(&transaction)? else { return Ok(Adopted::Nothing) };
        if standing(&transaction, &previous)? != Standing::Unused {
            return Ok(Adopted::Nothing);
        }
        let Some(device) = read_device(&transaction)? else { return Ok(Adopted::Unusable) };
        db.put_device(&device)?;
        let main_identity = device.account.account_signature_key.as_deref().and_then(|key| key.try_into().ok());
        if let (Some(lid), Some(key)) = (&device.lid, main_identity) {
            db.put_identity(Address::from(&lid.to_non_ad()).as_str(), &key)?;
        }
        let imported = copy_device_data(&transaction, &previous.jid)?;
        db.clear_marks()?;
        db.run("INSERT OR REPLACE INTO waport_meta VALUES ('imported_at', ?1)", [now()])?;
        transaction.commit()?;
        *self.device.write().unwrap_or_else(PoisonError::into_inner) = Arc::new(device);
        Ok(Adopted::Device(imported))
    }

    /// The server refused the login. `true` when it was the first one of a device that came from
    /// the Go bridge: the store then forgets that device and is ready to pair, and the history of
    /// the account must stay.
    pub(crate) fn reject_import(&self) -> Result<bool> {
        let mut connection = lock(&self.connection);
        self.check()?;
        let transaction = connection.transaction()?;
        let db = Db { connection: &transaction };
        if !db.has_mark("imported_at")? || db.has_mark("logged_in_once")? {
            return Ok(false);
        }
        let Some(previous) = previous_device(&transaction)? else { return Ok(false) };
        super::erase(&transaction)?;
        db.refuse(&previous)?;
        transaction.commit()?;
        *self.device.write().unwrap_or_else(PoisonError::into_inner) = Arc::new(Device::generate());
        Ok(true)
    }

    /// When the device came from the Go bridge, in Unix seconds.
    pub fn imported_at(&self) -> Result<Option<i64>> {
        self.with(|db| db.value("SELECT value FROM waport_meta WHERE key = 'imported_at'", []))
    }

    /// Copies contacts, LID map, message secrets and privacy tokens of the Go bridge. Call it after
    /// pairing; it refuses when the new device is of another account. Rows of ours win, so a second
    /// call is harmless.
    pub fn import_previous(&self) -> Result<Imported> {
        let mut connection = lock(&self.connection);
        self.check()?;
        let Some(previous) = previous_device(&connection)? else { return Ok(Imported::default()) };
        let old_jid: Jid = previous.jid.parse().map_err(|_| StoreError::Corrupt("previous device JID"))?;
        if self.device().jid.as_ref().map(Jid::to_non_ad) != Some(old_jid.to_non_ad()) {
            return Err(StoreError::InvalidJid);
        }
        let transaction = connection.transaction()?;
        let imported = copy_common(&transaction, &previous.jid)?;
        transaction.commit()?;
        Ok(imported)
    }
}

impl Db<'_> {
    fn has_mark(&self, key: &str) -> Result<bool> {
        Ok(self.value::<i64>("SELECT 1 FROM waport_meta WHERE key = ?1", [key])?.is_some())
    }

    fn clear_marks(&self) -> Result<()> {
        let sql = "DELETE FROM waport_meta WHERE key IN ('retired', 'refused', 'imported_at', 'logged_in_once')";
        self.run(sql, [])?;
        Ok(())
    }

    fn retire(&self, previous: &Previous) -> Result<()> {
        self.clear_marks()?;
        self.run("INSERT INTO waport_meta VALUES ('retired', ?1)", [previous.fingerprint])?;
        Ok(())
    }

    fn refuse(&self, previous: &Previous) -> Result<()> {
        self.retire(previous)?;
        self.run("INSERT INTO waport_meta VALUES ('refused', 1)", [])?;
        Ok(())
    }

    /// After a logout the device of the Go bridge must not come back by itself.
    pub(super) fn retire_previous(&self) -> Result<()> {
        match previous_device(self.connection)? {
            Some(previous) => self.retire(&previous),
            None => Ok(()),
        }
    }

    /// Ends the migration state. From now on a missing device means a logout.
    pub(crate) fn mark_logged_in(&self) -> Result<()> {
        self.run("INSERT OR IGNORE INTO waport_meta VALUES ('logged_in_once', 1)", [])?;
        self.run("DELETE FROM waport_meta WHERE key = 'refused'", [])?;
        Ok(())
    }
}
