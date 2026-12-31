use serde_json::Value;

use super::{Case, jid, node, run, same_node};
use crate::binary::{Jid, marshal, unmarshal, unpack};
use crate::signal::Address;

fn check(case: &Case) -> Result<(), String> {
    match case.op() {
        "node_encode" => case.settle(marshal(&node(case.input("node"))), |data| case.expect_bytes("bytes", &data)),
        "node_decode" => {
            let data = case.bytes("bytes");
            case.settle(unmarshal(&data), |got| same_node(case.output("node"), &got))
        }
        "frame_unpack" => {
            let frame = case.bytes("frame");
            case.settle(unpack(&frame), |data| case.expect_bytes("bytes", &data))
        }
        "jid_string" => {
            let jid = jid(case.input("jid"));
            case.expect("string", jid.to_string())?;
            case.expect("ad_string", jid.ad_string())?;
            case.expect("non_ad", jid.to_non_ad().to_string())?;
            case.expect("signal_address", Address::from(&jid).to_string())?;
            case.expect("is_bot", jid.is_bot())?;
            case.expect("is_broadcast_list", jid.is_broadcast_list())
        }
        "jid_parse" => case.settle(case.text("string").parse::<Jid>(), |got| {
            if got != jid(case.output("jid")) {
                return Err(format!("got {got:?}"));
            }
            case.expect("string", Value::from(got.to_string()))
        }),
        other => Err(format!("unknown operation {other}")),
    }
}

#[test]
fn binary() {
    run("binary", check);
}

#[test]
fn binary_large() {
    run("binary_large", check);
}
