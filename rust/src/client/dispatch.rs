// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

use std::sync::atomic::Ordering;
use std::sync::{Arc, PoisonError};

use super::Client;
use crate::binary::{AttrValue, Jid, Node};
use crate::event::{Event, EventHandler};
use crate::net::lock;
use crate::{Result, appstate, info, media, message};

/// Owns the node, so events can take its parts. A handler that must be acknowledged calls
/// `Client::send_ack` itself, after the events were accepted.
pub type NodeHandler = fn(&Arc<Client>, Node);

/// The dispatcher acknowledges the notification when this returns `true`.
pub type NotificationHandler = fn(&Arc<Client>, &Node) -> bool;

/// What a module handles. Each one exports a constant `MODULE`, so a new handler is a change only
/// in the module's own folder.
pub struct Module {
    pub name: &'static str,
    /// By tag. Handlers run in order on one thread.
    pub nodes: &'static [(&'static str, NodeHandler)],
    /// By `type`, on the same thread.
    pub notifications: &'static [(&'static str, NotificationHandler)],
    /// After the login and before the server is told to deliver; may query. On its own thread.
    pub before_active: Option<fn(&Arc<Client>) -> Result<()>>,
    /// After `ClientEvent::Connected`, on the same thread as `before_active`.
    pub on_connected: Option<fn(&Arc<Client>) -> Result<()>>,
    /// Each time a connection ends by itself. Must not block.
    pub on_disconnected: Option<fn(&Arc<Client>)>,
}

const MODULES: [&Module; 5] =
    [&super::session::MODULE, &message::MODULE, &appstate::MODULE, &info::MODULE, &media::MODULE];

/// Nodes that may wait for the handlers.
const MAX_QUEUED: usize = 8192;

/// Codes of a negative acknowledgement.
pub mod nack {
    pub const PARSING: u16 = 487;
    pub const UNRECOGNIZED_STANZA: u16 = 488;
    pub const UNRECOGNIZED_STANZA_CLASS: u16 = 489;
    pub const UNRECOGNIZED_STANZA_TYPE: u16 = 490;
    pub const INVALID_PROTOBUF: u16 = 491;
    pub const INVALID_HOSTED_COMPANION: u16 = 493;
    pub const MISSING_MESSAGE_SECRET: u16 = 495;
    pub const SIGNAL_OLD_COUNTER: u16 = 496;
    pub const MESSAGE_DELETED_ON_PEER: u16 = 499;
    pub const UNHANDLED: u16 = 500;
    pub const UNSUPPORTED_ADMIN_REVOKE: u16 = 550;
    pub const UNSUPPORTED_LID_GROUP: u16 = 551;
    pub const DB_OPERATION_FAILED: u16 = 552;
}

fn find<H: Copy + 'static>(list: impl Fn(&'static Module) -> &'static [(&'static str, H)], key: &str) -> Option<H> {
    MODULES.iter().flat_map(|module| list(module)).find(|(name, _)| *name == key).map(|(_, handler)| *handler)
}

impl Client {
    pub fn add_event_handler(&self, handler: impl Fn(&Arc<Client>, &Event) -> bool + Send + Sync + 'static) {
        self.handlers.write().unwrap_or_else(PoisonError::into_inner).push(Arc::new(handler));
    }

    /// Runs the handlers here and now. `false` when one refused the event: do not acknowledge.
    pub fn dispatch(self: &Arc<Self>, event: &Event) -> bool {
        self.notify_qr(event);
        let handlers: Vec<EventHandler> = self.handlers.read().unwrap_or_else(PoisonError::into_inner).clone();
        handlers.iter().all(|handler| handler(self, event))
    }

    /// On the reading thread: answers go to who waits, the rest to the thread that handles nodes.
    pub(super) fn receive(self: &Arc<Self>, generation: u64, node: Node) {
        log::trace!("received {node:?}");
        let Some(node) = self.answer(node) else { return };
        let about_connection = matches!(&*node.tag, "stream:error" | "failure");
        if about_connection {
            let end = super::session::end_kind(&node);
            let mut state = lock(&self.link.state);
            state.expect_end |= end != super::session::End::Unexpected;
            state.restart |= end == super::session::End::Restart;
        } else if matches!(&*node.tag, "xmlstreamend" | "ack") {
            return;
        }
        // To wait here would be a deadlock: a handler can wait for an answer that this thread must read.
        // The server sends again what has no acknowledgement.
        if self.queued.load(Ordering::Relaxed) >= MAX_QUEUED && !about_connection {
            log::warn!("too many nodes wait; the connection starts again");
            return self.reset_connection();
        }
        self.queued.fetch_add(1, Ordering::Relaxed);
        let _ = self.queue.send((generation, node));
    }

    pub(super) fn handle_node(self: &Arc<Self>, generation: u64, node: Node) {
        let about_connection = matches!(&*node.tag, "stream:error" | "failure");
        if !about_connection && lock(&self.link.state).generation != generation {
            log::debug!("dropped a {} of an ended connection", node.tag);
        } else if node.tag == "notification" {
            self.handle_notification(&node);
        } else if let Some(handler) = find(|module| module.nodes, &node.tag) {
            handler(self, node);
        } else {
            log::debug!("no handler for {}", node.tag);
        }
    }

    fn handle_notification(self: &Arc<Self>, node: &Node) {
        let Some(kind) = node.attrs.text("type") else { return };
        let handled = match find(|module| module.notifications, kind) {
            Some(handler) => handler(self, node),
            None => {
                log::debug!("ignored a notification of type {kind}");
                true
            }
        };
        if handled {
            self.send_ack(node, None);
        }
    }

    /// Tells the server that `node` was handled, or why not with a code of `nack`.
    pub fn send_ack(&self, node: &Node, error: Option<u16>) {
        const COPIED: [(&str, &str); 4] =
            [("id", "id"), ("from", "to"), ("participant", "participant"), ("recipient", "recipient")];
        let mut ack = Node::new("ack").attr("class", node.tag.clone());
        for (from, to) in COPIED {
            if let Some(value) = node.attrs.get(from) {
                ack.attrs.set(to, value.clone());
            }
        }
        if node.tag != "message"
            && let Some(kind) = node.attrs.get("type")
        {
            ack.attrs.set("type", kind.clone());
        }
        if let Some(code) = error {
            ack.attrs.set("error", u32::from(code));
        }
        if let Err(error) = self.send_node(&ack) {
            log::warn!("failed to acknowledge a {}: {error}", node.tag);
        }
    }

    /// Runs one kind of hook of every module.
    pub(super) fn run_hooks(self: &Arc<Self>, hook: impl Fn(&Module) -> Option<fn(&Arc<Client>) -> Result<()>>) {
        for module in MODULES {
            if let Some(Err(error)) = hook(module).map(|run| run(self)) {
                log::warn!("{}: {error}", module.name);
            }
        }
    }
}

pub(super) fn disconnected(client: &Arc<Client>) {
    MODULES.iter().filter_map(|module| module.on_disconnected).for_each(|run| run(client));
}

/// True for a node that the server itself sent.
pub(super) fn is_from_server(node: &Node) -> bool {
    matches!(node.attrs.get("from"), Some(AttrValue::Jid(jid)) if *jid == Jid::server_jid())
}
