// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

use rusqlite::params;

use super::{Db, Result, StoreError, now};
use crate::binary::Jid;

const DAY: i64 = 24 * 60 * 60;

/// No `Debug`: `secret` decrypts votes, edits and reactions.
#[derive(Clone)]
pub struct MessageSecret {
    pub chat: Jid,
    pub sender: Jid,
    pub id: String,
    pub secret: Vec<u8>,
}

#[derive(Clone)]
pub struct PrivacyToken {
    pub user: Jid,
    pub token: Vec<u8>,
    pub timestamp: i64,
    pub sender_timestamp: Option<i64>,
}

/// A message already decrypted once. `plaintext` is gone after the event handlers accepted it.
#[derive(Clone)]
pub struct Decrypted {
    pub plaintext: Option<Vec<u8>>,
    pub server_timestamp: i64,
    pub insert_timestamp: i64,
}

impl Db<'_> {
    fn both_addresses(&self, jid: &Jid) -> Result<(String, String)> {
        let jid = jid.to_non_ad();
        let own = jid.to_string();
        let other = self.alternate_jid(&jid)?.map_or_else(|| own.clone(), |jid| jid.to_string());
        Ok((own, other))
    }

    /// Keeps the first secret of a message. Run many in a transaction.
    pub fn put_message_secret(&self, secret: &MessageSecret) -> Result<()> {
        self.run(
            "INSERT OR IGNORE INTO waport_message_secret VALUES (?1, ?2, ?3, ?4)",
            params![
                secret.id,
                secret.chat.to_non_ad().to_string(),
                secret.sender.to_non_ad().to_string(),
                secret.secret
            ],
        )?;
        Ok(())
    }

    /// Finds the secret under the phone number or the hidden id, and says which sender it has.
    pub fn message_secret(&self, chat: &Jid, sender: &Jid, id: &str) -> Result<Option<(Vec<u8>, Jid)>> {
        let (chat, other_chat) = self.both_addresses(chat)?;
        let (sender, other_sender) = self.both_addresses(sender)?;
        let row = self.row(
            "SELECT key, sender FROM waport_message_secret
			 WHERE message_id = ?1 AND chat IN (?2, ?3) AND sender IN (?4, ?5)",
            [id, &chat, &other_chat, &sender, &other_sender],
            |row| Ok((row.get(0)?, row.get::<_, String>(1)?)),
        )?;
        row.map(|(key, sender)| Ok((key, sender.parse().map_err(|_| StoreError::Corrupt("secret sender"))?)))
            .transpose()
    }

    /// Keeps the stored token when it is newer.
    pub fn put_privacy_token(&self, token: &PrivacyToken) -> Result<()> {
        self.run(
            "INSERT INTO waport_privacy_token VALUES (?1, ?2, ?3, ?4)
			 ON CONFLICT DO UPDATE SET token = excluded.token, timestamp = excluded.timestamp,
			        sender_timestamp = coalesce(excluded.sender_timestamp, waport_privacy_token.sender_timestamp)
			 WHERE excluded.timestamp >= waport_privacy_token.timestamp",
            params![token.user.to_non_ad().to_string(), token.token, token.timestamp, token.sender_timestamp],
        )?;
        Ok(())
    }

    /// The newest token under either address of the user.
    pub fn privacy_token(&self, user: &Jid) -> Result<Option<PrivacyToken>> {
        let (own, other) = self.both_addresses(user)?;
        self.row(
            "SELECT token, timestamp, sender_timestamp FROM waport_privacy_token WHERE jid IN (?1, ?2)
			 ORDER BY timestamp DESC LIMIT 1",
            [own, other],
            |row| {
                Ok(PrivacyToken {
                    user: user.to_non_ad(),
                    token: row.get(0)?,
                    timestamp: row.get(1)?,
                    sender_timestamp: row.get(2)?,
                })
            },
        )
    }

    pub fn delete_privacy_tokens_before(&self, cutoff: i64) -> Result<usize> {
        self.run("DELETE FROM waport_privacy_token WHERE timestamp < ?1", [cutoff])
    }

    pub fn decrypted(&self, ciphertext_hash: &[u8; 32]) -> Result<Option<Decrypted>> {
        self.row(
            "SELECT plaintext, server_ts, insert_ts FROM waport_decrypted WHERE hash = ?1",
            [ciphertext_hash],
            |row| {
                Ok(Decrypted { plaintext: row.get(0)?, server_timestamp: row.get(1)?, insert_timestamp: row.get(2)? })
            },
        )
    }

    /// Run it in the transaction that saves the ratchet, so a crash loses neither.
    pub fn put_decrypted(&self, ciphertext_hash: &[u8; 32], plaintext: &[u8], server_timestamp: i64) -> Result<()> {
        self.run(
            "INSERT INTO waport_decrypted VALUES (?1, ?2, ?3, ?4)",
            params![ciphertext_hash, plaintext, server_timestamp, now()],
        )?;
        Ok(())
    }

    pub fn clear_decrypted_plaintext(&self, ciphertext_hash: &[u8; 32]) -> Result<()> {
        self.run("UPDATE waport_decrypted SET plaintext = NULL WHERE hash = ?1", [ciphertext_hash])?;
        Ok(())
    }

    /// The server queues messages for 14 days, so an older hash cannot come back.
    pub fn delete_old_decrypted(&self) -> Result<usize> {
        self.run("DELETE FROM waport_decrypted WHERE insert_ts < ?1", [now() - 14 * DAY])
    }

    /// Keeps a sent message (an encoded `e2e::Message`) for retry receipts.
    pub fn put_sent(&self, chat: &Jid, id: &str, plaintext: &[u8]) -> Result<()> {
        self.run(
            "INSERT OR REPLACE INTO waport_sent VALUES (?1, ?2, ?3, ?4)",
            params![chat.to_string(), id, plaintext, now()],
        )?;
        Ok(())
    }

    pub fn sent(&self, chat: &Jid, id: &str) -> Result<Option<Vec<u8>>> {
        let (own, other) = self.both_addresses(chat)?;
        self.value("SELECT plaintext FROM waport_sent WHERE chat IN (?1, ?2) AND message_id = ?3", [&own, &other, id])
    }

    pub fn delete_old_sent(&self) -> Result<usize> {
        self.run("DELETE FROM waport_sent WHERE timestamp < ?1", [now() - 7 * DAY])
    }
}
