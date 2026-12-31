use std::collections::HashMap;
use std::path::PathBuf;

use data_encoding::HEXLOWER;
use serde_json::Value;

use super::{Case, run, unhex};
use crate::binary::{Jid, Server};
use crate::crypto::{KeyPair, PreKey};
use crate::signal::{self, Address, Ciphertext, LocalKeys, NewIdentity, PreKeyBundle, group};
use crate::store::{Db, Store};

struct Party {
    store: Store,
    path: PathBuf,
    address: Address,
    identity: KeyPair,
    signed_prekey: PreKey,
    registration_id: u32,
}

impl Drop for Party {
    fn drop(&mut self) {
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", self.path.display()));
        }
    }
}

fn array<const N: usize>(value: &Value) -> [u8; N] {
    unhex(value).try_into().unwrap_or_else(|_| panic!("wrong length of {value}"))
}

fn number(value: &Value) -> u32 {
    value.as_u64().unwrap_or_else(|| panic!("no number in {value}")) as u32
}

/// The fresh key of a step; one that the vector never shows can be any.
fn key(value: &Value) -> KeyPair {
    if value.is_null() { KeyPair::generate() } else { KeyPair::from_private(array(value)) }
}

fn party(name: &str, data: &Value) -> Party {
    let path = std::env::temp_dir().join(format!("rustzap-signal-{}-{name}.db", std::process::id()));
    let store = Store::open(&path).expect("a store in the temporary folder");
    let (user, device) = data["address"].as_str().and_then(|text| text.split_once("_1:")).expect("a LID address");
    let jid = Jid::new(user, Server::Lid).with_device(device.parse().expect("a device number"));
    let one_time = data["one_time_prekeys"].as_array().expect("a list");
    let signed = &data["signed_prekey"];
    store
        .transaction(|db| {
            one_time.iter().try_for_each(|entry| db.put_prekey(number(&entry["id"]), &array(&entry["private"])))
        })
        .expect("the prekeys are stored");
    Party {
        store,
        path,
        address: Address::from(&jid),
        identity: key(&data["identity_private"]),
        signed_prekey: PreKey {
            id: number(&signed["id"]),
            pair: key(&signed["private"]),
            signature: Some(array(&signed["signature"])),
        },
        registration_id: number(&data["registration_id"]),
    }
}

fn message(message: Ciphertext) -> Value {
    let (kind, data) = match message {
        Ciphertext::PreKey(data) => ("pkmsg", data),
        Ciphertext::Message(data) => ("msg", data),
    };
    serde_json::json!({"ciphertext": HEXLOWER.encode(&data), "type": kind})
}

fn bundle(step: &Value) -> Result<PreKeyBundle, crate::Error> {
    Ok(PreKeyBundle {
        registration_id: number(&step["registration_id"]),
        identity_key: array(&step["identity_public"]),
        signed_prekey_id: number(&step["signed_prekey_id"]),
        signed_prekey: array(&step["signed_prekey_public"]),
        signed_prekey_signature: array(&step["signed_prekey_signature"]),
        prekey: step
            .get("prekey_public")
            .filter(|public| !public.is_null())
            .map(|public| (number(&step["prekey_id"]), array(public))),
    })
}

fn act(db: Db<'_>, own: &Party, peer: Option<&Party>, step: &Value) -> Result<Value, crate::Error> {
    let local = || LocalKeys {
        identity: &own.identity,
        signed_prekey: &own.signed_prekey,
        registration_id: own.registration_id,
    };
    let peer = || &peer.expect("the step names a peer").address;
    let group = || step["group"].as_str().expect("a group").parse::<Jid>().expect("a group JID");
    let ratchet = || key(&step["new_ratchet_private"]);
    let text = |data: Vec<u8>| serde_json::json!({"plaintext": HEXLOWER.encode(&data)});
    let empty = || Value::Object(Default::default());
    Ok(match step["do"].as_str().unwrap_or_default() {
        "process_bundle" => {
            let mut keys = [key(&step["new_base_private"]), ratchet()].into_iter();
            signal::process_bundle_with(db, local(), peer(), &bundle(step)?, NewIdentity::Refuse, || {
                keys.next().expect("two keys")
            })?;
            empty()
        }
        "encrypt" => message(signal::encrypt(db, local(), peer(), &unhex(&step["plaintext"]))?),
        "advance" => {
            for _ in 0..number(&step["count"]) {
                signal::encrypt(db, local(), peer(), &[])?;
            }
            empty()
        }
        "decrypt" => {
            let data = unhex(&step["ciphertext"]);
            text(match step["type"].as_str() {
                Some("pkmsg") => {
                    signal::decrypt_prekey_with(db, local(), peer(), &data, NewIdentity::Refuse, ratchet)?.0
                }
                _ => signal::decrypt_message_with(db, local(), peer(), &data, ratchet)?,
            })
        }
        "store_identity" => {
            db.put_identity(peer().as_str(), &array(&step["identity_public"]))?;
            empty()
        }
        "create_sender_key" => {
            let created = group::create(db, &group(), &own.address, || group::NewKey {
                key_id: number(&step["new_key_id"]),
                chain_key: array(&step["new_chain_key"]),
                signing: key(&step["new_signing_private"]),
            })?;
            serde_json::json!({"distribution": HEXLOWER.encode(&created)})
        }
        "process_sender_key" => {
            signal::process_sender_key_distribution(db, &group(), peer(), &unhex(&step["distribution"]))?;
            empty()
        }
        "forget_sender_key" => {
            db.delete_sender_keys(&[own.address.to_string()])?;
            empty()
        }
        "encrypt_group" => {
            let nonce = if step["signature_random"].is_null() { [0; 64] } else { array(&step["signature_random"]) };
            let data = group::encrypt(db, &group(), &own.address, &unhex(&step["plaintext"]), &nonce)?;
            serde_json::json!({"ciphertext": HEXLOWER.encode(&data)})
        }
        "advance_group" => {
            for _ in 0..number(&step["count"]) {
                signal::group_encrypt(db, &group(), &own.address, &[])?;
            }
            empty()
        }
        "decrypt_group" => text(signal::group_decrypt(db, &group(), peer(), &unhex(&step["ciphertext"]))?),
        other => panic!("unknown step {other}"),
    })
}

fn check(case: &Case) -> Result<(), String> {
    let parties: HashMap<&str, Party> = case
        .input("parties")
        .as_object()
        .into_iter()
        .flatten()
        .map(|(name, data)| (&**name, party(&format!("{}-{name}", case.name().replace('/', "-")), data)))
        .collect();
    let steps = case.input("steps").as_array().ok_or("no steps")?;
    let wanted = case.output("steps").as_array().ok_or("no steps")?;
    assert_eq!(steps.len(), wanted.len());
    for (at, (step, want)) in steps.iter().zip(wanted).enumerate() {
        let get = |key: &str| step[key].as_str().and_then(|name| parties.get(name));
        let own = get("by").ok_or("no party")?;
        let got = own.store.transaction(|db| act(db, own, get("peer").or(get("sender")), step));
        let name = step["do"].as_str().unwrap_or_default();
        match (got, want.get("err")) {
            (Ok(_), Some(error)) => return Err(format!("step {at} {name}: accepted, Go says {error}")),
            (Err(error), None) => return Err(format!("step {at} {name}: refused: {error}")),
            (Err(_), Some(_)) => {}
            (Ok(got), None) => {
                for (key, got) in got.as_object().into_iter().flatten() {
                    if want[key] != *got {
                        return Err(format!("step {at} {name}: want {key} {} got {got}", want[key]));
                    }
                }
            }
        }
    }
    Ok(())
}

#[test]
fn signal() {
    run("signal", check);
}

#[test]
fn signal_group() {
    run("signal_group", check);
}
