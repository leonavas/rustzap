// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

use std::sync::Arc;
use std::time::{Duration, Instant};

use super::{Error, http};
use crate::binary::{Jid, Node};
use crate::client::Query;
use crate::net::http::Cancel;
use crate::net::lock;
use crate::{Client, Result};

const QUERY_TIMEOUT: Duration = Duration::from_secs(75);
const MAX_TTL: u64 = 7 * 24 * 60 * 60;

/// The servers that keep media, and the token to upload. No `Debug`: the token is a secret.
pub struct MediaConnection {
    pub auth: String,
    pub hosts: Vec<String>,
    expires: Instant,
    auth_expires: Instant,
}

impl MediaConnection {
    /// Reads a `media_conn` node, received now.
    pub fn parse(node: &Node) -> Result<Self> {
        if node.tag != "media_conn" {
            return Err(crate::Error::MissingElement("media_conn"));
        }
        let mut attrs = node.attrs.reader();
        let auth = attrs.text("auth").to_owned();
        let (ttl, auth_ttl) = (attrs.uint("ttl").min(MAX_TTL), attrs.uint("auth_ttl").min(MAX_TTL));
        let mut hosts = Vec::new();
        for host in node.children_by_tag("host") {
            let mut attrs = host.attrs.reader();
            hosts.push(attrs.text("hostname").to_owned());
            attrs.finish()?;
        }
        attrs.finish()?;
        if hosts.is_empty() {
            return Err(Error::NoHosts.into());
        }
        let now = Instant::now();
        let after = |seconds| now + Duration::from_secs(seconds);
        Ok(Self { auth, hosts, expires: after(ttl), auth_expires: after(ttl.min(auth_ttl)) })
    }
}

impl Client {
    /// The kept media connection, or a new one when it expired. `upload` also needs a valid token.
    /// `refused` is one that the server no longer accepts.
    pub(super) fn media_connection(
        &self,
        upload: bool,
        refused: Option<&Arc<MediaConnection>>,
        cancel: &Cancel,
    ) -> Result<Arc<MediaConnection>> {
        let mut kept = lock(&self.media.connection);
        if let Some(connection) = &*kept {
            let expires = if upload { connection.auth_expires } else { connection.expires };
            if Instant::now() < expires && !refused.is_some_and(|refused| Arc::ptr_eq(refused, connection)) {
                return Ok(connection.clone());
            }
        }
        cancel.check().map_err(|error| http::failure(cancel, error))?;
        let query = Query::set("w:m", Jid::server_jid()).content(Node::new("media_conn"));
        let answer = self.send_iq(query.timeout(cancel.left(QUERY_TIMEOUT)))?;
        let node = answer.child("media_conn").ok_or(crate::Error::MissingElement("media_conn"))?;
        let connection = Arc::new(MediaConnection::parse(node)?);
        *kept = Some(connection.clone());
        Ok(connection)
    }
}
