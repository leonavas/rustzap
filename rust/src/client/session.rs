// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

//! Login, refusals, stream errors and offline notices.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use super::dispatch::is_from_server;
use super::{Client, ClientEvent, ConnectFailure, Module, Query, Refusal, TempBan, pair, pair_code};
use crate::binary::{Jid, Node};
use crate::crypto::random;
use crate::net::lock;
use crate::store::now;

pub(super) const MODULE: Module = Module {
    name: "client",
    nodes: &[
        ("success", success),
        ("failure", failure),
        ("stream:error", stream_error),
        ("iq", query),
        ("ib", info_broadcast),
    ],
    notifications: &[
        ("link_code_companion_reg", pair_code::notification),
        ("companion_reg_refresh", refresh_secret),
        ("passkey_prologue_request", passkey),
    ],
    before_active: None,
    on_connected: None,
    on_disconnected: None,
};

/// What follows when the server closes after this node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum End {
    /// `Disconnected`, then a reconnect.
    Unexpected,
    /// A new connection at once, with no event.
    Restart,
    Final,
}

fn failure_reason(node: &Node) -> ConnectFailure {
    ConnectFailure(node.attrs.text("reason").and_then(|reason| reason.parse().ok()).unwrap_or(0))
}

fn conflict(node: &Node) -> Option<&str> {
    node.child("conflict")?.attrs.text("type")
}

pub(super) fn end_kind(node: &Node) -> End {
    if node.tag == "failure" {
        return if failure_reason(node).is_temporary() { End::Unexpected } else { End::Final };
    }
    match (node.attrs.text("code"), conflict(node)) {
        (Some("515"), _) => End::Restart,
        (Some("401"), Some("device_removed")) | (_, Some("replaced")) => End::Final,
        _ => End::Unexpected,
    }
}

fn success(client: &Arc<Client>, node: Node) {
    let device = client.store.device();
    let Some(jid) = device.jid.clone() else {
        log::warn!("login accepted without a paired device; ignored");
        return;
    };
    let generation = {
        let mut state = lock(&client.link.state);
        state.failures = 0;
        state.logged_in = true;
        state.generation
    };
    client.link.changed.notify_all();
    set_server_time(client, &node);

    if let Some(lid) = node.attrs.jid("lid").filter(|lid| device.lid.as_ref() != Some(lid)) {
        let saved = client.store.update_device(|device| device.lid = Some(lid.clone()));
        let mapped = client.store.with(|db| db.put_lid_mapping(&lid.to_non_ad(), &jid.to_non_ad()));
        if let Err(error) = saved.and(mapped) {
            log::warn!("failed to save the hidden id: {error}");
        }
    }
    client.spawn("wa-login", move |client| {
        client.run_hooks(|module| module.before_active);
        let active = Query::set("passive", Jid::server_jid()).content(Node::new("active")).no_retry();
        let answer = client.send_iq(active);
        // The server can refuse the device even after `success`: only an answer proves the login.
        if matches!(answer, Ok(_) | Err(crate::Error::Iq(_)))
            && let Err(error) = client.store.transaction(|db| db.mark_logged_in())
        {
            log::warn!("failed to record the login: {error}");
        }
        if let Err(error) = answer {
            log::warn!("failed to leave passive mode: {error}");
        }
        {
            let mut state = lock(&client.link.state);
            if state.generation != generation {
                return;
            }
            state.ready = true;
        }
        client.dispatch(&ClientEvent::Connected.into());
        client.link.changed.notify_all();
        client.run_hooks(|module| module.on_connected);
    });
}

pub(super) fn set_server_time(client: &Client, node: &Node) {
    if let Some(time) = node.attrs.text("t").and_then(|t| t.parse::<i64>().ok()) {
        client.server_offset.store(time.saturating_sub(now()), Ordering::Relaxed);
    }
}

fn logged_out(client: &Arc<Client>, reason: ConnectFailure) {
    match client.store.reject_import() {
        Ok(true) => {
            client.dispatch(&ClientEvent::ImportRefused { reason }.into());
            return;
        }
        Ok(false) => {}
        Err(error) => {
            log::error!("failed to check the refused device: {error}");
            client.dispatch(&ClientEvent::ConnectFailure { reason, message: error.to_string() }.into());
            return;
        }
    }
    if let Err(error) = client.store.delete() {
        log::error!("failed to erase the store after the logout: {error}");
    }
    client.dispatch(&ClientEvent::LoggedOut { reason }.into());
}

fn failure(client: &Arc<Client>, node: Node) {
    let reason = failure_reason(&node);
    log::warn!("login refused, {reason}");
    if reason.is_logged_out() {
        return logged_out(client, reason);
    }
    if reason.is_temporary() {
        return;
    }
    let mut attrs = node.attrs.reader();
    let expires_in = attrs.opt_int("expire").unwrap_or(0);
    let message = attrs.opt_text("message").unwrap_or_default().to_owned();
    lock(&client.link.state).refused = Some(Refusal { reason, expires_in, message: message.clone() });
    let event = match reason {
        ConnectFailure::TEMP_BANNED => {
            ClientEvent::TemporaryBan { code: TempBan(attrs.opt_int("code").unwrap_or(0)), expires_in }
        }
        ConnectFailure::CLIENT_OUTDATED => ClientEvent::ClientOutdated,
        reason => ClientEvent::ConnectFailure { reason, message },
    };
    client.dispatch(&event.into());
}

fn stream_error(client: &Arc<Client>, node: Node) {
    let code = node.attrs.text("code").unwrap_or_default();
    match end_kind(&node) {
        End::Restart => {
            let wanted = std::mem::take(&mut lock(&client.link.state).restart);
            if wanted {
                client.disconnect();
                client.start_reconnect();
            }
        }
        End::Final if conflict(&node) == Some("replaced") => {
            client.dispatch(&ClientEvent::StreamReplaced.into());
        }
        End::Final => logged_out(client, ConnectFailure::LOGGED_OUT),
        End::Unexpected if code == "503" => log::warn!("stream error 503"),
        End::Unexpected => {
            log::error!("unknown stream error: {node:?}");
            client.dispatch(&ClientEvent::StreamError { code: code.to_owned() }.into());
        }
    }
}

fn query(client: &Arc<Client>, node: Node) {
    let [child] = node.children() else { return };
    if !is_from_server(&node) {
        return;
    }
    match &*child.tag {
        "pair-device" => pair::pair_device(client, &node, child),
        "pair-success" => pair::pair_success(client, &node, child),
        _ => {}
    }
}

fn info_broadcast(client: &Arc<Client>, node: Node) {
    for child in node.children() {
        let mut attrs = child.attrs.reader();
        let mut count = |key| attrs.opt_int(key).unwrap_or(0);
        let event = match &*child.tag {
            "downgrade_webclient" => ClientEvent::QrScannedWithoutMultidevice,
            "offline_preview" => ClientEvent::OfflineSyncPreview {
                total: count("count"),
                app_data: count("appdata"),
                messages: count("message"),
                notifications: count("notification"),
                receipts: count("receipt"),
            },
            "offline" => ClientEvent::OfflineSyncCompleted { count: count("count") },
            _ => continue,
        };
        client.dispatch(&event.into());
    }
}

fn refresh_secret(client: &Arc<Client>, node: &Node) -> bool {
    if node.child("companion_reg_refresh").is_none() && node.child("pair-device-rotate-qr").is_none() {
        return true;
    }
    if client.store.device().jid.is_none() && client.store.update_device(|device| device.adv_secret = random()).is_ok()
    {
        client.dispatch(&ClientEvent::QrRotated.into());
    }
    true
}

fn passkey(client: &Arc<Client>, _node: &Node) -> bool {
    client.dispatch(&ClientEvent::PasskeyRequired.into())
}
