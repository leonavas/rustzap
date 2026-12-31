// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

//! Upload, download and media retry. Translated from whatsmeow `download*.go`, `upload.go`,
//! `mediaconn.go` and `mediaretry.go` (MPL-2.0). The HTTP client is in `net::http`.

mod cipher;
mod download;
mod error;
mod events;
mod hosts;
mod http;
mod retry;
mod upload;

pub use cipher::{OpenError, open};
pub use download::PartFile;
pub use error::Error;
pub use events::{Event, MediaRetry};
pub use hosts::MediaConnection;
pub use http::{Sink, Transfer};
pub use upload::{Outgoing, Source, Upload};
#[cfg(test)]
pub(crate) use {
    cipher::{Keys, Sealer},
    http::{download_url, headers},
    retry::{encrypt_receipt, parse_retry, retry_key},
};

use std::sync::{Arc, Mutex, OnceLock};

use crate::Client;
use crate::client::Module;
use crate::net;
use crate::proto::e2e::{
    AudioMessage, DocumentMessage, ExtendedTextMessage, HistorySyncNotification, ImageMessage, StickerMessage,
    VideoMessage,
};
use crate::proto::server_sync::ExternalBlobReference;

pub const MODULE: Module = Module {
    name: "media",
    nodes: &[],
    notifications: &[("mediaretry", retry::handle_retry)],
    before_active: None,
    on_connected: None,
    on_disconnected: None,
};

#[derive(Default)]
pub struct State {
    http: OnceLock<net::http::Client>,
    connection: Mutex<Option<Arc<MediaConnection>>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaType {
    Image,
    Video,
    Audio,
    Document,
    History,
    AppState,
    GroupHistory,
    StickerPack,
    LinkThumbnail,
}

impl MediaType {
    /// The HKDF info that expands the media key.
    pub fn key_info(self) -> &'static [u8] {
        match self {
            Self::Image => b"WhatsApp Image Keys",
            Self::Video => b"WhatsApp Video Keys",
            Self::Audio => b"WhatsApp Audio Keys",
            Self::Document => b"WhatsApp Document Keys",
            Self::History => b"WhatsApp History Keys",
            Self::AppState => b"WhatsApp App State Keys",
            Self::GroupHistory => b"Group History",
            Self::StickerPack => b"WhatsApp Sticker Pack Keys",
            Self::LinkThumbnail => b"WhatsApp Link Thumbnail Keys",
        }
    }

    /// `mms-type` in the download URL, and the last part of the upload path.
    pub fn mms_type(self) -> &'static str {
        match self {
            Self::Image => "image",
            Self::Video => "video",
            Self::Audio => "audio",
            Self::Document => "document",
            Self::History => "md-msg-hist",
            Self::AppState => "md-app-state",
            Self::GroupHistory => "group-history",
            Self::StickerPack => "sticker-pack",
            Self::LinkThumbnail => "thumbnail-link",
        }
    }
}

/// Where a file is and how to check it. `length` is that of the plaintext, as the sender declared it.
/// `enc_sha256` is empty, or equal to `sha256`, for the few files that are not encrypted.
#[derive(Clone, Copy)]
pub struct FileRef<'a> {
    pub media_type: MediaType,
    pub direct_path: &'a str,
    pub url: Option<&'a str>,
    pub media_key: &'a [u8],
    pub sha256: Option<&'a [u8]>,
    pub enc_sha256: &'a [u8],
    pub length: Option<u64>,
}

impl FileRef<'_> {
    pub fn is_encrypted(&self) -> bool {
        !self.enc_sha256.is_empty() && self.sha256 != Some(self.enc_sha256)
    }
}

pub trait Downloadable {
    /// `None` when the message lacks the path, the hash, or the key of an encrypted file.
    fn file_ref(&self) -> Option<FileRef<'_>>;
}

impl Downloadable for FileRef<'_> {
    fn file_ref(&self) -> Option<FileRef<'_>> {
        let complete = !self.direct_path.is_empty()
            && self.sha256.is_some()
            && (!self.is_encrypted() || !self.media_key.is_empty());
        complete.then_some(*self)
    }
}

/// The picture of a link preview, not the text.
impl Downloadable for ExtendedTextMessage {
    fn file_ref(&self) -> Option<FileRef<'_>> {
        let file = FileRef {
            media_type: MediaType::LinkThumbnail,
            direct_path: self.thumbnail_direct_path.as_deref()?,
            url: None,
            media_key: self.media_key.as_deref().unwrap_or_default(),
            sha256: self.thumbnail_sha256.as_deref(),
            enc_sha256: self.thumbnail_enc_sha256.as_deref().unwrap_or_default(),
            length: None,
        };
        file.file_ref().map(|_| file)
    }
}

macro_rules! downloadable {
    ($($ty:ty: $kind:ident, $url:expr, $length:expr;)*) => {$(
        impl Downloadable for $ty {
            fn file_ref(&self) -> Option<FileRef<'_>> {
                let url: fn(&Self) -> Option<&str> = $url;
                let length: fn(&Self) -> Option<u64> = $length;
                let file = FileRef {
                    media_type: MediaType::$kind,
                    direct_path: self.direct_path.as_deref()?,
                    url: url(self),
                    media_key: self.media_key.as_deref().unwrap_or_default(),
                    sha256: self.file_sha256.as_deref(),
                    enc_sha256: self.file_enc_sha256.as_deref().unwrap_or_default(),
                    length: length(self),
                };
                file.file_ref().map(|_| file)
            }
        }
    )*};
}

downloadable! {
    ImageMessage: Image, |m| m.url.as_deref(), |m| m.file_length;
    VideoMessage: Video, |m| m.url.as_deref(), |m| m.file_length;
    AudioMessage: Audio, |m| m.url.as_deref(), |m| m.file_length;
    DocumentMessage: Document, |m| m.url.as_deref(), |m| m.file_length;
    StickerMessage: Image, |m| m.url.as_deref(), |m| m.file_length;
    HistorySyncNotification: History, |_| None, |m| m.file_length;
    ExternalBlobReference: AppState, |_| None, |_| None;
}

impl Client {
    /// Trusts who the WhatsApp socket trusts, so a client of a local server stays local.
    fn media_http(&self) -> &net::http::Client {
        self.media
            .http
            .get_or_init(|| net::http::Client::new(net::http::Options::new(self.config.endpoint.trust.clone())))
    }
}
