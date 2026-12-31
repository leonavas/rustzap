use data_encoding::BASE64;

use super::{Case, jid, run, same_node, unhex};
use crate::Config;
use crate::client::pair::{error_answer, sign_device, sign_pairing, success_answer, verify_account};
use crate::client::pair_code::{FinishRandom, Pending, encode_code, finish, hello, parse_phone, wrap_ephemeral};
use crate::client::payload::payload_for;
use crate::client::qr;
use crate::crypto::KeyPair;
use crate::net::Trust;
use crate::proto::adv::ADVSignedDeviceIdentity;
use crate::signal::Address;
use crate::socket::Endpoint;
use crate::store::Device;

fn config(case: &Case) -> Config {
    let version = case.input("os_version").as_array().expect("three numbers");
    Config {
        os_name: case.text("os_name").to_owned(),
        os_version: std::array::from_fn(|index| version[index].as_u64().unwrap_or(0) as u32),
        platform_type: case.input("platform_type").as_i64().unwrap_or(0) as i32,
        require_full_sync: case.input("require_full_sync").as_bool().unwrap_or(false),
        ..Config::new(Endpoint { host: String::new(), port: 0, trust: Trust::Only(Vec::new()), noise_root: [0; 32] })
    }
}

fn account(case: &Case) -> ADVSignedDeviceIdentity {
    ADVSignedDeviceIdentity {
        details: Some(case.bytes("details")),
        account_signature_key: Some(case.bytes("account_signature_key")),
        ..Default::default()
    }
}

fn check(case: &Case) -> Result<(), String> {
    let mut device = Device::generate();
    match case.op() {
        "client_payload_register" => {
            device.registration_id = case.input("registration_id").as_u64().unwrap_or(0) as u32;
            device.signed_prekey.id = case.input("signed_prekey_id").as_u64().unwrap_or(0) as u32;
            device.signed_prekey.signature = Some(case.array("signed_prekey_signature")?);
            device.identity_key = KeyPair::with_public(case.array("identity_public")?);
            device.signed_prekey.pair = KeyPair::with_public(case.array("signed_prekey_public")?);
            {
                let payload = payload_for(&device, &config(case), case.text("user_agent_os_version"));
                case.settle(payload, |data| case.expect_bytes("payload", &data))
            }
        }
        "client_payload_login" => {
            device.jid = Some(jid(case.input("jid")));
            {
                let payload = payload_for(&device, &config(case), case.text("user_agent_os_version"));
                case.settle(payload, |data| case.expect_bytes("payload", &data))
            }
        }
        "qr_data" => {
            device.noise_key = KeyPair::with_public(case.array("noise_public")?);
            device.identity_key = KeyPair::with_public(case.array("identity_public")?);
            device.adv_secret = case.array("adv_secret")?;
            case.expect("text", qr::qr_text(case.text("ref"), &device, case.text("client_type")))
        }
        "pair_success" => {
            let identity = KeyPair::from_private(case.array("identity_private")?);
            let secret = case.array("adv_secret")?;
            let result =
                sign_pairing(&case.bytes("device_identity"), &secret, &identity, &case.array("signature_random")?);
            if let Err(error) = &result {
                same_node(case.output("reply"), &error_answer(case.text("request_id"), error))?;
            }
            case.settle(result, |pairing| {
                let want = case.output("account");
                let same = |key: &str, got: &Option<Vec<u8>>| match got {
                    Some(got) if *got == unhex(&want[key]) => Ok(()),
                    _ => Err(format!("wrong {key}")),
                };
                same("details", &pairing.account.details)?;
                same("account_signature_key", &pairing.account.account_signature_key)?;
                same("account_signature", &pairing.account.account_signature)?;
                same("device_signature", &pairing.account.device_signature)?;
                let main = case.output("main_identity");
                if unhex(&main["key"]) != pairing.main_identity {
                    return Err("wrong main identity".to_owned());
                }
                let address = Address::from(&jid(case.input("lid")).to_non_ad());
                if main["address"] != address.as_str() {
                    return Err(format!("wrong address {address}"));
                }
                same_node(case.output("reply"), &success_answer(case.text("request_id"), &pairing))
            })
        }
        "adv_verify_account" => {
            let account =
                ADVSignedDeviceIdentity { account_signature: Some(case.bytes("account_signature")), ..account(case) };
            let hosted = case.input("hosted").as_bool().unwrap_or(false);
            let key = verify_account(&account, &case.array("identity_public")?, hosted);
            case.settle(key.ok_or("invalid"), |_| Ok(()))
        }
        "adv_sign_device" => {
            let identity = KeyPair::from_private(case.array("identity_private")?);
            case.expect_bytes("signature", &sign_device(&account(case), &identity, &case.array("random")?))
        }
        "phone_code_ephemeral" => {
            let key = KeyPair::from_random(case.array("private_random")?);
            let code = encode_code(case.array("code_random")?);
            case.expect_bytes("private", key.private())?;
            let wrapped = wrap_ephemeral(&code, key.public(), &case.array("salt")?, &case.array("iv")?);
            case.expect_bytes("wrapped_public", &wrapped)?;
            case.expect("code", code)
        }
        "phone_code_start" => case.settle(parse_phone(case.text("phone")), |jid| {
            let key = KeyPair::from_random(case.array("private_random")?);
            let code = encode_code(case.array("code_random")?);
            let wrapped = wrap_ephemeral(&code, key.public(), &case.array("salt")?, &case.array("iv")?);
            let push = case.input("show_push_notification").as_bool().unwrap_or(false);
            let node = hello(
                &jid,
                &wrapped,
                &case.array("noise_public")?,
                case.text("client_type"),
                case.text("display_name"),
                push,
            );
            same_node(case.output("node"), &node)?;
            case.expect("display_code", format!("{}-{}", &code[..4], &code[4..]))
        }),
        "phone_code_finish" => {
            let pending = Pending {
                jid: jid(case.input("jid")),
                ephemeral: KeyPair::from_private(case.array("ephemeral_private")?),
                code: case.text("code").to_owned(),
                reference: case.text("pairing_ref").as_bytes().to_vec(),
            };
            let random = FinishRandom {
                adv: case.array("adv_random")?,
                salt: case.array("bundle_salt")?,
                nonce: case.array("bundle_nonce")?,
            };
            let identity = KeyPair::from_private(case.array("identity_private")?);
            let notification = super::node(case.input("notification"));
            let result = match notification.child("link_code_companion_reg") {
                Some(registration) => finish(&identity, &pending, registration, &random),
                None => Err(crate::Error::MissingElement("link_code_companion_reg")),
            };
            case.settle(result, |(node, secret)| {
                case.expect_bytes("adv_secret", &secret)?;
                case.expect("adv_secret_base64", BASE64.encode(&secret))?;
                same_node(case.output("node"), &node)
            })
        }
        other => Err(format!("unknown operation {other}")),
    }
}

#[test]
fn pairing() {
    run("pairing", check);
}
