use std::io::{Cursor, Read};

use serde_json::Value;

use super::{Case, jid, node, run};
use crate::media::{
    Downloadable, FileRef, Keys, MediaConnection, MediaType, OpenError, Outgoing, Sealer, download_url,
    encrypt_receipt, headers, open, parse_retry, retry_key,
};
use crate::net::http::{Cancel, Method, Request, Url};
use crate::proto::encode;
use crate::proto::mms_retry::MediaRetryNotificationResultType;

const TYPES: [MediaType; 9] = [
    MediaType::Image,
    MediaType::Video,
    MediaType::Audio,
    MediaType::Document,
    MediaType::History,
    MediaType::AppState,
    MediaType::GroupHistory,
    MediaType::StickerPack,
    MediaType::LinkThumbnail,
];

fn media_type(case: &Case) -> MediaType {
    let info = case.text("info").as_bytes();
    TYPES.into_iter().find(|kind| kind.key_info() == info).expect("a known media type")
}

fn text(error: impl std::fmt::Display) -> String {
    error.to_string()
}

fn refused(error: OpenError) -> String {
    format!("{error:?}")
}

fn check_request(case: &Case, method: Method, url: &Url, sent: &[(&str, &str)]) -> Result<(), String> {
    let want = case.output("request");
    let value =
        |name: &str| sent.iter().find(|(key, _)| *key == name).map_or(Value::Null, |(_, value)| (*value).into());
    let name = match method {
        Method::Get => "GET",
        Method::Post => "POST",
        Method::Delete => "DELETE",
    };
    case.same(&want["method"], &name.into())?;
    case.same(&want["url"], &url.to_string().into())?;
    case.same(&want["origin"], &value("Origin"))?;
    case.same(&want["referer"], &value("Referer"))
}

fn connection(case: &Case) -> Result<MediaConnection, String> {
    MediaConnection::parse(&node(case.input("media_conn"))).map_err(text)
}

/// Downloads through a source that gives `step` bytes at a time.
fn decrypt(file: &FileRef<'_>, data: &[u8], step: usize) -> Result<Vec<u8>, String> {
    struct Slow<'a>(&'a [u8], usize);
    impl Read for Slow<'_> {
        fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
            let size = out.len().min(self.1);
            self.0.read(&mut out[..size])
        }
    }
    let mut out = Vec::new();
    let length = open(file, data.len() as u64, &mut Slow(data, step), &mut out).map_err(refused)?;
    assert_eq!(length, out.len() as u64);
    Ok(out)
}

fn check(case: &Case) -> Result<(), String> {
    let cancel = Cancel::new();
    match case.op() {
        "media_keys" => {
            let keys = Keys::new(&case.bytes("media_key"), media_type(case));
            case.expect_bytes("iv", &keys.iv())?;
            case.expect_bytes("cipher_key", &keys.cipher()[..])?;
            case.expect_bytes("mac_key", keys.mac())?;
            case.expect_bytes("ref_key", keys.reference())?;
            case.expect("mms_type", media_type(case).mms_type())
        }
        "media_encrypt" => {
            let (keys, plaintext) = (Keys::new(&case.bytes("media_key"), media_type(case)), case.bytes("plaintext"));
            let sealed = Sealer::new(&mut &plaintext[..], &keys, false, None).measure(|| Ok(())).map_err(text)?;
            let mut file = Vec::new();
            Sealer::new(&mut &plaintext[..], &keys, false, Some(sealed.file_enc_sha256))
                .read_to_end(&mut file)
                .map_err(text)?;
            case.expect_bytes("file", &file)?;
            case.expect_bytes("file_sha256", &sealed.file_sha256)?;
            case.expect_bytes("file_enc_sha256", &sealed.file_enc_sha256)?;
            assert_eq!(sealed.upload_length, file.len() as u64);
            case.expect("file_length", sealed.file_length)
        }
        "media_sidecar" => {
            let (keys, plaintext) = (Keys::new(&case.bytes("media_key"), media_type(case)), case.bytes("plaintext"));
            let sealed = Sealer::new(&mut &plaintext[..], &keys, true, None).measure(|| Ok(())).map_err(text)?;
            case.expect_bytes("sidecar", &sealed.sidecar.unwrap_or_default())
        }
        "media_decrypt" => {
            let (key, hash, enc_hash) =
                (case.bytes("media_key"), case.bytes("file_sha256"), case.bytes("file_enc_sha256"));
            let file = FileRef {
                media_type: media_type(case),
                direct_path: "/file",
                url: None,
                media_key: &key,
                sha256: Some(&hash),
                enc_sha256: &enc_hash,
                length: None,
            };
            let data = case.bytes("file");
            let one_by_one = decrypt(&file, &data, 1);
            let whole = decrypt(&file, &data, usize::MAX);
            assert_eq!(one_by_one, whole);
            case.settle(whole, |plaintext| case.expect_bytes("plaintext", &plaintext))
        }
        "media_upload" => {
            let (connection, plaintext) = (connection(case)?, case.bytes("plaintext"));
            let mut source = Cursor::new(&plaintext);
            let mut file =
                Outgoing::with_key(&mut source, media_type(case), case.array("media_key")?, &cancel).map_err(text)?;
            let request = |request: Request<'_>| {
                check_request(case, request.method, &request.url, request.headers).map_err(std::io::Error::other)?;
                let (length, body) = request.body.expect("an upload has a body");
                let mut data = Vec::new();
                body.read_to_end(&mut data)?;
                Ok((length, data))
            };
            let (length, body) =
                file.with_request(&connection.hosts[0], &connection.auth, None, request).map_err(text)?;
            case.same(&case.output("request")["body"], &data_encoding::HEXLOWER.encode(&body).into())?;
            case.same(&case.output("request")["content_length"], &length.into())?;
            let upload = file.complete(case.text("response").as_bytes()).map_err(text)?;
            case.expect("url", upload.url)?;
            case.expect("direct_path", upload.direct_path)?;
            case.expect("file_length", upload.file_length)?;
            case.expect_bytes("file_sha256", &upload.file_sha256)?;
            case.expect_bytes("file_enc_sha256", &upload.file_enc_sha256)?;
            case.expect_bytes("sidecar", &upload.streaming_sidecar.unwrap_or_default())
        }
        "media_download" => {
            let connection = connection(case)?;
            let (key, hash, enc_hash) =
                (case.bytes("media_key"), case.bytes("file_sha256"), case.bytes("file_enc_sha256"));
            let file = FileRef {
                media_type: media_type(case),
                direct_path: case.text("direct_path"),
                url: None,
                media_key: &key,
                sha256: Some(&hash),
                enc_sha256: &enc_hash,
                length: None,
            };
            case.settle(download_url(&connection.hosts[0], &file), |url| {
                check_request(case, Method::Get, &url, &headers(None))?;
                let file = file.file_ref().ok_or("incomplete file")?;
                case.expect_bytes("plaintext", &decrypt(&file, &case.bytes("response"), usize::MAX)?)
            })
        }
        other => Err(format!("unknown operation {other}")),
    }
}

#[test]
fn media() {
    run("media", check);
}

fn check_retry(case: &Case) -> Result<(), String> {
    let media_key = || case.bytes("media_key");
    match case.op() {
        "media_retry_key" => case.expect_bytes("key", &retry_key(&media_key())),
        "media_retry_receipt" => {
            let sealed = encrypt_receipt(case.text("id"), &media_key(), case.array("iv")?);
            case.settle(sealed, |ciphertext| case.expect_bytes("ciphertext", &ciphertext))
        }
        "media_retry_notification" => {
            let retry = parse_retry(&node(case.input("node")));
            let opened = retry.and_then(|retry| Ok((retry.decrypt(&media_key())?, retry)));
            case.settle(opened, |(notification, retry)| {
                assert_eq!(retry.chat, jid(case.output("chat")));
                assert_eq!(retry.sender, Some(jid(case.output("sender"))));
                case.expect("from_me", retry.is_from_me)?;
                case.expect("timestamp", retry.timestamp)?;
                case.expect("id", retry.message_id)?;
                case.expect_bytes("notification", &encode(&notification))?;
                let result = match notification.result {
                    Some(MediaRetryNotificationResultType::SUCCESS) => "SUCCESS",
                    Some(MediaRetryNotificationResultType::NOT_FOUND) => "NOT_FOUND",
                    Some(MediaRetryNotificationResultType::DECRYPTION_ERROR) => "DECRYPTION_ERROR",
                    _ => "GENERAL_ERROR",
                };
                case.expect("result", result)?;
                case.expect("direct_path", notification.direct_path.unwrap_or_default())
            })
        }
        _ => Ok(()),
    }
}

/// The cases of this module are in the file of `message`.
#[test]
fn media_retry() {
    let mut count = 0;
    run("message", |case| {
        count += u32::from(case.op().starts_with("media_retry"));
        check_retry(case)
    });
    assert!(count > 0);
}
