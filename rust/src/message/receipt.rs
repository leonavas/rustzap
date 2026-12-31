// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

//! From whatsmeow `receipt.go` (MPL-2.0).

use std::sync::Arc;
use std::sync::atomic::Ordering;

use super::events::{Event, Receipt};
use super::retry;
use crate::binary::{Jid, Node};
use crate::client::nack;
use crate::types::{MessageInfo, PrivacySetting, ReceiptType};
use crate::{Client, Error, Result};

const FORCED: u8 = 2;

/// What every receipt about the message `node` copies from it.
pub(super) fn base_receipt(node: &Node, id: &str) -> Node {
    let mut receipt = Node::new("receipt").attr("id", id.to_owned());
    for (from, to) in [("from", "to"), ("recipient", "recipient"), ("participant", "participant")] {
        if let Some(value) = node.attrs.get(from) {
            receipt.attrs.set(to, value.clone());
        }
    }
    receipt
}

fn parse(client: &Client, node: &Node) -> Result<Receipt> {
    let source = client.parse_source(node, false)?;
    let mut attrs = node.attrs.reader();
    let mut receipt = Receipt {
        source,
        message_ids: Vec::new(),
        timestamp: attrs.int("t"),
        kind: attrs.opt_text("type").unwrap_or_default().into(),
        message_sender: attrs.opt_jid("recipient"),
    };
    if !is_of_many(&receipt) {
        receipt.message_ids.push(attrs.text("id").to_owned());
        let items = node.child("list").into_iter().flat_map(|list| list.children_by_tag("item"));
        receipt.message_ids.extend(items.filter_map(|item| Some(item.attrs.text("id")?.to_owned())));
    }
    attrs.finish()?;
    Ok(receipt)
}

/// A receipt of a group without a participant has a list of users.
fn is_of_many(receipt: &Receipt) -> bool {
    receipt.source.is_group && receipt.source.sender == receipt.source.chat
}

pub fn handle_receipt(client: &Arc<Client>, node: Node) {
    let receipt = match parse(client, &node) {
        Ok(receipt) => receipt,
        Err(error) => {
            log::warn!("invalid receipt: {error}");
            return client.send_ack(&node, Some(nack::PARSING));
        }
    };
    if is_of_many(&receipt) {
        if node.child("participants").is_none() {
            log::warn!("receipt of a group without participants");
            return client.send_ack(&node, Some(nack::PARSING));
        }
        let accepted =
            node.children_by_tag("participants").all(|participants| dispatch_many(client, &receipt, participants));
        if accepted {
            client.send_ack(&node, None);
        }
        return;
    }
    let event = Event::Receipt(receipt.clone());
    if !client.dispatch(&event.into()) {
        return;
    }
    if receipt.kind == ReceiptType::Retry {
        // Acknowledged there, after the message went out again.
        retry::queue(client, receipt, node);
    } else {
        client.send_ack(&node, None);
    }
}

fn dispatch_many(client: &Arc<Client>, receipt: &Receipt, participants: &Node) -> bool {
    let text = |key| participants.attrs.text(key).filter(|id| !id.is_empty());
    let Some(id) = text("key").or_else(|| text("message_id")) else { return true };
    participants.children_by_tag("user").all(|user| {
        let mut attrs = user.attrs.reader();
        let (kind, timestamp, sender) = (attrs.opt_text("type"), attrs.int("t"), attrs.jid("jid"));
        let (Some(sender), true) = (sender, attrs.ok()) else {
            log::warn!("ignored an invalid user in a receipt");
            return true;
        };
        let mut receipt = Receipt { message_ids: vec![id.to_owned()], timestamp, ..receipt.clone() };
        receipt.source.sender = sender;
        if let Some(kind) = kind.filter(|kind| !matches!(*kind, "" | "delivery")) {
            receipt.kind = kind.into();
        }
        client.dispatch(&Event::Receipt(receipt).into())
    })
}

impl Client {
    /// Marks messages of one `sender` as read, or as played with `ReceiptType::Played`. `sender` is
    /// needed only in groups. If the account hides read receipts, only the own devices see it.
    pub fn mark_read(
        &self,
        ids: &[String],
        timestamp: i64,
        chat: &Jid,
        sender: Option<&Jid>,
        kind: ReceiptType,
    ) -> Result<()> {
        let (first, others) = ids.split_first().ok_or(Error::InvalidArgument("no message ids"))?;
        // Without the setting the receipt stays private: that can be corrected, the reverse cannot.
        let is_hidden = || match self.privacy_settings() {
            Ok(settings) => settings.read_receipts == Some(PrivacySetting::None),
            Err(error) => {
                log::warn!("privacy settings are not available: {error}");
                true
            }
        };
        let kind = if kind == ReceiptType::Read && is_hidden() { ReceiptType::ReadSelf } else { kind };
        let mut receipt = Node::new("receipt")
            .attr("id", first.clone())
            .attr("type", kind)
            .attr("to", chat)
            .attr("t", timestamp)
            .attr_opt("participant", sender.filter(|_| !chat.is_user()).map(Jid::to_non_ad));
        if !others.is_empty() {
            let items: Vec<Node> = others.iter().map(|id| Node::new("item").attr("id", id.clone())).collect();
            receipt = receipt.content(Node::new("list").content(items));
        }
        self.send_node(&receipt)
    }

    /// Sends receipts that show two ticks to the sender, even while this device is not online.
    pub fn set_force_active_receipts(&self, forced: bool) {
        self.message.active_receipts.store(if forced { FORCED } else { 0 }, Ordering::Relaxed);
    }

    /// `info` calls it when it sends the own presence.
    pub(crate) fn set_online(&self, online: bool) {
        let (from, to) = if online { (0, 1) } else { (1, 0) };
        let _ = self.message.active_receipts.compare_exchange(from, to, Ordering::Relaxed, Ordering::Relaxed);
    }

    pub(super) fn send_delivery_receipt(&self, info: &MessageInfo, node: &Node) {
        let kind = if info.source.is_from_me {
            Some(if info.kind == "peer_msg" { ReceiptType::PeerMsg } else { ReceiptType::Sender })
        } else {
            (self.message.active_receipts.load(Ordering::Relaxed) == 0).then_some(ReceiptType::Inactive)
        };
        if let Err(error) = self.send_node(&base_receipt(node, &info.id).attr_opt("type", kind)) {
            log::warn!("failed to send a receipt for {}: {error}", info.id);
        }
    }
}
