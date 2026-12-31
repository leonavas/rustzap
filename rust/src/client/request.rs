// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

use std::sync::atomic::Ordering;
use std::time::Duration;

use super::Client;
use super::link::Slot;
use crate::binary::{Attrs, Content, Jid, Node, marshal};
use crate::net::lock;
use crate::{Error, IqError, Result};

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(75);
const RECONNECT_WAIT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IqKind {
    Get,
    Set,
}

/// An `iq` query. The id is made when it is sent.
pub struct Query {
    node: Node,
    timeout: Duration,
    retry: bool,
}

impl Query {
    pub fn new(kind: IqKind, namespace: &'static str, to: Jid) -> Self {
        let kind = match kind {
            IqKind::Get => "get",
            IqKind::Set => "set",
        };
        let node = Node::new("iq").attr("id", "").attr("xmlns", namespace).attr("type", kind).attr("to", to);
        Self { node, timeout: DEFAULT_TIMEOUT, retry: true }
    }

    pub fn get(namespace: &'static str, to: Jid) -> Self {
        Self::new(IqKind::Get, namespace, to)
    }

    pub fn set(namespace: &'static str, to: Jid) -> Self {
        Self::new(IqKind::Set, namespace, to)
    }

    pub fn target(mut self, target: Jid) -> Self {
        self.node.attrs.set("target", target);
        self
    }

    pub fn smax_id(mut self, id: &'static str) -> Self {
        self.node.attrs.set("smax_id", id);
        self
    }

    pub fn content(mut self, content: impl Into<Content>) -> Self {
        self.node.content = content.into();
        self
    }

    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Fails with `Error::Disconnected` instead of asking again on the next connection.
    pub fn no_retry(mut self) -> Self {
        self.retry = false;
        self
    }
}

impl Client {
    pub fn generate_request_id(&self) -> String {
        let counter = self.id_counter.fetch_add(1, Ordering::Relaxed) + 1;
        format!("{}.{}-{counter}", self.id_prefix[0], self.id_prefix[1])
    }

    /// Sends and does not wait for an answer.
    pub fn send_node(&self, node: &Node) -> Result<()> {
        self.send_bytes(&marshal(node)?)
    }

    fn send_bytes(&self, data: &[u8]) -> Result<()> {
        let socket = lock(&self.link.state).socket.clone().ok_or(Error::NotConnected)?;
        Ok(socket.send(data)?)
    }

    /// Sends a query and gives the `iq` answer. `Error::Iq` when the server refused it.
    /// Do not call it on the thread that handles nodes for long queries: that stops all events.
    pub fn send_iq(&self, query: Query) -> Result<Node> {
        let id = self.generate_request_id();
        let mut node = query.node;
        node.attrs.set("id", id.clone());
        let answer = self.request(&node, &id, query.timeout, query.retry)?;
        match answer.attrs.text("type") {
            Some("result") => Ok(answer),
            Some("error") => Err(iq_error(&answer).into()),
            _ => Err(Error::MissingElement("iq type")),
        }
    }

    /// Sends `node` and waits for the `iq` or `ack` with the same `id`.
    pub fn request(&self, node: &Node, id: &str, timeout: Duration, retry: bool) -> Result<Node> {
        let data = marshal(node)?;
        match self.exchange(&data, id, timeout) {
            Ok(answer) => Ok(answer),
            Err(Slot::Lost(true)) if retry && self.wait_ready(RECONNECT_WAIT) => {
                self.exchange(&data, id, timeout).map_err(|_| Error::Disconnected)
            }
            Err(Slot::Lost(_)) => Err(Error::Disconnected),
            Err(_) => Err(Error::TimedOut),
        }?
    }

    fn exchange(&self, data: &[u8], id: &str, timeout: Duration) -> Result<Result<Node>, Slot> {
        lock(&self.link.state).slots.insert(id.to_owned(), Slot::Waiting);
        if let Err(error) = self.send_bytes(data) {
            lock(&self.link.state).slots.remove(id);
            return Ok(Err(error));
        }
        let slot = self.link.wait(timeout, |state| {
            let waiting = matches!(state.slots.get(id), Some(Slot::Waiting));
            if waiting { None } else { state.slots.remove(id) }
        });
        match slot {
            Some(Slot::Answered(node)) => Ok(Ok(node)),
            Some(lost) => Err(lost),
            None => {
                lock(&self.link.state).slots.remove(id);
                Err(Slot::Waiting)
            }
        }
    }

    /// Gives the node back when nobody waits for it.
    pub(super) fn answer(&self, node: Node) -> Option<Node> {
        if node.tag != "iq" && node.tag != "ack" {
            return Some(node);
        }
        {
            let mut state = lock(&self.link.state);
            match node.attrs.text("id").and_then(|id| state.slots.get_mut(id)) {
                Some(slot @ Slot::Waiting) => *slot = Slot::Answered(node),
                _ => return Some(node),
            }
        }
        self.link.changed.notify_all();
        None
    }
}

fn iq_error(answer: &Node) -> IqError {
    let empty = Attrs::default();
    let attrs = answer.child("error").map_or(&empty, |error| &error.attrs);
    IqError {
        code: attrs.text("code").and_then(|code| code.parse().ok()).unwrap_or(0),
        text: attrs.text("text").unwrap_or_default().to_owned(),
    }
}
