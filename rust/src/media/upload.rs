// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

use std::fs::File;
use std::io::{Cursor, Read, Seek, SeekFrom};
use std::path::Path;

use data_encoding::{BASE64URL, BASE64URL_NOPAD};

use super::cipher::{Keys, Sealed, Sealer};
use super::hosts::MediaConnection;
use super::http::{Transfer, failure, headers, mms_url};
use super::{Error, MediaType};
use crate::appstate::json::Reader;
use crate::crypto::random;
use crate::net::http::{Cancel, Method, Request};
use crate::{Client, Result};

const MAX_ANSWER: usize = 64 * 1024;

/// What goes in the message that sends the file. No `Debug`: it holds the key.
#[derive(Clone)]
pub struct Upload {
    pub url: String,
    pub direct_path: String,
    pub handle: String,
    pub object_id: String,
    pub media_key: [u8; 32],
    pub file_sha256: [u8; 32],
    pub file_enc_sha256: [u8; 32],
    pub file_length: u64,
    /// Only for video.
    pub streaming_sidecar: Option<Vec<u8>>,
}

pub trait Source: Read + Seek {}

impl<T: Read + Seek> Source for T {}

impl Upload {
    fn new(sealed: Sealed, media_key: [u8; 32], answer: &[u8]) -> Result<Self> {
        let [mut url, mut direct_path, mut handle, mut object_id] = [const { String::new() }; 4];
        Reader::new(answer)
            .object(|reader, key| {
                let field = match key {
                    "url" => &mut url,
                    "direct_path" => &mut direct_path,
                    "handle" => &mut handle,
                    "object_id" => &mut object_id,
                    _ => return reader.skip(),
                };
                *field = reader.text()?.unwrap_or_default();
                Ok(())
            })
            .map_err(|_| crate::Error::MissingElement("upload answer"))?;
        if direct_path.is_empty() {
            return Err(crate::Error::MissingElement("direct_path"));
        }
        let Sealed { file_sha256, file_enc_sha256, file_length, sidecar, .. } = sealed;
        Ok(Self {
            url,
            direct_path,
            handle,
            object_id,
            media_key,
            file_sha256,
            file_enc_sha256,
            file_length,
            streaming_sidecar: sidecar,
        })
    }
}

/// A file that was read once for its hashes, and is encrypted again while it is sent. The server
/// wants the hash before the data; a second pass costs less than a temporary file.
pub struct Outgoing<'a> {
    source: &'a mut dyn Source,
    media_type: MediaType,
    media_key: [u8; 32],
    keys: Keys,
    pub(crate) sealed: Sealed,
}

impl<'a> Outgoing<'a> {
    pub fn new(source: &'a mut dyn Source, media_type: MediaType, cancel: &Cancel) -> Result<Self> {
        Self::with_key(source, media_type, random(), cancel)
    }

    pub(crate) fn with_key(
        source: &'a mut dyn Source,
        media_type: MediaType,
        media_key: [u8; 32],
        cancel: &Cancel,
    ) -> Result<Self> {
        let keys = Keys::new(&media_key, media_type);
        source.seek(SeekFrom::Start(0))?;
        let sealed = Sealer::new(&mut *source, &keys, media_type == MediaType::Video, None)
            .measure(|| cancel.check())
            .map_err(|error| failure(cancel, error))?;
        Ok(Self { source, media_type, media_key, keys, sealed })
    }

    /// Calls `send` with a request that is ready for `host`.
    pub(crate) fn with_request<T>(
        &mut self,
        host: &str,
        auth: &str,
        user_agent: Option<&str>,
        send: impl FnOnce(Request<'_>) -> Result<T>,
    ) -> Result<T> {
        let token = BASE64URL.encode(&self.sealed.file_enc_sha256);
        let query = [("auth", auth), ("token", &token)];
        let url = mms_url(host, self.media_type, &self.sealed.file_enc_sha256, &query)?;
        self.source.seek(SeekFrom::Start(0))?;
        let mut body = Sealer::new(&mut *self.source, &self.keys, false, Some(self.sealed.file_enc_sha256));
        let body = Some((self.sealed.upload_length, &mut body as &mut dyn Read));
        send(Request { method: Method::Post, url, headers: &headers(user_agent), body })
    }

    pub(crate) fn complete(&self, answer: &[u8]) -> Result<Upload> {
        Upload::new(self.sealed.clone(), self.media_key, answer)
    }
}

impl Transfer<'_> {
    /// Sends the file to the first host that takes it.
    pub fn upload(&self, connection: &MediaConnection, file: &mut Outgoing<'_>) -> Result<Upload> {
        let mut last = Error::NoHosts.into();
        for host in &connection.hosts {
            let sent = file.with_request(host, &connection.auth, self.user_agent, |request| {
                let mut response = self.http.send(request, self.cancel)?;
                let answer = if response.status == 200 { response.read_to_vec(MAX_ANSWER)? } else { Vec::new() };
                Ok((response.status, answer))
            });
            last = match sent {
                Ok((200, answer)) => return file.complete(&answer),
                Ok((status @ 400..500, _)) if status != 429 => return Err(Error::Status(status).into()),
                Ok((status, _)) => Error::Status(status).into(),
                Err(crate::Error::Io(error)) => {
                    self.cancel.check().map_err(|error| failure(self.cancel, error))?;
                    error.into()
                }
                Err(error) => return Err(error),
            };
            log::warn!("media upload to {host} failed: {last}");
        }
        Err(last)
    }
}

impl Client {
    fn upload_from(&self, source: &mut dyn Source, media_type: MediaType, cancel: &Cancel) -> Result<Upload> {
        let mut file = Outgoing::new(source, media_type, cancel)?;
        let transfer = self.transfer(self.media_http(), cancel);
        let connection = self.media_connection(true, None, cancel)?;
        match transfer.upload(&connection, &mut file) {
            Err(crate::Error::Media(Error::Status(401 | 403))) => {
                transfer.upload(&*self.media_connection(true, Some(&connection), cancel)?, &mut file)
            }
            other => other,
        }
    }

    /// Encrypts with a new key and uploads. Link thumbnails too, as `MediaType::LinkThumbnail`.
    pub fn upload(&self, data: &[u8], media_type: MediaType, cancel: &Cancel) -> Result<Upload> {
        self.upload_from(&mut Cursor::new(data), media_type, cancel)
    }

    /// Like `upload`, from a file, with little memory for any size.
    pub fn upload_file(&self, path: &Path, media_type: MediaType, cancel: &Cancel) -> Result<Upload> {
        self.upload_from(&mut File::open(path)?, media_type, cancel)
    }

    /// Deletes a file from the server. Only for history syncs, after they were processed.
    pub fn delete_media(
        &self,
        media_type: MediaType,
        direct_path: &str,
        enc_sha256: &[u8],
        enc_handle: Option<&str>,
        cancel: &Cancel,
    ) -> Result<()> {
        let connection = self.media_connection(true, None, cancel)?;
        let path = direct_path.split('?').next().unwrap_or_default();
        let (path, token) = (BASE64URL_NOPAD.encode(path.as_bytes()), BASE64URL.encode(enc_sha256));
        let mut query = vec![("auth", connection.auth.as_str()), ("d_md", &path)];
        query.extend(enc_handle.map(|handle| ("e_handle", handle)));
        query.push(("token", &token));
        let host = connection.hosts.first().ok_or(Error::NoHosts)?;
        let url = mms_url(host, media_type, enc_sha256, &query)?;
        let device = self.store.device();
        let mut headers = headers(None);
        if enc_handle.is_some() && !device.meta_nonce.is_empty() {
            headers.push(("Companion_User_Secret", &device.meta_nonce));
        }
        let request = Request { method: Method::Delete, url, headers: &headers, body: None };
        let status = self.media_http().send(request, cancel).map_err(|error| failure(cancel, error))?.status;
        if (200..300).contains(&status) { Ok(()) } else { Err(Error::Status(status).into()) }
    }
}
