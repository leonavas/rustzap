// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

//! The connection, queries, pairing and the dispatch of nodes to modules.
//! From whatsmeow `client.go`, `request.go`, `keepalive.go`, `connectionevents.go`, `pair*.go`,
//! `qrchan.go` and `store/clientpayload.go` (MPL-2.0).

mod connection;
mod dispatch;
mod events;
mod link;
pub(crate) mod pair;
pub(crate) mod pair_code;
pub(crate) mod payload;
pub(crate) mod qr;
mod request;
mod session;

pub use dispatch::{
    Module, NodeHandler, NotificationHandler, nack,
};
pub use events::{ClientEvent, ConnectFailure, Paired, QrTexts, Refusal, TempBan};
pub use pair::PairError;
pub use payload::{WA_VERSION, client_payload};
pub use qr::QrItem;
pub use request::{IqKind, Query};

use std::sync::atomic::{AtomicI64, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, RwLock, Weak};

use crate::binary::{Jid, Node};
use crate::crypto::{random, sha256};
use crate::event::EventHandler;
use crate::net::lock;
use crate::proto::companion_reg::DevicePropsPlatformType;
use crate::socket::Endpoint;
use crate::store::{Store, now};
use crate::{Error, Result, appstate, info, media, message};
use link::Link;

#[derive(Debug, Clone)]
pub struct Config {
    pub endpoint: Endpoint,
    /// What the phone shows under linked devices.
    pub os_name: String,
    pub os_version: [u32; 3],
    /// A `DevicePropsPlatformType` value.
    pub platform_type: i32,
    /// Ask the phone for all history at pairing, not only the recent part.
    pub require_full_sync: bool,
    /// `User-Agent` of the websocket upgrade. `None` sends no such header.
    pub user_agent: Option<String>,
    pub auto_reconnect: bool,
    /// Emit the mutations of a full app state sync too, not only of patches.
    pub app_state_events_on_full_sync: bool,
    /// Ask the phone for messages that cannot be decrypted.
    pub rerequest_from_phone: bool,
    /// Add a reporting token, and the message secret that it needs, to sent messages.
    pub reporting_tokens: bool,
}

impl Config {
    pub fn new(endpoint: Endpoint) -> Self {
        Self {
            endpoint,
            os_name: "rustzap".to_owned(),
            os_version: [0, 1, 0],
            platform_type: DevicePropsPlatformType::DESKTOP,
            require_full_sync: false,
            user_agent: None,
            auto_reconnect: true,
            app_state_events_on_full_sync: false,
            rerequest_from_phone: false,
            reporting_tokens: false,
        }
    }
}

pub struct Client {
    pub store: Store,
    pub config: Config,
    pub(crate) message: message::State,
    pub(crate) appstate: appstate::State,
    pub(crate) info: info::State,
    pub(crate) media: media::State,
    link: Arc<Link>,
    handlers: RwLock<Vec<EventHandler>>,
    queue: Sender<(u64, Node)>,
    /// How many nodes are in `queue`.
    queued: AtomicUsize,
    qr: Mutex<Option<Sender<qr::Signal>>>,
    phone_pairing: Mutex<Option<pair_code::Pending>>,
    id_prefix: [u8; 2],
    id_counter: AtomicU64,
    server_offset: AtomicI64,
}

impl Client {
    /// Fails only when the system gives no thread.
    pub fn new(store: Store, config: Config) -> Result<Arc<Self>> {
        let (queue, nodes) = channel();
        let client = Arc::new(Self {
            store,
            config,
            message: Default::default(),
            appstate: Default::default(),
            info: Default::default(),
            media: Default::default(),
            link: Arc::default(),
            handlers: RwLock::default(),
            queue,
            queued: AtomicUsize::new(0),
            qr: Mutex::default(),
            phone_pairing: Mutex::default(),
            id_prefix: random(),
            id_counter: AtomicU64::new(0),
            server_offset: AtomicI64::new(0),
        });
        let weak = Arc::downgrade(&client);
        thread("wa-nodes", move || handle_nodes(&weak, &nodes))?;
        Ok(client)
    }

    /// Runs `work` on its own thread, which keeps the client alive. `false` when the system gives no
    /// thread: `work` is then dropped.
    pub fn spawn(self: &Arc<Self>, name: &str, work: impl FnOnce(&Arc<Self>) + Send + 'static) -> bool {
        let client = self.clone();
        spawn(name, move || work(&client))
    }

    pub fn is_connected(&self) -> bool {
        lock(&self.link.state).socket.is_some()
    }

    /// Connected and accepted by the server as the paired device.
    pub fn is_logged_in(&self) -> bool {
        lock(&self.link.state).logged_in
    }

    /// Set when the server refused the last connection for a reason other than a logout. The client
    /// does not try again by itself; a new `connect` clears it.
    pub fn refusal(&self) -> Option<Refusal> {
        lock(&self.link.state).refused.clone()
    }

    /// The phone number address of this device.
    pub fn own_jid(&self) -> Result<Jid> {
        self.store.device().jid.clone().ok_or(Error::NotLoggedIn)
    }

    /// The hidden id address of this device.
    pub fn own_lid(&self) -> Option<Jid> {
        self.store.device().lid.clone()
    }

    /// Unix seconds, corrected by the server's clock.
    pub fn server_time(&self) -> i64 {
        now() + self.server_offset.load(Ordering::Relaxed)
    }

    /// An id for a new message, in the form of WhatsApp Web.
    pub fn generate_message_id(&self) -> String {
        let mut data = Vec::with_capacity(64);
        data.extend_from_slice(&(now() as u64).to_be_bytes());
        if let Some(jid) = &self.store.device().jid {
            data.extend_from_slice(jid.user.as_bytes());
            data.extend_from_slice(b"@c.us");
        }
        data.extend_from_slice(&random::<16>());
        let hash = sha256(&[&data]);
        format!("3EB0{}", data_encoding::HEXUPPER.encode(&hash[..9]))
    }

    /// Unlinks this device from the phone and erases the store.
    pub fn logout(self: &Arc<Self>) -> Result<()> {
        let jid = self.own_jid()?;
        let remove = Node::new("remove-companion-device").attr("jid", jid).attr("reason", "user_initiated");
        self.send_iq(Query::set("md", Jid::server_jid()).content(remove))?;
        self.disconnect();
        Ok(self.store.delete()?)
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.link.close();
    }
}

fn thread(name: &str, work: impl FnOnce() + Send + 'static) -> Result<()> {
    std::thread::Builder::new().name(name.to_owned()).spawn(work)?;
    Ok(())
}

fn spawn(name: &str, work: impl FnOnce() + Send + 'static) -> bool {
    let started = thread(name, work);
    if let Err(error) = &started {
        log::error!("no thread for {name}: {error}");
    }
    started.is_ok()
}

fn handle_nodes(client: &Weak<Client>, nodes: &Receiver<(u64, Node)>) {
    while let Ok((generation, node)) = nodes.recv() {
        let Some(client) = client.upgrade() else { return };
        client.queued.fetch_sub(1, Ordering::Relaxed);
        client.handle_node(generation, node);
    }
}
