// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

use rusqlite::{ToSql, params, params_from_iter};

use super::{Db, Result};
use crate::binary::Jid;
use crate::crypto::{KeyPair, PreKey, ct_eq};

/// `address` is the Signal address, `user:device` or `user_domain:device`.
impl Db<'_> {
    pub fn put_identity(&self, address: &str, key: &[u8; 32]) -> Result<()> {
        self.run(
            "INSERT INTO waport_identity VALUES (?1, ?2) ON CONFLICT DO UPDATE SET key = excluded.key",
            params![address, key],
        )?;
        Ok(())
    }

    pub fn identity(&self, address: &str) -> Result<Option<[u8; 32]>> {
        self.value("SELECT key FROM waport_identity WHERE address = ?1", [address])
    }

    /// An unknown identity is trusted; the caller stores it on first use.
    pub fn is_trusted_identity(&self, address: &str, key: &[u8; 32]) -> Result<bool> {
        Ok(self.identity(address)?.is_none_or(|known| ct_eq(&known, key)))
    }

    pub fn delete_identity(&self, address: &str) -> Result<()> {
        self.run("DELETE FROM waport_identity WHERE address = ?1", [address])?;
        Ok(())
    }

    /// Every device of a Signal user (`Jid::signal_user`).
    pub fn delete_identities(&self, user: &str) -> Result<()> {
        self.run("DELETE FROM waport_identity WHERE address >= ?1 || ':' AND address < ?1 || ';'", [user])?;
        Ok(())
    }

    pub fn session(&self, address: &str) -> Result<Option<Vec<u8>>> {
        self.value("SELECT data FROM waport_session WHERE address = ?1", [address])
    }

    pub fn has_session(&self, address: &str) -> Result<bool> {
        Ok(self.value::<i64>("SELECT 1 FROM waport_session WHERE address = ?1", [address])?.is_some())
    }

    pub fn put_session(&self, address: &str, data: &[u8]) -> Result<()> {
        self.run(
            "INSERT INTO waport_session VALUES (?1, ?2) ON CONFLICT DO UPDATE SET data = excluded.data",
            params![address, data],
        )?;
        Ok(())
    }

    pub fn delete_session(&self, address: &str) -> Result<()> {
        self.run("DELETE FROM waport_session WHERE address = ?1", [address])?;
        Ok(())
    }

    /// Every device of a Signal user (`Jid::signal_user`).
    pub fn delete_sessions(&self, user: &str) -> Result<()> {
        self.run("DELETE FROM waport_session WHERE address >= ?1 || ':' AND address < ?1 || ';'", [user])?;
        Ok(())
    }

    /// Moves sessions, identities and sender keys from the phone number address to the hidden one.
    /// Run it in a transaction. Returns how many sessions moved.
    pub fn migrate_to_lid(&self, pn: &Jid, lid: &Jid) -> Result<usize> {
        let (from, to) = (pn.signal_user(), lid.signal_user());
        if from == to {
            return Ok(0);
        }
        let both: [&dyn ToSql; 2] = [&from, &to];
        let moved = self.run(
            "UPDATE OR REPLACE waport_session SET address = ?2 || substr(address, length(?1) + 1)
			 WHERE address >= ?1 || ':' AND address < ?1 || ';'",
            both,
        )?;
        let identities = self.run(
            "UPDATE OR REPLACE waport_identity SET address = ?2 || substr(address, length(?1) + 1)
			 WHERE address >= ?1 || ':' AND address < ?1 || ';'",
            both,
        )?;
        if moved + identities == 0 {
            return Ok(0);
        }
        self.run(
            "UPDATE OR REPLACE waport_sender_key SET sender = ?2 || substr(sender, length(?1) + 1)
			 WHERE sender >= ?1 || ':' AND sender < ?1 || ';'",
            both,
        )?;
        Ok(moved)
    }

    pub fn prekey(&self, id: u32) -> Result<Option<PreKey>> {
        let key = self.value("SELECT key FROM waport_prekey WHERE id = ?1", [id])?;
        Ok(key.map(|key| PreKey { id, pair: KeyPair::from_private(key), signature: None }))
    }

    #[cfg(test)]
    pub(crate) fn put_prekey(&self, id: u32, private: &[u8; 32]) -> Result<()> {
        self.run("INSERT INTO waport_prekey VALUES (?1, ?2, 1)", params![id, private])?;
        Ok(())
    }

    pub fn remove_prekey(&self, id: u32) -> Result<()> {
        self.run("DELETE FROM waport_prekey WHERE id = ?1", [id])?;
        Ok(())
    }

    /// Prekeys to upload: the ones not uploaded yet, plus new ones up to `count`. Run it in a
    /// transaction, so the inserts share one sync to disk.
    pub fn prekeys_to_upload(&self, count: u32) -> Result<Vec<PreKey>> {
        let mut keys =
            self.rows("SELECT id, key FROM waport_prekey WHERE uploaded = 0 ORDER BY id LIMIT ?1", [count], |row| {
                Ok(PreKey { id: row.get(0)?, pair: KeyPair::from_private(row.get(1)?), signature: None })
            })?;
        let missing = count.saturating_sub(keys.len() as u32);
        if missing > 0 {
            let next = self.next_prekey_id()?;
            for id in next..next + missing {
                keys.push(self.insert_prekey(id, false)?);
            }
        }
        Ok(keys)
    }

    /// One prekey for a retry receipt. It counts as uploaded.
    pub fn generate_prekey(&self) -> Result<PreKey> {
        self.insert_prekey(self.next_prekey_id()?, true)
    }

    fn next_prekey_id(&self) -> Result<u32> {
        Ok(self.value::<Option<u32>>("SELECT max(id) FROM waport_prekey", [])?.flatten().unwrap_or(0) + 1)
    }

    fn insert_prekey(&self, id: u32, uploaded: bool) -> Result<PreKey> {
        let key = PreKey::generate(id);
        self.run("INSERT INTO waport_prekey VALUES (?1, ?2, ?3)", params![id, key.pair.private(), uploaded])?;
        Ok(key)
    }

    pub fn mark_prekeys_uploaded(&self, up_to: u32) -> Result<()> {
        self.run("UPDATE waport_prekey SET uploaded = 1 WHERE id <= ?1 AND uploaded = 0", [up_to])?;
        Ok(())
    }

    pub fn uploaded_prekey_count(&self) -> Result<u32> {
        Ok(self.value("SELECT count(*) FROM waport_prekey WHERE uploaded = 1", [])?.unwrap_or(0))
    }

    pub fn sender_key(&self, chat: &str, sender: &str) -> Result<Option<Vec<u8>>> {
        self.value("SELECT data FROM waport_sender_key WHERE chat = ?1 AND sender = ?2", [chat, sender])
    }

    pub fn put_sender_key(&self, chat: &str, sender: &str, data: &[u8]) -> Result<()> {
        self.run(
            "INSERT INTO waport_sender_key VALUES (?1, ?2, ?3) ON CONFLICT DO UPDATE SET data = excluded.data",
            params![chat, sender, data],
        )?;
        Ok(())
    }

    pub fn delete_sender_keys(&self, addresses: &[String]) -> Result<()> {
        for address in addresses {
            self.run("DELETE FROM waport_sender_key WHERE sender = ?1", params_from_iter([address]))?;
        }
        Ok(())
    }
}
