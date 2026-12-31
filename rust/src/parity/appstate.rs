use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use data_encoding::HEXLOWER;
use ring::hmac;
use serde_json::{Value, json};

use super::{Case, jid, node, run, unhex};
use crate::Result as AnyResult;
use crate::appstate::codec::{Decoded, Decoder, Outcome, PatchList, Source, encode_patch};
use crate::appstate::hash::{HashState, Keys, LtSum, content_mac, expand, index_mac, snapshot_mac};
use crate::appstate::{Change, Collection, Error, LastMessage, MessageRef, Operation, Patch, recovery};
use crate::proto::server_sync::{SyncdMutations, SyncdPatch};
use crate::proto::{decode, encode};

#[derive(Default)]
struct Memory {
    keys: HashMap<Vec<u8>, Vec<u8>>,
    macs: BTreeMap<[u8; 32], [u8; 32]>,
}

impl Source for Memory {
    fn keys(&self, id: &[u8]) -> AnyResult<Arc<Keys>> {
        Ok(Arc::new(Keys::expand(self.keys.get(id).ok_or(Error::KeyNotFound)?)))
    }

    fn value_mac(&self, index_mac: &[u8; 32]) -> AnyResult<Option<[u8; 32]>> {
        Ok(self.macs.get(index_mac).copied())
    }
}

fn fixed<const N: usize>(value: &Value) -> [u8; N] {
    unhex(value).try_into().expect("a value of fixed length")
}

fn list(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

fn hex(data: &[u8]) -> String {
    HEXLOWER.encode(data)
}

fn memory(case: &Case) -> Memory {
    let mut memory = Memory::default();
    for key in list(case.input("keys")) {
        memory.keys.insert(unhex(&key["id"]), unhex(&key["data"]));
    }
    if case.input("key_data").is_string() {
        memory.keys.insert(case.bytes("key_id"), case.bytes("key_data"));
    }
    for pair in list(case.input("stored_macs")) {
        memory.macs.insert(fixed(&pair[0]), fixed(&pair[1]));
    }
    memory
}

fn state(value: &Value) -> HashState {
    HashState { version: value["version"].as_u64().unwrap_or(0), hash: fixed(&value["hash"]) }
}

fn mutations(decoded: &[Decoded<'_>]) -> Value {
    let one = |mutation: &Decoded<'_>| {
        json!({
            "operation": if mutation.operation == Operation::Set { "SET" } else { "REMOVE" },
            "index": mutation.index,
            "version": mutation.version,
            "value": hex(&encode(&*mutation.value)),
            "key_id": hex(mutation.key_id),
            "index_mac": hex(&mutation.index_mac),
            "value_mac": hex(&mutation.value_mac),
            "patch_version": mutation.patch_version,
        })
    };
    decoded.iter().map(one).collect()
}

fn settled(outcome: Outcome<'_>) -> AnyResult<Outcome<'_>> {
    match outcome.error {
        Some(error) => Err(error),
        None => Ok(Outcome { error: None, ..outcome }),
    }
}

fn check_decode(case: &Case) -> Result<(), String> {
    let mut memory = memory(case);
    let patches: Vec<Vec<u8>> = list(case.input("patches")).iter().map(unhex).collect();
    let snapshot = case.input("snapshot");
    let patches = PatchList {
        name: case.text("name"),
        has_more: false,
        snapshot: snapshot.is_string().then(|| unhex(snapshot)),
        patches: patches.iter().map(|patch| (&patch[..], None)).collect(),
    };
    let before = memory.macs.clone();
    let mut decoder = Decoder::new(&memory);
    decoder.trust_macs = case.input("validate_macs") == false;
    let outcome = decoder.decode(&patches, state(case.input("state")));
    case.settle(settled(outcome), |outcome| {
        case.expect("mutations", mutations(&outcome.mutations))?;
        let got = json!({"version": outcome.state.version, "hash": hex(&outcome.state.hash)});
        case.expect("state", got)?;
        for (index, touched) in &outcome.touched {
            if touched.was_stored != before.contains_key(index) {
                return Err("wrong record of what was stored".to_owned());
            }
            match touched.now {
                Some(mac) => memory.macs.insert(*index, mac),
                None => memory.macs.remove(index),
            };
        }
        case.expect("stored_macs", memory.macs.iter().map(|(a, b)| json!([hex(a), hex(b)])).collect::<Vec<_>>())
    })
}

fn built(case: &Case) -> Result<Patch, String> {
    let on = |key| case.input(key).as_bool().unwrap_or_default();
    let chat = || jid(case.input("target"));
    let last = || LastMessage {
        timestamp: case.input("last_timestamp").as_i64().unwrap_or(0),
        key: case.input("last_key").is_string().then(|| decode(&case.bytes("last_key")).expect("a message key")),
    };
    Ok(match case.text("builder") {
        "mute_forever" | "mute_until" | "unmute" => {
            Patch::mute(&chat(), on("mute"), case.input("end_timestamp").as_i64())
        }
        "pin" | "unpin" => Patch::pin(&chat(), on("pin")),
        "archive" | "unarchive" => Patch::archive(&chat(), on("archive"), last()),
        "mark_read" | "mark_unread" => Patch::mark_chat_as_read(&chat(), on("read"), last()),
        "star" | "star_own_dm" => {
            let message = MessageRef {
                id: case.text("message_id").to_owned(),
                is_from_me: on("from_me"),
                sender: Some(jid(case.input("sender"))),
            };
            Patch::star(&chat(), &[message], on("starred"))
        }
        "label_chat" => Patch::label_chat(&chat(), case.text("label_id"), on("labeled")),
        "label_message" => Patch::label_message(&chat(), case.text("label_id"), case.text("message_id"), on("labeled")),
        "label_edit" | "label_id_escaped" => {
            let color = case.input("color").as_i64().unwrap_or(0) as i32;
            Patch::label_edit(case.text("label_id"), case.text("name"), color, on("deleted"))
        }
        "push_name" => Patch::push_name(case.text("push_name")),
        "delete_chat" => Patch::delete_chat(&chat(), last(), on("delete_media")),
        other => return Err(format!("unknown builder {other}")),
    })
}

fn check_encode(case: &Case) -> Result<(), String> {
    let changes = list(case.input("mutations")).iter().map(|change| Change {
        index: list(&change["index"]).iter().map(|item| item.as_str().unwrap_or_default().to_owned()).collect(),
        version: change["version"].as_i64().unwrap_or(0) as i32,
        value: decode(&unhex(&change["value"])).expect("a sync action"),
    });
    let collection = Collection::from_name(case.text("type")).ok_or("unknown collection")?;
    let patch = Patch { collection, changes: changes.collect() };
    let mut ivs = list(case.input("ivs")).iter();
    let patch = encode_patch(
        &patch,
        case.input("timestamp_ms").as_i64().unwrap_or(0),
        &case.bytes("key_id"),
        &state(case.input("state")),
        &memory(case),
        || fixed(ivs.next().expect("one IV for each mutation")),
    );
    case.settle(patch, |patch| case.expect_bytes("patch", &patch))
}

fn check_parse(case: &Case) -> Result<(), String> {
    let node = node(case.input("node"));
    let parsed = PatchList::parse(&node, |blob| {
        let path = blob.direct_path.clone().unwrap_or_default();
        let found = case.input("external").get(&path).map(unhex);
        found.ok_or(crate::Error::NotConnected)
    });
    case.settle(parsed, |parsed| {
        case.expect("name", parsed.name)?;
        case.expect("has_more_patches", parsed.has_more)?;
        case.expect("snapshot", parsed.snapshot.as_deref().map(hex))?;
        // Go puts the mutations of a blob apart in the patch; here they stay in the blob.
        let whole = parsed.patches.iter().map(|(patch, external)| {
            let mut patch: SyncdPatch = decode(patch).expect("a patch");
            if let Some(external) = external {
                patch.mutations = decode::<SyncdMutations>(external).expect("mutations").mutations;
            }
            hex(&encode(&patch))
        });
        case.expect("patches", whole.collect::<Vec<_>>())
    })
}

fn check_recovery(case: &Case) -> Result<(), String> {
    let memory = memory(case);
    let compressed = case.input("compressed").as_bool().unwrap_or_default();
    let mut parsed = match recovery::parse(&case.bytes("data"), compressed) {
        Ok(parsed) => parsed,
        Err(error) => return case.settle(Err::<(), _>(error), |()| Ok(())),
    };
    let name = parsed.collection_name.clone().unwrap_or_default();
    case.settle(recovery::apply(&mut parsed, &memory), |outcome| {
        case.expect("name", name)?;
        case.expect("version", outcome.state.version)?;
        case.expect_bytes("hash", &outcome.state.hash)?;
        case.expect("mutations", mutations(&outcome.mutations))
    })
}

fn check(case: &Case) -> Result<(), String> {
    let key = |name| hmac::Key::new(hmac::HMAC_SHA256, &case.bytes(name));
    match case.op() {
        "app_state_expand_keys" => {
            let raw = expand(&case.bytes("key_data"));
            ["index", "value_encryption", "value_mac", "snapshot_mac", "patch_mac"]
                .iter()
                .zip(raw.chunks(32))
                .try_for_each(|(name, part)| case.expect_bytes(name, part))
        }
        "lthash" => {
            let mut sum = LtSum::new(&fixed(case.input("base")));
            list(case.input("subtract")).iter().for_each(|mac| sum.subtract(&fixed(mac)));
            list(case.input("add")).iter().for_each(|mac| sum.add(&fixed(mac)));
            case.expect_bytes("hash", &sum.hash())
        }
        "app_state_value_mac" => {
            let operation = if case.text("operation") == "SET" { Operation::Set } else { Operation::Remove };
            let key = hmac::Key::new(hmac::HMAC_SHA512, &case.bytes("value_mac_key"));
            case.expect_bytes("mac", &content_mac(&key, operation, &case.bytes("content"), &case.bytes("key_id")))
        }
        "app_state_snapshot_mac" => {
            let mac = snapshot_mac(&key("snapshot_mac_key"), &state(case.input("state")), case.text("name"));
            case.expect_bytes("mac", &mac)
        }
        "app_state_index_mac" => case.expect_bytes("mac", &index_mac(&key("index_key"), &case.bytes("index"))),
        "app_state_build" => {
            let patch = built(case)?;
            case.expect("type", patch.collection.as_str())?;
            let one = |change: &Change| json!({"index": change.index, "version": change.version, "value": hex(&encode(&change.value))});
            case.expect("mutations", patch.changes.iter().map(one).collect::<Vec<_>>())
        }
        "app_state_encode" => check_encode(case),
        "app_state_decode" => check_decode(case),
        "app_state_parse" => check_parse(case),
        "app_state_recovery" => check_recovery(case),
        other => Err(format!("unknown operation {other}")),
    }
}

#[test]
fn appstate() {
    run("appstate", check);
}
