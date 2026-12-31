// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

use std::io;
use std::time::Duration;

use data_encoding::BASE64URL;

use super::cipher::{OpenError, max_encrypted_len, open};
use super::{Error, FileRef, MediaType};
use crate::Result;
use crate::net::http::{Cancel, Client, Request, Response, Url};

const ORIGIN: &str = "https://web.whatsapp.com";
const REFERER: &str = "https://web.whatsapp.com/";
const ATTEMPTS: u64 = 5;
const MAX_RETRY_AFTER: u64 = 60;

/// Where a download goes. `restart` throws away what an earlier attempt wrote.
pub trait Sink: io::Write {
    fn restart(&mut self) -> io::Result<()>;
}

impl Sink for Vec<u8> {
    fn restart(&mut self) -> io::Result<()> {
        self.clear();
        Ok(())
    }
}

/// What every request to the media servers has in common.
#[derive(Clone, Copy)]
pub struct Transfer<'a> {
    pub http: &'a Client,
    pub user_agent: Option<&'a str>,
    pub cancel: &'a Cancel,
}

/// A failed exchange is `Cancelled` when the caller asked for it.
pub(super) fn failure(cancel: &Cancel, error: io::Error) -> crate::Error {
    if cancel.is_cancelled() { Error::Cancelled.into() } else { error.into() }
}

pub(crate) fn download_url(host: &str, file: &FileRef<'_>) -> Result<Url> {
    if !file.direct_path.starts_with('/') {
        return Err(Error::InvalidUrl.into());
    }
    let hash = if file.is_encrypted() { BASE64URL.encode(file.enc_sha256) } else { String::new() };
    let mms_type = file.media_type.mms_type();
    let url = format!("https://{host}{}&hash={hash}&mms-type={mms_type}&__wa-mms=", file.direct_path);
    Url::parse(&url).map_err(|_| Error::InvalidUrl.into())
}

/// The same escapes as Go's `url.QueryEscape`.
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 3);
    for byte in text.bytes() {
        match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(char::from(byte)),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// `query` is in alphabetical order, as whatsmeow sends it.
pub(crate) fn mms_url(host: &str, media_type: MediaType, enc_hash: &[u8], query: &[(&str, &str)]) -> Result<Url> {
    let mut url = format!("https://{host}/mms/{}/{}", media_type.mms_type(), BASE64URL.encode(enc_hash));
    for (index, (key, value)) in query.iter().enumerate() {
        url.push(if index == 0 { '?' } else { '&' });
        url.push_str(key);
        url.push('=');
        url.push_str(&escape(value));
    }
    Url::parse(&url).map_err(|_| Error::InvalidUrl.into())
}

pub(crate) fn headers(user_agent: Option<&str>) -> Vec<(&str, &str)> {
    let mut headers = vec![("Origin", ORIGIN), ("Referer", REFERER)];
    headers.extend(user_agent.map(|agent| ("User-Agent", agent)));
    headers
}

enum Outcome {
    /// Of the file or of this computer: no other attempt can help.
    Final(crate::Error),
    /// Another host may have the file.
    NextHost(crate::Error),
    /// The same host may answer later, after this many seconds when it said so.
    Again(crate::Error, Option<u64>),
}

impl<'a> Transfer<'a> {
    fn get(&self, url: &Url) -> Result<Response<'a>, Outcome> {
        let headers = headers(self.user_agent);
        let response = self
            .http
            .send(Request::get(url.clone(), &headers), self.cancel)
            .map_err(|error| Outcome::Again(error.into(), None))?;
        let status = Error::Status(response.status).into();
        match response.status {
            200 => Ok(response),
            403 | 404 | 410 => Err(Outcome::Final(status)),
            429 | 502 | 503 | 504 => {
                let wait = response.header("retry-after").and_then(|text| text.parse().ok());
                Err(Outcome::Again(status, wait))
            }
            _ => Err(Outcome::NextHost(status)),
        }
    }

    fn attempt(&self, url: &Url, file: &FileRef<'_>, max_len: u64, sink: &mut dyn Sink) -> Result<u64, Outcome> {
        let mut response = self.get(url)?;
        let limit = if file.is_encrypted() { max_encrypted_len(max_len) } else { max_len };
        if response.content_length().is_some_and(|length| length > limit) {
            return Err(Outcome::Final(Error::TooLarge.into()));
        }
        sink.restart().map_err(|error| Outcome::Final(error.into()))?;
        open(file, max_len, &mut response, sink).map_err(|error| match error {
            OpenError::Read(error) => Outcome::Again(error.into(), None),
            OpenError::Write(error) => Outcome::Final(error.into()),
            OpenError::File(error @ crate::Error::Media(Error::TooShort)) => Outcome::NextHost(error),
            OpenError::File(error) => Outcome::Final(error),
        })
    }

    /// Downloads, decrypts and checks a file, with some attempts for a network failure.
    fn from_url(&self, url: &Url, file: &FileRef<'_>, max_len: u64, sink: &mut dyn Sink) -> Result<u64, Outcome> {
        let mut attempt = 1;
        loop {
            match self.attempt(url, file, max_len, sink) {
                Err(Outcome::Again(error, wait)) if attempt < ATTEMPTS => {
                    self.check()?;
                    log::warn!("media download failed: {error}; attempt {attempt} of {ATTEMPTS}");
                    let wait = Duration::from_secs(wait.unwrap_or(attempt).min(MAX_RETRY_AFTER));
                    self.cancel.sleep(wait).map_err(|error| Outcome::Final(failure(self.cancel, error)))?;
                }
                other => {
                    if other.is_err() {
                        self.check()?;
                    }
                    return other;
                }
            }
            attempt += 1;
        }
    }

    fn check(&self) -> Result<(), Outcome> {
        self.cancel.check().map_err(|error| Outcome::Final(failure(self.cancel, error)))
    }

    /// Asks each host for the file. `max_len` limits the plaintext, whose length is the result.
    pub fn download(&self, hosts: &[String], file: &FileRef<'_>, max_len: u64, sink: &mut dyn Sink) -> Result<u64> {
        let mut last = Error::NoHosts.into();
        for host in hosts {
            match self.from_url(&download_url(host, file)?, file, max_len, sink) {
                Ok(length) => return Ok(length),
                Err(Outcome::Final(error)) => return Err(error),
                Err(Outcome::NextHost(error) | Outcome::Again(error, _)) => {
                    log::warn!("media download from {host} failed: {error}");
                    last = error;
                }
            }
        }
        Err(last)
    }

    /// Like `download`, from a complete URL. The URL may come from a sender: give an HTTP client
    /// that refuses private addresses.
    pub fn download_from(&self, url: &str, file: &FileRef<'_>, max_len: u64, sink: &mut dyn Sink) -> Result<u64> {
        let url = Url::parse(url).map_err(|_| Error::InvalidUrl)?;
        self.from_url(&url, file, max_len, sink).map_err(|outcome| match outcome {
            Outcome::Final(error) | Outcome::NextHost(error) | Outcome::Again(error, _) => error,
        })
    }
}
