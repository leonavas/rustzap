use std::sync::Arc;

use serde_json::Value;

use super::{Case, jid, run, unhex};
use crate::binary::{Jid, Server};
use crate::crypto::Gcm;
use crate::message::padding::{pad, unpad};
use crate::message::secret::{UseCase, bot_key, secret_key};
use crate::message::{Message, hash_poll_options, participant_hash, reporting};
use crate::net::Trust;
use crate::proto::{decode, e2e, encode};
use crate::socket::Endpoint;
use crate::store::{MessageSecret, Store};
use crate::types::{EditAttribute, MessageInfo, MessageSource};
use crate::{Client, Config, Result};

fn use_case(case: &Case) -> UseCase {
    const ALL: [UseCase; 10] = [
        UseCase::PollVote,
        UseCase::Reaction,
        UseCase::Comment,
        UseCase::ReportToken,
        UseCase::EventResponse,
        UseCase::EventEdit,
        UseCase::MessageEdit,
        UseCase::PollEdit,
        UseCase::PollAddOption,
        UseCase::BotReply,
    ];
    let name = case.text("use_case");
    ALL.into_iter().find(|use_case| use_case.as_str() == name).expect("a known use")
}

fn key(case: &Case) -> ([u8; 32], Vec<u8>) {
    let (modification, original) = (jid(case.input("modification_sender")), jid(case.input("original_sender")));
    secret_key(use_case(case), &modification, case.text("original_id"), &original, &case.bytes("secret"))
}

fn received(case: &Case) -> Message {
    let info = MessageInfo {
        source: MessageSource::new(jid(case.input("chat")), jid(case.input("sender")), false),
        id: "3EB0FFFFFFFFFFFFFFFF".to_owned(),
        kind: String::new(),
        push_name: String::new(),
        timestamp: 1_700_000_000,
        category: String::new(),
        multicast: false,
        media_type: String::new(),
        edit: EditAttribute::None,
        bot: None,
        meta: None,
        verified_name: None,
        device_sent: None,
    };
    Message {
        info,
        message: decode(&case.bytes("message")).expect("a valid message"),
        raw: Vec::new(),
        is_ephemeral: false,
        is_view_once: false,
        is_document_with_caption: false,
        is_edit: false,
        is_bot_invoke: false,
        is_group_mentioned: false,
        unavailable_request_id: None,
        retry_count: 0,
    }
}

fn open(client: &Arc<Client>, message: &Message) -> Result<Vec<u8>> {
    let content = &message.message;
    if content.poll_update_message.is_some() {
        client.decrypt_poll_vote(message).map(|vote| encode(&vote))
    } else if content.enc_reaction_message.is_some() {
        client.decrypt_reaction(message).map(|reaction| encode(&reaction))
    } else if content.enc_comment_message.is_some() {
        client.decrypt_comment(message).map(|comment| encode(&comment))
    } else {
        client.decrypt_secret_message(message).map(|message| encode(&message))
    }
}

fn with_store<T>(name: &str, run: impl FnOnce(Store) -> T) -> T {
    let folder =
        std::env::temp_dir().join(format!("rustzap-message-{}-{}", std::process::id(), name.replace('/', "-")));
    std::fs::create_dir_all(&folder).expect("a temporary folder");
    let result = run(Store::open(&folder.join("store.db")).expect("a store in the temporary folder"));
    let _ = std::fs::remove_dir_all(folder);
    result
}

fn check(case: &Case) -> Result<(), String> {
    match case.op() {
        "message_pad" => {
            let mut data = case.bytes("plaintext");
            pad(&mut data, case.bytes("random")[0]);
            case.expect_bytes("padded", &data)
        }
        "message_unpad" => {
            let mut data = case.bytes("padded");
            let result = unpad(&mut data, case.input("version").as_i64().expect("a version"));
            case.settle(result, |()| case.expect_bytes("plaintext", &data))
        }
        "participant_hash" => {
            let participants: Vec<Jid> = case.input("participants").as_array().into_iter().flatten().map(jid).collect();
            case.expect("hash", participant_hash(&participants))
        }
        "msg_secret_key" => {
            let (key, associated) = key(case);
            case.expect_bytes("key", &key)?;
            case.expect_bytes("aad", &associated)
        }
        "bot_secret_key" => case.expect_bytes("key", &bot_key(&case.bytes("secret"))),
        "poll_option_hashes" => {
            let options: Vec<&str> =
                case.input("options").as_array().into_iter().flatten().filter_map(Value::as_str).collect();
            let hashes: Vec<String> =
                hash_poll_options(&options).iter().map(|hash| data_encoding::HEXLOWER.encode(hash)).collect();
            case.expect("hashes", hashes)
        }
        "msg_secret_encrypt" => {
            let (key, associated) = key(case);
            let sealed = Gcm::new(&key).seal(case.array("iv")?, &associated, &case.bytes("plaintext"));
            case.settle(sealed, |ciphertext| case.expect_bytes("ciphertext", &ciphertext))
        }
        "msg_secret_decrypt" => with_store(case.name(), |store| {
            let endpoint =
                Endpoint { host: String::new(), port: 0, trust: Trust::Only(Vec::new()), noise_root: [0; 32] };
            let client = Client::new(store, Config::new(endpoint)).expect("a thread");
            for stored in case.input("stored_secrets").as_array().into_iter().flatten() {
                let (asked, sender) = (jid(&stored["lookup_sender"]), jid(&stored["stored_sender"]));
                let saved = client.store.transaction(|db| {
                    if asked.server == Server::User && sender.server == Server::Lid {
                        db.put_lid_mapping(&sender, &asked)?;
                    } else if asked.server == Server::Lid && sender.server == Server::User {
                        db.put_lid_mapping(&asked, &sender)?;
                    }
                    db.put_message_secret(&MessageSecret {
                        chat: jid(&stored["chat"]),
                        sender,
                        id: stored["id"].as_str().unwrap_or_default().to_owned(),
                        secret: unhex(&stored["secret"]),
                    })
                });
                saved.map_err(|error| error.to_string())?;
            }
            case.settle(open(&client, &received(case)), |plaintext| case.expect_bytes("plaintext", &plaintext))
        }),
        "reporting_token" => {
            let data = case.bytes("message");
            let message: e2e::Message = decode(&data).map_err(|error| error.to_string())?;
            case.expect("included", reporting::is_reportable(&message))?;
            case.expect_bytes("content", &reporting::content(&data).map_err(|error| error.to_string())?)?;
            let (sender, remote) = (jid(case.input("sender")), jid(case.input("remote")));
            let token = reporting::token(&data, &case.bytes("secret"), &sender, &remote, case.text("id"));
            case.settle(token, |token| case.expect_bytes("token", &token))
        }
        "reporting_content" => {
            case.settle(reporting::content(&case.bytes("message")), |content| case.expect_bytes("content", &content))
        }
        op if op.starts_with("media_retry") => Ok(()),
        other => Err(format!("unknown operation {other}")),
    }
}

/// `media` checks the cases of its retry receipts.
#[test]
fn message() {
    run("message", check);
}
