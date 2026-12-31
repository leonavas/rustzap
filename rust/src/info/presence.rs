// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

use std::sync::Arc;

use super::{Call, CallKind, Error, Event};
use crate::binary::{Jid, Node, Server};
use crate::types::{CallMeta, ChatPresence, ChatPresenceMedia, Presence};
use crate::{Client, Result};

pub(super) fn presence(client: &Arc<Client>, node: Node) {
    let mut attrs = node.attrs.reader();
    let from = attrs.jid("from");
    let last_seen = match attrs.opt_text("last") {
        Some("deny") | None => 0,
        Some(_) => attrs.int("last"),
    };
    let unavailable = attrs.opt_text("type") == Some("unavailable");
    match from {
        Some(from) if attrs.ok() => {
            client.dispatch(&Event::Presence { from, unavailable, last_seen }.into());
        }
        _ => log::warn!("failed to parse a presence: {node:?}"),
    }
}

pub(super) fn chat_state(client: &Arc<Client>, node: Node) {
    let [child] = node.children() else {
        return log::warn!("failed to parse a chat state: {node:?}");
    };
    let state = ChatPresence::from(&*child.tag);
    let media = ChatPresenceMedia::from(child.attrs.text("media").unwrap_or_default());
    match client.parse_source(&node, true) {
        Ok(source) => {
            client.dispatch(&Event::ChatPresence { source, state, media }.into());
        }
        Err(error) => log::warn!("failed to parse a chat state: {error}"),
    }
}

fn parse_call(node: &Node) -> Option<Call> {
    let mut attrs = node.attrs.reader();
    let (from, timestamp) = (attrs.jid("from")?, attrs.opt_int("t").unwrap_or(0));
    let unknown = CallMeta { from, timestamp, creator: None, creator_alt: None, id: String::new(), group: None };
    let [child] = node.children() else { return Some(Call { meta: unknown, kind: CallKind::Unknown }) };
    let mut attrs = child.attrs.reader();
    let creator = attrs.opt_jid("call-creator");
    let is_lid = creator.as_ref().is_some_and(|creator| creator.server == Server::Lid);
    let meta = CallMeta {
        creator_alt: attrs.opt_jid(if is_lid { "caller_pn" } else { "caller_lid" }),
        creator,
        id: attrs.opt_text("call-id").unwrap_or_default().to_owned(),
        group: attrs.opt_jid("group-jid"),
        ..unknown
    };
    let mut text = |key| attrs.opt_text(key).unwrap_or_default().to_owned();
    let kind = match &*child.tag {
        "offer" => CallKind::Offer { video: child.child("video").is_some() },
        "offer_notice" => CallKind::OfferNotice { media: text("media"), kind: text("type") },
        "relaylatency" => CallKind::RelayLatency,
        "accept" => CallKind::Accept,
        "preaccept" => CallKind::PreAccept,
        "transport" => CallKind::Transport,
        "terminate" => CallKind::Terminate { reason: text("reason") },
        "reject" => CallKind::Reject,
        _ => CallKind::Unknown,
    };
    Some(Call { meta, kind })
}

pub(super) fn call(client: &Arc<Client>, node: Node) {
    let handled = match parse_call(&node) {
        Some(call) => client.dispatch(&Event::Call(Box::new(call)).into()),
        None => {
            log::warn!("failed to parse a call: {node:?}");
            true
        }
    };
    if handled {
        client.send_ack(&node, None);
    }
}

impl Client {
    /// Needs a push name. The server sends presences of others only while this device is available.
    pub fn send_presence(&self, state: Presence) -> Result<()> {
        let name = self.store.device().push_name.clone();
        if name.is_empty() {
            return Err(Error::NoPushName.into());
        }
        self.set_online(state == Presence::Available);
        self.send_node(&Node::new("presence").attr("type", state).attr("name", name))
    }

    /// Asks for the presence of a user, until the connection ends.
    pub fn subscribe_presence(&self, user: &Jid) -> Result<()> {
        let mut node = Node::new("presence").attr("type", "subscribe").attr("to", user);
        if let Some(token) = self.query_token(user) {
            node = node.content(token);
        }
        self.send_node(&node)
    }

    /// Typing and recording notices.
    pub fn send_chat_presence(&self, chat: &Jid, state: &ChatPresence, media: ChatPresenceMedia) -> Result<()> {
        let mut child = Node::new(state.as_str().to_owned());
        if *state == ChatPresence::Composing {
            child.attrs.set("media", media);
        }
        self.send_node(&Node::new("chatstate").attr("to", chat).content(child))
    }
}
