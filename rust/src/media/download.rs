// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

use std::fs::{File, OpenOptions};
use std::io::{self, Seek, SeekFrom, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use data_encoding::HEXLOWER;

use super::http::{Sink, Transfer};
use super::{Downloadable, Error, FileRef};
use crate::crypto::random;
use crate::net::http::{self, Cancel};
use crate::{Client, Result};

/// For the internal files, whose callers have no time limit of their own.
const INTERNAL_LIMIT: Duration = Duration::from_secs(10 * 60);

/// A new file beside the final one. It gets the final name only after the checks, and goes away if
/// they fail.
pub struct PartFile {
    file: File,
    part: PathBuf,
    kept: bool,
}

impl PartFile {
    pub fn create(path: &Path) -> io::Result<Self> {
        let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
        let mut part = std::ffi::OsString::from(".");
        part.push(name);
        part.push(format!(".{}.part", HEXLOWER.encode(&random::<8>())));
        let part = path.with_file_name(part);
        let file = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&part)?;
        Ok(Self { file, part, kept: false })
    }

    pub fn keep(mut self, path: &Path) -> io::Result<()> {
        std::fs::rename(&self.part, path)?;
        self.kept = true;
        Ok(())
    }
}

impl Drop for PartFile {
    fn drop(&mut self) {
        if !self.kept {
            let _ = std::fs::remove_file(&self.part);
        }
    }
}

impl Write for PartFile {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.file.write(data)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Sink for PartFile {
    fn restart(&mut self) -> io::Result<()> {
        self.file.set_len(0)?;
        self.file.seek(SeekFrom::Start(0)).map(drop)
    }
}

impl Client {
    pub(super) fn transfer<'a>(&'a self, http: &'a http::Client, cancel: &'a Cancel) -> Transfer<'a> {
        Transfer { http, user_agent: self.config.user_agent.as_deref(), cancel }
    }

    fn download_into(&self, file: &FileRef<'_>, max_len: u64, cancel: &Cancel, sink: &mut dyn Sink) -> Result<u64> {
        let connection = self.media_connection(false, None, cancel)?;
        self.transfer(self.media_http(), cancel).download(&connection.hosts, file, max_len, sink)
    }

    /// Downloads, checks and decrypts to memory. `message` (history sync) and `appstate` (external
    /// patches) call it; `max_len` limits the plaintext.
    pub fn download(&self, file: &dyn Downloadable, max_len: u64) -> Result<Vec<u8>> {
        self.download_with(file, max_len, &Cancel::after(INTERNAL_LIMIT))
    }

    pub fn download_with(&self, file: &dyn Downloadable, max_len: u64, cancel: &Cancel) -> Result<Vec<u8>> {
        let mut data = Vec::new();
        self.download_into(&file.file_ref().ok_or(Error::NoUrl)?, max_len, cancel, &mut data)?;
        Ok(data)
    }

    /// Like `download`, to a file, with little memory for any size. `path` appears only when the
    /// whole file is correct. Gives its length.
    pub fn download_to_file(&self, file: &dyn Downloadable, path: &Path, max_len: u64, cancel: &Cancel) -> Result<u64> {
        let mut part = PartFile::create(path)?;
        let length = self.download_into(&file.file_ref().ok_or(Error::NoUrl)?, max_len, cancel, &mut part)?;
        part.keep(path)?;
        Ok(length)
    }

    /// From a complete URL instead of the media hosts. The URL may come from a sender, so `http` is
    /// the caller's own client, with its check of addresses.
    pub fn download_url_to_file(
        &self,
        http: &http::Client,
        url: &str,
        file: &FileRef<'_>,
        path: &Path,
        max_len: u64,
        cancel: &Cancel,
    ) -> Result<u64> {
        let mut part = PartFile::create(path)?;
        let length = self.transfer(http, cancel).download_from(url, file, max_len, &mut part)?;
        part.keep(path)?;
        Ok(length)
    }
}
