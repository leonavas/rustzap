// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

use rusqlite::params;

use super::{Db, Result};

/// The 128-byte LTHash of a collection.
pub type LtHash = [u8; 128];

/// No `Debug`: `data` is a secret.
#[derive(Clone)]
pub struct AppStateKey {
    pub id: Vec<u8>,
    pub data: Vec<u8>,
    pub fingerprint: Vec<u8>,
    pub timestamp: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppStateMac {
    pub index_mac: [u8; 32],
    pub value_mac: [u8; 32],
}

impl Db<'_> {
    /// Keeps the stored key when it is newer.
    pub fn put_app_state_key(&self, key: &AppStateKey) -> Result<()> {
        self.run(
            "INSERT INTO waport_app_state_key VALUES (?1, ?2, ?3, ?4)
			 ON CONFLICT DO UPDATE SET data = excluded.data, fingerprint = excluded.fingerprint,
			        timestamp = excluded.timestamp
			 WHERE excluded.timestamp > waport_app_state_key.timestamp",
            params![key.id, key.data, key.fingerprint, key.timestamp],
        )?;
        Ok(())
    }

    pub fn app_state_key(&self, id: &[u8]) -> Result<Option<AppStateKey>> {
        self.row("SELECT data, fingerprint, timestamp FROM waport_app_state_key WHERE id = ?1", [id], |row| {
            Ok(AppStateKey { id: id.to_vec(), data: row.get(0)?, fingerprint: row.get(1)?, timestamp: row.get(2)? })
        })
    }

    pub fn latest_app_state_key_id(&self) -> Result<Option<Vec<u8>>> {
        self.value("SELECT id FROM waport_app_state_key ORDER BY timestamp DESC LIMIT 1", [])
    }

    pub fn app_state_keys(&self) -> Result<Vec<AppStateKey>> {
        self.rows(
            "SELECT id, data, fingerprint, timestamp FROM waport_app_state_key ORDER BY timestamp DESC",
            [],
            |row| {
                Ok(AppStateKey { id: row.get(0)?, data: row.get(1)?, fingerprint: row.get(2)?, timestamp: row.get(3)? })
            },
        )
    }

    /// `None` is a collection that never synced: version 0 and a zero hash.
    pub fn app_state_version(&self, name: &str) -> Result<Option<(u64, LtHash)>> {
        self.row("SELECT version, hash FROM waport_app_state_version WHERE name = ?1", [name], |row| {
            Ok((row.get::<_, i64>(0)? as u64, row.get(1)?))
        })
    }

    pub fn put_app_state_version(&self, name: &str, version: u64, hash: &LtHash) -> Result<()> {
        self.run(
            "INSERT INTO waport_app_state_version VALUES (?1, ?2, ?3)
			 ON CONFLICT DO UPDATE SET version = excluded.version, hash = excluded.hash",
            params![name, version as i64, hash],
        )?;
        Ok(())
    }

    /// Forgets the version and its MACs, before a full sync. Run it in a transaction.
    pub fn delete_app_state(&self, name: &str) -> Result<()> {
        self.run("DELETE FROM waport_app_state_mac WHERE name = ?1", [name])?;
        self.run("DELETE FROM waport_app_state_version WHERE name = ?1", [name])?;
        Ok(())
    }

    /// Run it in a transaction together with the version.
    pub fn put_app_state_macs(&self, name: &str, version: u64, macs: &[AppStateMac]) -> Result<()> {
        for mac in macs {
            self.run(
                "INSERT OR REPLACE INTO waport_app_state_mac VALUES (?1, ?2, ?3, ?4)",
                params![name, mac.index_mac, version as i64, mac.value_mac],
            )?;
        }
        Ok(())
    }

    pub fn delete_app_state_macs(&self, name: &str, index_macs: &[[u8; 32]]) -> Result<()> {
        for mac in index_macs {
            self.run("DELETE FROM waport_app_state_mac WHERE name = ?1 AND index_mac = ?2", params![name, mac])?;
        }
        Ok(())
    }

    pub fn app_state_mac(&self, name: &str, index_mac: &[u8; 32]) -> Result<Option<[u8; 32]>> {
        self.value(
            "SELECT value_mac FROM waport_app_state_mac WHERE name = ?1 AND index_mac = ?2 ORDER BY version DESC LIMIT 1",
            params![name, index_mac],
        )
    }
}
