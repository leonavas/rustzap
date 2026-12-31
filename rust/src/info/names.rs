// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

use std::collections::HashMap;
use std::sync::Arc;

use super::Event;
use crate::binary::{Jid, Server};
use crate::store::{Db, StoreError};
use crate::types::MessageInfo;
use crate::{Client, Result};

type Put = fn(&Db<'_>, &Jid, &str) -> Result<Option<String>, StoreError>;

/// A hidden id and its phone number, in the order of `put_lid_mapping`.
pub(super) fn pair(one: Option<&Jid>, other: Option<&Jid>) -> Option<(Jid, Jid)> {
    let (one, other) = (one?, other?);
    let (lid, pn) = if one.server == Server::Lid { (one, other) } else { (other, one) };
    let valid = lid.server == Server::Lid && pn.server == Server::User && !lid.user.is_empty() && !pn.user.is_empty();
    valid.then(|| (lid.to_non_ad(), pn.to_non_ad()))
}

impl Client {
    /// Failures only go to the log: the query that brought the pairs is still good.
    pub(super) fn keep_pairs(&self, pairs: &HashMap<Jid, Jid>) {
        if pairs.is_empty() {
            return;
        }
        let stored: Result<(), StoreError> =
            self.store.transaction(|db| pairs.iter().try_for_each(|(lid, pn)| db.put_lid_mapping(lid, pn)));
        if let Err(error) = stored {
            log::warn!("failed to store {} LID pairs: {error}", pairs.len());
        }
    }

    pub(super) fn keep_redacted_phones(&self, phones: &HashMap<Jid, String>) {
        if phones.is_empty() {
            return;
        }
        let stored: Result<(), StoreError> = self.store.transaction(|db| {
            phones.iter().try_for_each(|(lid, phone)| {
                let known = db.contact(lid)?.is_some_and(|contact| contact.redacted_phone == *phone);
                if known { Ok(()) } else { db.put_redacted_phone(lid, phone) }
            })
        });
        if let Err(error) = stored {
            log::warn!("failed to store {} redacted phones: {error}", phones.len());
        }
    }

    /// The other address and the old name, when the name is new.
    fn put_name(&self, user: &Jid, alt: Option<&Jid>, name: &str, put: Put) -> Result<Option<(Option<Jid>, String)>> {
        self.store.transaction(|db| {
            let Some(old) = put(&db, user, name)? else { return Ok(None) };
            let alt = match alt {
                Some(alt) => Some(alt.to_non_ad()),
                None => db.alternate_jid(user)?,
            };
            if let Some(alt) = &alt {
                put(&db, alt, name)?;
            }
            Ok(Some((alt, old)))
        })
    }

    /// Stores a push name seen in a message and emits `Event::PushName` when it is new.
    pub fn update_push_name(
        self: &Arc<Self>,
        user: &Jid,
        alt: Option<&Jid>,
        _info: Option<&MessageInfo>,
        name: &str,
    ) -> Result<()> {
        let jid = user.to_non_ad();
        if let Some((alt, old)) = self.put_name(&jid, alt, name, |db, jid, name| db.put_push_name(jid, name))? {
            self.dispatch(&Event::PushName { jid, alt, old, new: name.to_owned() }.into());
        }
        Ok(())
    }

    pub fn update_business_name(self: &Arc<Self>, user: &Jid, alt: Option<&Jid>, name: &str) -> Result<()> {
        let jid = user.to_non_ad();
        if let Some((_, old)) = self.put_name(&jid, alt, name, |db, jid, name| db.put_business_name(jid, name))? {
            self.dispatch(&Event::BusinessName { jid, old, new: name.to_owned() }.into());
        }
        Ok(())
    }
}
