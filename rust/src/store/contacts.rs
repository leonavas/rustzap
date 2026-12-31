// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

use rusqlite::{Row, params};

use super::{Db, Result, StoreError};
use crate::binary::{Jid, Server};
use crate::types::{ChatSettings, ContactInfo};

/// Value of `ChatSettings::muted_until` for "always".
pub const MUTED_FOREVER: i64 = -1;

#[derive(Clone)]
pub struct ContactName {
    pub jid: Jid,
    pub first_name: String,
    pub full_name: String,
}

fn contact(row: &Row<'_>, from: usize) -> rusqlite::Result<ContactInfo> {
    let text = |index: usize| Ok::<_, rusqlite::Error>(row.get::<_, Option<String>>(from + index)?.unwrap_or_default());
    Ok(ContactInfo {
        first_name: text(0)?,
        full_name: text(1)?,
        push_name: text(2)?,
        business_name: text(3)?,
        redacted_phone: text(4)?,
    })
}

impl Db<'_> {
    pub fn contact(&self, jid: &Jid) -> Result<Option<ContactInfo>> {
        self.row(
            "SELECT first_name, full_name, push_name, business_name, redacted_phone FROM waport_contact WHERE jid = ?1",
            [jid.to_string()],
            |row| contact(row, 0),
        )
    }

    pub fn contacts(&self) -> Result<Vec<(Jid, ContactInfo)>> {
        let rows = self.rows(
            "SELECT jid, first_name, full_name, push_name, business_name, redacted_phone FROM waport_contact",
            [],
            |row| Ok((row.get::<_, String>(0)?, contact(row, 1)?)),
        )?;
        rows.into_iter()
            .map(|(jid, info)| Ok((jid.parse().map_err(|_| StoreError::Corrupt("contact JID"))?, info)))
            .collect()
    }

    /// The previous name when it changed, `None` when it was already this one.
    pub fn put_push_name(&self, jid: &Jid, name: &str) -> Result<Option<String>> {
        let known = self.contact(jid)?.unwrap_or_default().push_name;
        if known == name {
            return Ok(None);
        }
        self.run(
            "INSERT INTO waport_contact (jid, push_name) VALUES (?1, ?2)
			 ON CONFLICT DO UPDATE SET push_name = excluded.push_name",
            params![jid.to_string(), name],
        )?;
        Ok(Some(known))
    }

    /// The previous name when it changed, `None` when it was already this one.
    pub fn put_business_name(&self, jid: &Jid, name: &str) -> Result<Option<String>> {
        let known = self.contact(jid)?.unwrap_or_default().business_name;
        if known == name {
            return Ok(None);
        }
        self.run(
            "INSERT INTO waport_contact (jid, business_name) VALUES (?1, ?2)
			 ON CONFLICT DO UPDATE SET business_name = excluded.business_name",
            params![jid.to_string(), name],
        )?;
        Ok(Some(known))
    }

    /// Run many in a transaction.
    pub fn put_contact_name(&self, contact: &ContactName) -> Result<()> {
        self.run(
            "INSERT INTO waport_contact (jid, first_name, full_name) VALUES (?1, ?2, ?3)
			 ON CONFLICT DO UPDATE SET first_name = excluded.first_name, full_name = excluded.full_name",
            params![contact.jid.to_string(), contact.first_name, contact.full_name],
        )?;
        Ok(())
    }

    /// Run many in a transaction.
    pub fn put_redacted_phone(&self, jid: &Jid, phone: &str) -> Result<()> {
        self.run(
            "INSERT INTO waport_contact (jid, redacted_phone) VALUES (?1, ?2)
			 ON CONFLICT DO UPDATE SET redacted_phone = excluded.redacted_phone",
            params![jid.to_string(), phone],
        )?;
        Ok(())
    }

    pub fn chat_settings(&self, chat: &Jid) -> Result<Option<ChatSettings>> {
        self.row(
            "SELECT muted_until, pinned, archived FROM waport_chat_setting WHERE jid = ?1",
            [chat.to_string()],
            |row| Ok(ChatSettings { muted_until: row.get(0)?, pinned: row.get(1)?, archived: row.get(2)? }),
        )
    }

    /// Unix seconds, 0 for not muted, or `MUTED_FOREVER`.
    pub fn put_muted_until(&self, chat: &Jid, until: i64) -> Result<()> {
        self.run(
            "INSERT INTO waport_chat_setting (jid, muted_until) VALUES (?1, ?2)
			 ON CONFLICT DO UPDATE SET muted_until = excluded.muted_until",
            params![chat.to_string(), until],
        )?;
        Ok(())
    }

    pub fn put_pinned(&self, chat: &Jid, pinned: bool) -> Result<()> {
        self.run(
            "INSERT INTO waport_chat_setting (jid, pinned) VALUES (?1, ?2)
			 ON CONFLICT DO UPDATE SET pinned = excluded.pinned",
            params![chat.to_string(), pinned],
        )?;
        Ok(())
    }

    pub fn put_archived(&self, chat: &Jid, archived: bool) -> Result<()> {
        self.run(
            "INSERT INTO waport_chat_setting (jid, archived) VALUES (?1, ?2)
			 ON CONFLICT DO UPDATE SET archived = excluded.archived",
            params![chat.to_string(), archived],
        )?;
        Ok(())
    }

    /// The id of the bot root secret in use in a chat.
    pub fn root_secret_id(&self, chat: &Jid) -> Result<Option<String>> {
        let id: Option<String> =
            self.value("SELECT root_secret_id FROM waport_chat_setting WHERE jid = ?1", [chat.to_string()])?;
        Ok(id.filter(|id| !id.is_empty()))
    }

    pub fn put_root_secret_id(&self, chat: &Jid, id: &str) -> Result<()> {
        self.run(
            "INSERT INTO waport_chat_setting (jid, root_secret_id) VALUES (?1, ?2)
			 ON CONFLICT DO UPDATE SET root_secret_id = excluded.root_secret_id",
            params![chat.to_string(), id],
        )?;
        Ok(())
    }

    /// Run many in a transaction. The phone number and the hidden id each keep one partner.
    pub fn put_lid_mapping(&self, lid: &Jid, pn: &Jid) -> Result<()> {
        if lid.server != Server::Lid || pn.server != Server::User {
            return Err(StoreError::InvalidJid);
        }
        let known: Option<String> = self.value("SELECT pn FROM waport_lid_map WHERE lid = ?1", [&lid.user])?;
        if known.as_deref() != Some(&pn.user) {
            self.run("INSERT OR REPLACE INTO waport_lid_map VALUES (?1, ?2)", [&lid.user, &pn.user])?;
        }
        Ok(())
    }

    /// Keeps the device number.
    pub fn lid_for_pn(&self, pn: &Jid) -> Result<Option<Jid>> {
        if pn.server != Server::User {
            return Err(StoreError::InvalidJid);
        }
        let user: Option<String> = self.value("SELECT lid FROM waport_lid_map WHERE pn = ?1", [&pn.user])?;
        Ok(user.map(|user| Jid::new(user, Server::Lid).with_device(pn.device)))
    }

    /// Keeps the device number.
    pub fn pn_for_lid(&self, lid: &Jid) -> Result<Option<Jid>> {
        if lid.server != Server::Lid {
            return Err(StoreError::InvalidJid);
        }
        let user: Option<String> = self.value("SELECT pn FROM waport_lid_map WHERE lid = ?1", [&lid.user])?;
        Ok(user.map(|user| Jid::new(user, Server::User).with_device(lid.device)))
    }

    /// The other address of a user; `None` when unknown or when the JID is not a user.
    pub fn alternate_jid(&self, jid: &Jid) -> Result<Option<Jid>> {
        match jid.server {
            Server::User => self.lid_for_pn(jid),
            Server::Lid => self.pn_for_lid(jid),
            _ => Ok(None),
        }
    }
}

debug_only! {
    ContactName { jid }
}
