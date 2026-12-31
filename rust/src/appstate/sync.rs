// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

//! Fetches, sends and repairs collections. From whatsmeow `appstate.go` (MPL-2.0).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use super::codec::{Decoder, Outcome, PatchList, Source, encode_patch};
use super::queue::Queue;
use super::{Action, Collection, Error, Event, HashState, Keys, Mutation, Patch, recovery};
use crate::binary::{Jid, Node};
use crate::crypto::{ct_eq, random};
use crate::net::lock;
use crate::proto::e2e::{
    AppStateSyncKeyId, AppStateSyncKeyRequest, AppStateSyncKeyShare, Message, PeerDataOperationRequestMessage,
    PeerDataOperationRequestMessageSyncDCollectionFatalRecoveryRequest, PeerDataOperationRequestResponseMessage,
    PeerDataOperationRequestType, ProtocolMessage, ProtocolMessageType,
};
use crate::proto::encode;
use crate::store::{AppStateKey, AppStateMac, Db, now};
use crate::{Client, Error as AnyError, IqError, Result};

const TIMEOUT: Duration = Duration::from_secs(75);
const MAX_BLOB: u64 = 32 << 20;
const KEY_REQUEST_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
const MAX_KEY_REQUESTS: usize = 256;
const MAX_BACKOFF: i64 = 24 * 60 * 60;

/// Caches of this module, in `Client::appstate`.
#[derive(Default)]
pub struct State {
    keys: Mutex<HashMap<Vec<u8>, Arc<Keys>>>,
    /// One fetch or send at a time for each collection. Inside: until when the server wants no query.
    collections: [Mutex<Option<Instant>>; Collection::ALL.len()],
    requested_keys: Mutex<HashMap<Vec<u8>, Instant>>,
    events: Mutex<Queue<crate::Event>>,
    notices: Mutex<Queue<Node>>,
}

struct Stored<'a> {
    db: Db<'a>,
    cache: &'a Mutex<HashMap<Vec<u8>, Arc<Keys>>>,
    collection: &'static str,
}

impl Source for Stored<'_> {
    fn keys(&self, id: &[u8]) -> Result<Arc<Keys>> {
        if let Some(keys) = lock(self.cache).get(id) {
            return Ok(keys.clone());
        }
        let key = self.db.app_state_key(id)?.ok_or(Error::KeyNotFound)?;
        let keys = Arc::new(Keys::expand(&key.data));
        lock(self.cache).insert(key.id, keys.clone());
        Ok(keys)
    }

    fn value_mac(&self, index_mac: &[u8; 32]) -> Result<Option<[u8; 32]>> {
        Ok(self.db.app_state_mac(self.collection, index_mac)?)
    }
}

/// What the store took from an outcome, and what is left to do outside its lock.
struct Applied {
    state: HashState,
    events: Vec<Event>,
    push_name: Option<String>,
    error: Option<AnyError>,
}

fn save(
    db: Db<'_>,
    collection: Collection,
    outcome: Outcome<'_>,
    own_lid: Option<&Jid>,
    full: bool,
    emit: bool,
) -> Result<Applied> {
    let name = collection.as_str();
    let mut removed = Vec::new();
    let mut added = Vec::with_capacity(outcome.touched.len());
    for (index_mac, touched) in outcome.touched {
        if touched.was_stored {
            removed.push(index_mac);
        }
        if let Some(value_mac) = touched.now {
            added.push(AppStateMac { index_mac, value_mac });
        }
    }
    db.put_app_state_version(name, outcome.state.version, &outcome.state.hash)?;
    db.delete_app_state_macs(name, &removed)?;
    db.put_app_state_macs(name, outcome.state.version, &added)?;
    let mut applied = Applied { state: outcome.state, events: Vec::new(), push_name: None, error: outcome.error };
    for decoded in outcome.mutations {
        let mutation = Mutation::new(collection, decoded, full);
        mutation.keep(db, own_lid)?;
        if let Action::PushName(name) = &mutation.action {
            applied.push_name = Some(name.clone());
        }
        if emit {
            applied.events.push(Event::Mutation(Box::new(mutation)));
        }
    }
    Ok(applied)
}

/// For the event, when the caller gets the error too.
fn same_error(error: &AnyError) -> AnyError {
    match error {
        AnyError::AppState(error) => (*error).into(),
        AnyError::Media(error) => (*error).into(),
        AnyError::Proto(error) => (*error).into(),
        AnyError::Iq(error) => error.clone().into(),
        AnyError::NotConnected => AnyError::NotConnected,
        AnyError::Disconnected => AnyError::Disconnected,
        AnyError::TimedOut => AnyError::TimedOut,
        other => std::io::Error::other(other.to_string()).into(),
    }
}

fn no_connection(error: &AnyError) -> bool {
    matches!(error, AnyError::NotConnected | AnyError::Disconnected)
}

fn collection_of(answer: &Node) -> Result<&Node> {
    answer.find(&["sync", "collection"]).ok_or(AnyError::MissingElement("collection"))
}

fn protocol_message(kind: i32, content: ProtocolMessage) -> Message {
    let message = ProtocolMessage { type_: Some(kind), ..content };
    Message { protocol_message: Some(Box::new(message)), ..Default::default() }
}

impl Client {
    /// `full` drops the stored version first. Emits the mutations, then `Event::SyncComplete`.
    /// The events come on this thread, unless another one is already sending them.
    pub fn fetch_app_state(self: &Arc<Self>, name: Collection, full: bool, only_if_not_synced: bool) -> Result<()> {
        let result = {
            let mut pause = lock(&self.appstate.collections[name as usize]);
            self.sync_collection(&mut pause, name, full, only_if_not_synced)
        };
        self.send_app_state_events();
        result
    }

    /// The version of the local copy. `None` when it never synced: the server refuses changes then.
    pub fn app_state_version(&self, name: Collection) -> Result<Option<u64>> {
        self.store.with(|db| Ok(db.app_state_version(name.as_str())?.map(|(version, _)| version)))
    }

    /// Sends the changes and reads them back; their events come on another thread.
    /// `Ok` means that the server accepted them, even if the reading back failed.
    pub fn send_app_state(self: &Arc<Self>, patch: &Patch) -> Result<()> {
        if patch.changes.is_empty() {
            return Err(AnyError::InvalidArgument("no app state changes"));
        }
        let result = {
            let mut pause = lock(&self.appstate.collections[patch.collection as usize]);
            self.push_patch(&mut pause, patch)
        };
        self.spawn("wa-appstate", Self::send_app_state_events);
        result
    }

    /// Asks the own phone for its copy of a collection, when a full fetch is broken too. The answer
    /// ends in `Event::SyncComplete` with `recovery`. Gives the id of the request.
    pub fn request_app_state_recovery(&self, name: Collection) -> Result<String> {
        let request = PeerDataOperationRequestMessageSyncDCollectionFatalRecoveryRequest {
            collection_name: Some(name.as_str().to_owned()),
            timestamp: Some(now()),
            ..Default::default()
        };
        let operation = PeerDataOperationRequestMessage {
            peer_data_operation_request_type: Some(
                PeerDataOperationRequestType::COMPANION_SYNCD_SNAPSHOT_FATAL_RECOVERY,
            ),
            syncd_collection_fatal_recovery_request: Some(Box::new(request)),
            ..Default::default()
        };
        self.send_peer_message(&protocol_message(
            ProtocolMessageType::PEER_DATA_OPERATION_REQUEST_MESSAGE,
            ProtocolMessage { peer_data_operation_request_message: Some(Box::new(operation)), ..Default::default() },
        ))
    }

    /// `message` calls it for an `appStateSyncKeyShare` from the own phone. Stores the keys before it
    /// returns; the sync that follows runs on its own thread.
    pub fn handle_app_state_key_share(self: &Arc<Self>, share: &AppStateSyncKeyShare) -> Result<()> {
        let mut requested = false;
        self.store.transaction(|db| -> Result<()> {
            for key in &share.keys {
                let id = key.key_id.as_ref().and_then(|id| id.key_id.as_deref()).unwrap_or_default();
                let Some(content) = &key.key_data else { continue };
                let data = content.key_data.as_deref().unwrap_or_default();
                if id.is_empty() || data.is_empty() {
                    log::warn!("ignored an empty app state key");
                    continue;
                }
                requested |= lock(&self.appstate.requested_keys).contains_key(id);
                if db.app_state_key(id)?.is_some_and(|known| !known.data.is_empty() && !ct_eq(&known.data, data)) {
                    log::warn!("ignored other data for a known app state key");
                    continue;
                }
                db.put_app_state_key(&AppStateKey {
                    id: id.to_vec(),
                    data: data.to_vec(),
                    fingerprint: content.fingerprint.as_deref().map(|print| encode(print)).unwrap_or_default(),
                    timestamp: content.timestamp.unwrap_or_default(),
                })?;
            }
            Ok(())
        })?;
        self.spawn("wa-appstate", move |client| {
            for name in Collection::ALL {
                if let Err(error) = client.fetch_app_state(name, false, !requested) {
                    log::warn!("app state {}: {error}", name.as_str());
                    if no_connection(&error) {
                        return;
                    }
                }
            }
        });
        Ok(())
    }

    /// `message` calls it for the phone's answer to a recovery request. `true` is to acknowledge it:
    /// an answer of no use is not better the second time.
    pub fn handle_app_state_recovery(
        self: &Arc<Self>,
        response: &PeerDataOperationRequestResponseMessage,
    ) -> Result<bool> {
        let result = response.peer_data_operation_result.first();
        let Some(answer) = result.and_then(|result| result.syncd_snapshot_fatal_recovery_response.as_ref()) else {
            log::warn!("the phone sent no app state in its recovery answer");
            return Ok(true);
        };
        let data = answer.collection_snapshot.as_deref().unwrap_or_default();
        let parsed = recovery::parse(data, answer.is_compressed.unwrap_or_default());
        let mut recovery = match parsed {
            Ok(recovery) => recovery,
            Err(error) => {
                log::warn!("app state recovery: {error}");
                return Ok(true);
            }
        };
        let Some(name) = recovery.collection_name.as_deref().and_then(Collection::from_name) else {
            log::warn!("app state recovery of an unknown collection");
            return Ok(true);
        };
        self.spawn("wa-appstate", move |client| {
            let result = {
                let _pause = lock(&client.appstate.collections[name as usize]);
                let version = recovery.version.as_ref().and_then(|version| version.version).unwrap_or(0);
                client.recover(name, version, &mut recovery)
            };
            if let Err(error) = result {
                log::warn!("app state recovery of {}: {error}", name.as_str());
            }
            client.send_app_state_events();
        });
        Ok(true)
    }

    fn recover(
        &self,
        name: Collection,
        version: u64,
        recovery: &mut crate::proto::syncd_recovery::SyncdSnapshotRecovery,
    ) -> Result<()> {
        let own_lid = self.own_lid();
        let applied = self.store.transaction(|db| -> Result<_> {
            let current = db.app_state_version(name.as_str())?.map_or(0, |(version, _)| version);
            if current >= version {
                log::info!("app state {}: recovery v{version} is not newer than v{current}", name.as_str());
                return Ok(None);
            }
            let outcome = recovery::apply(recovery, &self.app_state_source(db, name))?;
            db.delete_app_state(name.as_str())?;
            let emit = self.config.app_state_events_on_full_sync;
            save(db, name, outcome, own_lid.as_ref(), true, emit).map(Some)
        })?;
        if let Some(applied) = applied {
            self.finish(applied)?;
            self.queue_event(Event::SyncComplete { collection: name, version, recovery: true });
        }
        Ok(())
    }

    fn app_state_source<'a>(&'a self, db: Db<'a>, name: Collection) -> Stored<'a> {
        Stored { db, cache: &self.appstate.keys, collection: name.as_str() }
    }

    fn queue_event(&self, event: Event) {
        lock(&self.appstate.events).push(event.into());
    }

    /// Without any lock, so a handler can fetch and send. One thread at a time, so the order stays.
    fn send_app_state_events(self: &Arc<Self>) {
        if !lock(&self.appstate.events).claim() {
            return;
        }
        loop {
            let next = lock(&self.appstate.events).next();
            let Some(event) = next else { return };
            self.dispatch(&event);
        }
    }

    fn sync_collection(
        self: &Arc<Self>,
        pause: &mut Option<Instant>,
        name: Collection,
        full: bool,
        only_if_not_synced: bool,
    ) -> Result<()> {
        if pause.is_some_and(|until| Instant::now() < until) {
            return Err(Error::RateLimited.into());
        }
        let stored = self.store.transaction(|db| {
            if full {
                db.delete_app_state(name.as_str())?;
            }
            db.app_state_version(name.as_str())
        })?;
        let mut state = stored.map_or_else(HashState::default, |(version, hash)| HashState { version, hash });
        let full = state.version == 0;
        if !full && only_if_not_synced {
            return Ok(());
        }
        let mut snapshot = full;
        loop {
            let collection = Node::new("collection")
                .attr("name", name.as_str())
                .attr("return_snapshot", snapshot)
                .attr_opt("version", (!snapshot).then_some(state.version));
            let before = state.version;
            let answer = self.query_collection(pause, collection);
            let list = answer.as_ref().map_err(same_error).and_then(|answer| self.parse_patches(answer));
            let list = match list {
                Ok(list) => list,
                Err(error) => {
                    if full {
                        self.queue_event(Event::SyncError { collection: name, error: same_error(&error), full });
                    }
                    return Err(error);
                }
            };
            if list.snapshot.is_some() && !snapshot {
                return Err(Error::Malformed("answer: a snapshot that was not asked for").into());
            }
            snapshot = false;
            state = self.apply_patches(name, state, &list, full)?;
            if !list.has_more {
                break;
            }
            if state.version <= before {
                return Err(Error::Malformed("answer: more patches without progress").into());
            }
        }
        if full {
            // Also when the server had nothing: from now on the collection counts as synced.
            self.store.with(|db| db.put_app_state_version(name.as_str(), state.version, &state.hash))?;
            self.queue_event(Event::SyncComplete { collection: name, version: state.version, recovery: false });
        }
        log::debug!("app state {} is at v{}", name.as_str(), state.version);
        Ok(())
    }

    fn parse_patches<'a>(&self, answer: &'a Node) -> Result<PatchList<'a>> {
        PatchList::parse(collection_of(answer)?, |blob| self.download(blob, MAX_BLOB))
    }

    fn query_collection(&self, pause: &mut Option<Instant>, collection: Node) -> Result<Node> {
        let id = self.generate_request_id();
        let query = Node::new("iq")
            .attr("id", id.clone())
            .attr("xmlns", "w:sync:app:state")
            .attr("type", "set")
            .attr("to", Jid::server_jid())
            .content(Node::new("sync").content(collection));
        let answer = self.request(&query, &id, TIMEOUT, true)?;
        if answer.attrs.text("type") == Some("result") {
            return Ok(answer);
        }
        let error = answer.child("error").ok_or(AnyError::MissingElement("iq error"))?;
        let mut attrs = error.attrs.reader();
        let code = attrs.opt_int("code").and_then(|code| code.try_into().ok()).unwrap_or(0);
        let backoff = attrs.opt_int("backoff").unwrap_or(0);
        if code == 429 && backoff > 0 {
            *pause = Some(Instant::now() + Duration::from_secs(backoff.min(MAX_BACKOFF).unsigned_abs()));
        }
        Err(IqError { code, text: attrs.opt_text("text").unwrap_or_default().to_owned() }.into())
    }

    /// Checks, decrypts and stores the list. On an error, the good patches before it are kept.
    fn apply_patches(
        self: &Arc<Self>,
        name: Collection,
        state: HashState,
        list: &PatchList<'_>,
        full: bool,
    ) -> Result<HashState> {
        if list.name != name.as_str() {
            return Err(Error::Malformed("answer: another collection").into());
        }
        if list.snapshot.is_some() && state != HashState::default() {
            return Err(Error::Malformed("answer: a snapshot over a synced collection").into());
        }
        if list.snapshot.is_none() && list.patches.is_empty() {
            return Ok(state);
        }
        let own_lid = self.own_lid();
        let emit = !full || self.config.app_state_events_on_full_sync;
        let before = state.version;
        let applied = self.store.transaction(|db| -> Result<_> {
            let outcome = Decoder::new(&self.app_state_source(db, name)).decode(list, state);
            if outcome.state.version == before {
                return Ok(Applied { state: outcome.state, events: Vec::new(), push_name: None, error: outcome.error });
            }
            save(db, name, outcome, own_lid.as_ref(), full, emit)
        })?;
        let (state, error) = self.finish(applied)?;
        let Some(error) = error else { return Ok(state) };
        if matches!(error, AnyError::AppState(Error::KeyNotFound)) {
            let ids = list.key_ids().into_iter().map(<[u8]>::to_vec).collect();
            self.spawn("wa-appstate-keys", move |client| client.request_missing_keys(ids));
        } else {
            self.queue_event(Event::SyncError { collection: name, error: same_error(&error), full });
        }
        Err(error)
    }

    fn finish(&self, applied: Applied) -> Result<(HashState, Option<AnyError>)> {
        if let Some(name) = applied.push_name {
            self.store.update_device(|device| device.push_name = name)?;
        }
        let mut events = lock(&self.appstate.events);
        applied.events.into_iter().for_each(|event| events.push(event.into()));
        Ok((applied.state, applied.error))
    }

    fn push_patch(self: &Arc<Self>, pause: &mut Option<Instant>, patch: &Patch) -> Result<()> {
        let name = patch.collection;
        for last_try in [false, true] {
            let (state, data) = self.store.with(|db| -> Result<_> {
                let (version, hash) = db.app_state_version(name.as_str())?.ok_or(Error::NotSynced)?;
                let key_id = db.latest_app_state_key_id()?.ok_or(Error::KeyNotFound)?;
                let state = HashState { version, hash };
                let time = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_millis() as i64);
                let data = encode_patch(patch, time, &key_id, &state, &self.app_state_source(db, name), random)?;
                Ok((state, data))
            })?;
            let collection = Node::new("collection")
                .attr("name", name.as_str())
                .attr("version", state.version)
                .attr("return_snapshot", false)
                .content(Node::new("patch").content(data));
            let answer = self.query_collection(pause, collection)?;
            let collection = collection_of(&answer)?;
            if collection.attrs.text("type") != Some("error") {
                if let Err(error) = self.sync_collection(pause, name, false, false) {
                    log::warn!("app state {}: sent, but not read back: {error}", name.as_str());
                }
                return Ok(());
            }
            let code = collection.child("error").and_then(|error| error.attrs.text("code")).unwrap_or("none");
            log::warn!("app state {}: update refused with code {code}", name.as_str());
            if code != "409" || last_try {
                break;
            }
            let list = self.parse_patches(&answer)?;
            self.apply_patches(name, state, &list, false)?;
            if list.has_more {
                self.sync_collection(pause, name, false, false)?;
            }
        }
        Err(Error::UpdateRejected.into())
    }

    fn request_missing_keys(&self, mut ids: Vec<Vec<u8>>) {
        let known = self.store.with(|db| -> Result<()> {
            let mut missing = Vec::new();
            for id in ids.drain(..) {
                if db.app_state_key(&id)?.is_none() {
                    missing.push(id);
                }
            }
            ids = missing;
            Ok(())
        });
        if let Err(error) = known {
            log::warn!("failed to look for missing app state keys: {error}");
            return;
        }
        {
            let mut requested = lock(&self.appstate.requested_keys);
            requested.retain(|_, time| time.elapsed() < KEY_REQUEST_INTERVAL);
            ids.retain(|id| {
                let new = requested.len() < MAX_KEY_REQUESTS && !requested.contains_key(id);
                if new {
                    requested.insert(id.clone(), Instant::now());
                }
                new
            });
        }
        if ids.is_empty() {
            return;
        }
        log::info!("asking the phone for {} app state keys", ids.len());
        let key_ids = ids.iter().map(|id| AppStateSyncKeyId { key_id: Some(id.clone()), ..Default::default() });
        let request = AppStateSyncKeyRequest { key_ids: key_ids.collect(), ..Default::default() };
        let sent = self.send_peer_message(&protocol_message(
            ProtocolMessageType::APP_STATE_SYNC_KEY_REQUEST,
            ProtocolMessage { app_state_sync_key_request: Some(Box::new(request)), ..Default::default() },
        ));
        if let Err(error) = sent {
            log::warn!("failed to ask for app state keys: {error}");
            let mut requested = lock(&self.appstate.requested_keys);
            for id in &ids {
                requested.remove(id);
            }
        }
    }

    /// `false` when the connection fell before all collections of the notice were up to date.
    fn follow_notice(self: &Arc<Self>, node: &Node) -> bool {
        for collection in node.children_by_tag("collection") {
            let Some(name) = collection.attrs.text("name").and_then(Collection::from_name) else { continue };
            let version = collection.attrs.text("version").and_then(|version| version.parse::<u64>().ok());
            // Notices pile up while offline, and one fetch brings all of them.
            if let (Some(version), Ok(Some(current))) = (version, self.app_state_version(name))
                && current >= version
                && current > 0
            {
                continue;
            }
            match self.fetch_app_state(name, false, false) {
                Ok(()) => {}
                Err(error) if no_connection(&error) => return false,
                Err(error) => log::warn!("app state {}: {error}", name.as_str()),
            }
        }
        true
    }
}

/// One thread follows the notices, and acknowledges each one after its fetch.
pub(super) fn server_sync(client: &Arc<Client>, node: &Node) -> bool {
    let claimed = {
        let mut notices = lock(&client.appstate.notices);
        notices.push(node.clone());
        notices.claim()
    };
    if claimed {
        client.spawn("wa-appstate", |client| {
            loop {
                let next = lock(&client.appstate.notices).next();
                let Some(node) = next else { return };
                if client.follow_notice(&node) {
                    client.send_ack(&node, None);
                }
            }
        });
    }
    false
}

/// A connection that fell during the first sync left collections with no version, and nothing else
/// would fetch them until they change.
pub(super) fn finish_first_sync(client: &Arc<Client>) -> Result<()> {
    let missing = client.store.with(|db| -> Result<Vec<Collection>> {
        if db.latest_app_state_key_id()?.is_none() {
            return Ok(Vec::new());
        }
        let mut missing = Vec::new();
        for name in Collection::ALL {
            if db.app_state_version(name.as_str())?.is_none() {
                missing.push(name);
            }
        }
        Ok(missing)
    })?;
    for name in missing {
        match client.fetch_app_state(name, false, true) {
            Err(error) if no_connection(&error) => return Err(error),
            Err(error) => log::warn!("app state {}: {error}", name.as_str()),
            Ok(()) => {}
        }
    }
    Ok(())
}
