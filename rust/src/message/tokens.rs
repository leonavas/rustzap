// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

//! Trusted-contact tokens (`tctoken`) and their stand-in for new chats (`cstoken`).
//! From whatsmeow `tctoken.go` and `cstoken.go` (MPL-2.0).

use std::sync::Arc;

use crate::binary::{Jid, Node, Server};
use crate::client::Query;
use crate::crypto::hmac_sha256;
use crate::net::lock;
use crate::store::{Db, PrivacyToken, StoreError, now};
use crate::{Client, Result};

/// A token lives for the current week and the three before it.
const BUCKET: i64 = 7 * 24 * 60 * 60;
const BUCKETS: i64 = 4;

pub fn cutoff() -> i64 {
    (now() / BUCKET - (BUCKETS - 1)) * BUCKET
}

fn takes_token(jid: &Jid) -> bool {
    jid.is_user() && jid.user != Jid::psa().user && !jid.is_bot()
}

/// Tokens are stored under the hidden id when it is known.
fn storage_jid(db: Db<'_>, user: &Jid) -> Result<Jid, StoreError> {
    let user = user.to_non_ad();
    Ok(if user.server == Server::User { db.lid_for_pn(&user)?.unwrap_or(user) } else { user })
}

impl Client {
    /// The token that this user gave us, if it still counts. Queries about the user carry it as
    /// `<tctoken>`.
    pub fn privacy_token(&self, user: &Jid) -> Result<Option<Vec<u8>>> {
        let found = self.store.with(|db| db.privacy_token(user))?;
        Ok(found.filter(|token| !token.token.is_empty() && token.timestamp >= cutoff()).map(|token| token.token))
    }

    /// `<tctoken>`, or else `<cstoken>`, for a message to `user`.
    pub(super) fn token_node(&self, user: &Jid) -> Result<Option<Node>> {
        if let Some(token) = self.privacy_token(user)? {
            return Ok(Some(Node::new("tctoken").content(token)));
        }
        if !takes_token(user) {
            return Ok(None);
        }
        let (salt, lid) = self.store.with(|db| Ok::<_, StoreError>((db.nct_salt()?, storage_jid(db, user)?)))?;
        let salt = salt.filter(|salt| !salt.is_empty() && lid.server == Server::Lid);
        Ok(salt.map(|salt| {
            let token = hmac_sha256(&salt, &[lid.to_string().as_bytes()]);
            Node::new("cstoken").content(&token[..])
        }))
    }

    /// Gives `user` a new token of ours when a week began since the last one.
    pub(super) fn renew_issued_token(self: &Arc<Self>, user: &Jid) -> Result<()> {
        if !takes_token(user) {
            return Ok(());
        }
        let (user, last) = self.last_issued(user)?;
        if last.is_none_or(|last| now() / BUCKET > last / BUCKET) {
            self.issue_token(user, now());
        }
        Ok(())
    }

    /// After an identity change the user lost the token: sends it again with its old time.
    pub(super) fn reissue_token(self: &Arc<Self>, user: &Jid) -> Result<()> {
        if let (user, Some(last)) = self.last_issued(user)?
            && last >= cutoff()
        {
            self.issue_token(user, last);
        }
        Ok(())
    }

    fn last_issued(&self, user: &Jid) -> Result<(Jid, Option<i64>)> {
        let (user, stored) =
            self.store.with(|db| Ok::<_, StoreError>((storage_jid(db, user)?, db.privacy_token(user)?)))?;
        let last = lock(&self.message.issued_tokens).get(&user).copied();
        Ok((user, last.or(stored.and_then(|token| token.sender_timestamp))))
    }

    fn issue_token(self: &Arc<Self>, user: Jid, timestamp: i64) {
        // Noted before the answer, so messages sent meanwhile do not ask again.
        let previous = {
            let mut issued = lock(&self.message.issued_tokens);
            issued.retain(|_, time| *time >= cutoff());
            issued.insert(user.clone(), timestamp)
        };
        self.spawn("wa-token", move |client| {
            let token = Node::new("token").attr("jid", &user).attr("t", timestamp).attr("type", "trusted_contact");
            let query = Query::set("privacy", Jid::server_jid()).content(Node::new("tokens").content(token));
            let saved = client.send_iq(query).and_then(|_| {
                Ok(client.store.transaction(|db| match db.privacy_token(&user)? {
                    Some(token) => db.put_privacy_token(&PrivacyToken { sender_timestamp: Some(timestamp), ..token }),
                    None => Ok(()),
                })?)
            });
            if let Err(error) = saved {
                log::warn!("failed to issue a privacy token: {error}");
                let mut issued = lock(&client.message.issued_tokens);
                match previous {
                    Some(time) => issued.insert(user, time),
                    None => issued.remove(&user),
                };
            }
        });
    }
}

/// Of type `privacy_token`: users gave us tokens.
pub fn handle_notification(client: &Arc<Client>, node: &Node) -> bool {
    let mut attrs = node.attrs.reader();
    let (from, lid) = (attrs.jid("from"), attrs.opt_jid("sender_lid"));
    let Some(from) = from else { return true };
    let saved = client.store.transaction(|db| {
        let user = match &lid {
            Some(lid) => lid.to_non_ad(),
            None => storage_jid(db, &from)?,
        };
        for token in node.child("tokens").into_iter().flat_map(|tokens| tokens.children_by_tag("token")) {
            let mut attrs = token.attrs.reader();
            let (kind, timestamp) = (attrs.text("type"), attrs.int("t"));
            match token.bytes() {
                Some(bytes) if kind == "trusted_contact" && attrs.ok() => db.put_privacy_token(&PrivacyToken {
                    user: user.clone(),
                    token: bytes.to_vec(),
                    timestamp,
                    sender_timestamp: None,
                })?,
                _ => log::warn!("ignored an unknown privacy token"),
            }
        }
        Ok::<_, StoreError>(())
    });
    if let Err(error) = &saved {
        log::error!("failed to save privacy tokens: {error}");
    }
    saved.is_ok()
}
