// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

use rusqlite::params;

use super::{Db, Result, StoreError};
use crate::binary::Jid;
use crate::crypto::{KeyPair, PreKey, random};
use crate::proto::adv::ADVSignedDeviceIdentity;
use crate::proto::{decode, encode};

/// The keys and account data of this linked device. No `Debug`: it holds private keys.
#[derive(Clone)]
pub struct Device {
    pub noise_key: KeyPair,
    pub identity_key: KeyPair,
    pub signed_prekey: PreKey,
    pub registration_id: u32,
    pub adv_secret: [u8; 32],
    /// `None` until paired.
    pub jid: Option<Jid>,
    pub lid: Option<Jid>,
    pub account: ADVSignedDeviceIdentity,
    pub platform: String,
    pub business_name: String,
    pub push_name: String,
    pub lid_migration_timestamp: i64,
    pub meta_nonce: String,
}

impl Device {
    pub(crate) fn generate() -> Self {
        let identity_key = KeyPair::generate();
        Self {
            noise_key: KeyPair::generate(),
            signed_prekey: PreKey::generate_signed(1, &identity_key),
            identity_key,
            registration_id: u32::from_be_bytes(random()),
            adv_secret: random(),
            jid: None,
            lid: None,
            account: ADVSignedDeviceIdentity::default(),
            platform: String::new(),
            business_name: String::new(),
            push_name: String::new(),
            lid_migration_timestamp: 0,
            meta_nonce: String::new(),
        }
    }
}

type Keys = ([u8; 32], [u8; 32], [u8; 32], u32, [u8; 64], [u8; 32]);

impl Db<'_> {
    pub(super) fn device(&self) -> Result<Option<Device>> {
        let row = self.row(
            "SELECT noise_key, identity_key, signed_prekey, signed_prekey_id, signed_prekey_sig, adv_secret,
			        jid, lid, account, registration_id, platform, business_name, push_name, lid_migration_ts, meta_nonce
			 FROM waport_device",
            [],
            |row| {
                let keys: Keys = (row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?);
                let jids: (String, Option<String>) = (row.get(6)?, row.get(7)?);
                let account: Vec<u8> = row.get(8)?;
                let texts: (String, String, String, String) = (row.get(10)?, row.get(11)?, row.get(12)?, row.get(14)?);
                Ok((keys, jids, account, row.get(9)?, row.get(13)?, texts))
            },
        )?;
        let Some((keys, (jid, lid), account, registration_id, lid_migration_timestamp, texts)) = row else {
            return Ok(None);
        };
        let (noise, identity, prekey, prekey_id, signature, adv_secret) = keys;
        let (platform, business_name, push_name, meta_nonce) = texts;
        let parse = |text: String| text.parse::<Jid>().map_err(|_| StoreError::Corrupt("device JID"));
        Ok(Some(Device {
            noise_key: KeyPair::from_private(noise),
            identity_key: KeyPair::from_private(identity),
            signed_prekey: PreKey { id: prekey_id, pair: KeyPair::from_private(prekey), signature: Some(signature) },
            registration_id,
            adv_secret,
            jid: Some(parse(jid)?),
            lid: lid.map(parse).transpose()?,
            account: decode(&account).map_err(|_| StoreError::Corrupt("device account"))?,
            platform,
            business_name,
            push_name,
            lid_migration_timestamp,
            meta_nonce,
        }))
    }

    pub(super) fn put_device(&self, device: &Device) -> Result<()> {
        let jid = device.jid.as_ref().ok_or(StoreError::InvalidJid)?.to_string();
        self.run(
            "INSERT INTO waport_device (id, jid, lid, registration_id, noise_key, identity_key, signed_prekey,
			        signed_prekey_id, signed_prekey_sig, adv_secret, account, platform, business_name, push_name,
			        lid_migration_ts, meta_nonce)
			 VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)
			 ON CONFLICT (id) DO UPDATE SET jid = excluded.jid, lid = excluded.lid,
			        adv_secret = excluded.adv_secret, account = excluded.account, platform = excluded.platform,
			        business_name = excluded.business_name, push_name = excluded.push_name,
			        lid_migration_ts = excluded.lid_migration_ts, meta_nonce = excluded.meta_nonce",
            params![
                jid,
                device.lid.as_ref().map(Jid::to_string),
                device.registration_id,
                device.noise_key.private(),
                device.identity_key.private(),
                device.signed_prekey.pair.private(),
                device.signed_prekey.id,
                device.signed_prekey.signature,
                device.adv_secret,
                encode(&device.account),
                device.platform,
                device.business_name,
                device.push_name,
                device.lid_migration_timestamp,
                device.meta_nonce,
            ],
        )?;
        Ok(())
    }

    pub fn nct_salt(&self) -> Result<Option<Vec<u8>>> {
        Ok(self.value("SELECT nct_salt FROM waport_device", [])?.flatten())
    }

    pub fn put_nct_salt(&self, salt: Option<&[u8]>) -> Result<()> {
        self.run("UPDATE waport_device SET nct_salt = ?1", [salt])?;
        Ok(())
    }
}
