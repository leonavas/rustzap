//! A copy of the databases of the Go bridge, made once, before this program changes them.

use std::ffi::OsStr;
use std::fs::{self, File};
use std::path::Path;
use std::time::{Duration, Instant};

use rusqlite::{Connection, OpenFlags};

use crate::bridge::files;

pub const FOLDER: &str = "before-rustzap";

/// Nothing stays of a copy that failed, and the caller must then not go on.
pub fn make(dir: &Path, history: &str) -> Result<(), String> {
    let done = dir.join(FOLDER);
    if done.exists() {
        return Ok(());
    }
    let part = dir.join(format!("{FOLDER}.part"));
    let _ = fs::remove_dir_all(&part);
    let result = copy_all(dir, &part, &["session.db", history]).and_then(|()| {
        fs::rename(&part, &done)?;
        Ok(File::open(dir)?.sync_all()?)
    });
    result.map_err(|error| {
        let _ = fs::remove_dir_all(&part);
        format!("copy of the account data: {error}")
    })
}

fn copy_all(dir: &Path, part: &Path, names: &[&str]) -> Result<(), Box<dyn std::error::Error>> {
    files::make_dir(part)?;
    for name in names {
        let from = dir.join(name);
        if !from.exists() {
            continue;
        }
        let to = part.join(name);
        // SQLite fills an empty file, and keeps its mode.
        let file = files::create(&to)?;
        let connection = Connection::open_with_flags(&from, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        connection.busy_timeout(Duration::from_secs(5))?;
        connection.execute("VACUUM INTO ?1", [files::text(&to)])?;
        file.sync_all()?;
    }
    File::open(part)?.sync_all()?;
    Ok(())
}

/// Another program of this user that has the file open, as `name (pid)`. The Go bridge takes no
/// lock that we could see.
fn user_of(path: &Path) -> Option<String> {
    let own = std::process::id().to_string();
    for process in fs::read_dir("/proc").ok()?.flatten() {
        let pid = process.file_name();
        if pid == OsStr::new(&own) || !pid.to_str().is_some_and(|pid| pid.bytes().all(|byte| byte.is_ascii_digit())) {
            continue;
        }
        let Ok(open) = fs::read_dir(process.path().join("fd")) else { continue };
        if open.flatten().any(|entry| fs::read_link(entry.path()).is_ok_and(|target| target == path)) {
            let name = fs::read_to_string(process.path().join("comm")).unwrap_or_default();
            return Some(format!("{} ({})", name.trim(), pid.display()));
        }
    }
    None
}

/// Two programs with the same device would throw each other off the server. One that is just
/// closing gets a moment.
pub fn wait_alone(database: &Path) -> Result<(), String> {
    let Ok(path) = database.canonicalize() else { return Ok(()) };
    let end = Instant::now() + Duration::from_secs(5);
    while let Some(user) = user_of(&path) {
        if Instant::now() >= end {
            return Err(user);
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    Ok(())
}
