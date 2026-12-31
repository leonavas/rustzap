use serde_json::Value;

use super::{Case, run, unhex};
use crate::crypto::KeyPair;
use crate::proto::encode;
use crate::socket::{FrameBuffer, ReadCipher, answer_server, client_hello, verify_certificate};
use crate::store::now;

fn framed(prefix: &[u8], data: &[u8]) -> Vec<u8> {
    [prefix, &(data.len() as u32).to_be_bytes()[1..], data].concat()
}

fn check(case: &Case) -> Result<(), String> {
    match case.op() {
        "noise_handshake" => {
            let ephemeral = KeyPair::from_private(case.array("client_ephemeral_private")?);
            let noise_key = KeyPair::from_private(case.array("client_static_private")?);
            let mut hello = case.bytes("server_hello");
            // The vector has the frame's length in front when it is a whole frame.
            if hello.len() > 3 && hello[..3] == ((hello.len() - 3) as u32).to_be_bytes()[1..] {
                hello.drain(..3);
            }
            let root = case.array("certificate_root_public")?;
            let result =
                answer_server(&noise_key, &ephemeral, &case.bytes("client_payload"), &hello, &root, now() as u64);
            case.settle(result, |(finish, write, read)| {
                let header = case.bytes("header");
                case.expect_bytes("client_hello_frame", &framed(&header, &encode(&client_hello(&ephemeral))))?;
                case.expect_bytes("client_finish_frame", &framed(&[], &encode(&finish)))?;
                case.expect_bytes("write_key", &write)?;
                case.expect_bytes("read_key", &read)
            })
        }
        "certificate_verify" => {
            let static_key = case.array("server_static")?;
            let result =
                verify_certificate(&case.bytes("certificate"), &static_key, &case.array("root_public")?, now() as u64);
            case.settle(result, |()| Ok(()))
        }
        "noise_frames" => {
            let counter = case.input("counter").as_u64().unwrap_or(0) as u32;
            let mut cipher = ReadCipher::new(&case.array("key")?, counter);
            let frames = case.input("frames").as_array().ok_or("no frames")?;
            let plaintexts: Vec<Value> = frames
                .iter()
                .map(|frame| match cipher.open(&mut unhex(frame)) {
                    Ok(data) => Value::from(data_encoding::HEXLOWER.encode(data)),
                    Err(_) => Value::Null,
                })
                .collect();
            case.expect("plaintexts", plaintexts)
        }
        "frame_split" => {
            let mut buffer = FrameBuffer::default();
            let mut frames = Vec::new();
            for chunk in case.input("chunks").as_array().ok_or("no chunks")? {
                buffer.data.extend(unhex(chunk));
                while let Some(frame) = buffer.next() {
                    frames.push(data_encoding::HEXLOWER.encode(frame));
                }
            }
            case.expect("frames", frames)
        }
        other => Err(format!("unknown operation {other}")),
    }
}

#[test]
fn noise() {
    run("noise", check);
}
