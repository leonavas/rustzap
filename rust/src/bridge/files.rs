use std::fs::{self, DirBuilder, File, OpenOptions, Permissions};
use std::io::{Error, ErrorKind, Result, Write as _};
use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _, OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, SystemTime};

use crate::bridge::engine::Bridge;

pub fn make_dir(path: &Path) -> Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(path)
}

/// Account data is only for the user, also when an earlier version left it open.
pub fn guard(dir: &Path) -> Result<()> {
    let open = |path: &Path, flags| OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | flags).open(path);
    open(dir, libc::O_DIRECTORY)?.set_permissions(Permissions::from_mode(0o700))?;
    for entry in fs::read_dir(dir)?.flatten() {
        if entry.file_type()?.is_dir() {
            continue;
        }
        let file = match open(&entry.path(), libc::O_NONBLOCK) {
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            file => file?,
        };
        let details = file.metadata()?;
        if !details.is_file() || details.nlink() != 1 {
            let name = entry.file_name();
            return Err(Error::other(format!(
                "account data must be a regular file without hard links: {}",
                name.display()
            )));
        }
        file.set_permissions(Permissions::from_mode(0o600))?;
    }
    Ok(())
}

static TEMPORARY: AtomicU32 = AtomicU32::new(0);

/// A name next to the file, for work that ends in a rename.
pub fn temporary(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(format!(".{}-{}.tmp", std::process::id(), TEMPORARY.fetch_add(1, Ordering::Relaxed)));
    name.into()
}

pub fn create(path: &Path) -> Result<File> {
    OpenOptions::new().read(true).write(true).create_new(true).mode(0o600).open(path)
}

pub fn write(path: &Path, data: &[u8]) -> Result<()> {
    let next = temporary(path);
    let result = create(&next).and_then(|mut file| file.write_all(data)).and_then(|()| fs::rename(&next, path));
    if result.is_err() {
        let _ = fs::remove_file(&next);
    }
    result
}

/// A hard link on the same disk, else a copy.
pub fn link_or_copy(from: &Path, to: &Path) -> Result<()> {
    let next = temporary(to);
    let result = fs::hard_link(from, &next)
        .or_else(|_| std::io::copy(&mut File::open(from)?, &mut create(&next)?).map(drop))
        .and_then(|()| fs::rename(&next, to));
    let _ = fs::remove_file(&next);
    result
}

pub fn exists(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|details| details.is_file() && details.len() > 0)
}

pub fn text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn touch(path: &Path) -> bool {
    File::open(path).is_ok_and(|file| file.set_modified(SystemTime::now()).is_ok())
}

pub fn age(path: &Path) -> Option<Duration> {
    fs::metadata(path).ok()?.modified().ok()?.elapsed().ok()
}

pub fn key(chat: &str, id: &str) -> String {
    format!("{chat}_{id}").replace(['@', '.', ':', '/'], "_")
}

pub fn jid_name(jid: &str) -> String {
    jid.replace(['@', '.', ':', '/'], "_")
}

const EXTENSIONS: &[(&str, &str)] = &[
    ("audio/ogg", "ogg"),
    ("audio/mpeg", "mp3"),
    ("audio/mp4", "m4a"),
    ("audio/x-m4a", "m4a"),
    ("audio/aac", "aac"),
    ("audio/amr", "amr"),
    ("image/jpeg", "jpg"),
    ("image/jpg", "jpg"),
    ("image/pjpeg", "jpg"),
    ("video/3gpp", "3gp"),
    ("text/plain", "txt"),
    ("text/markdown", "md"),
    ("application/epub+zip", "epub"),
    ("application/msword", "doc"),
    ("application/vnd.ms-excel", "xls"),
    ("application/vnd.ms-powerpoint", "ppt"),
    ("application/vnd.openxmlformats-officedocument.wordprocessingml.document", "docx"),
    ("application/vnd.openxmlformats-officedocument.spreadsheetml.sheet", "xlsx"),
    ("application/vnd.openxmlformats-officedocument.presentationml.presentation", "pptx"),
    ("application/vnd.oasis.opendocument.text", "odt"),
    ("application/vnd.oasis.opendocument.spreadsheet", "ods"),
    ("application/vnd.oasis.opendocument.presentation", "odp"),
    ("application/x-zip-compressed", "zip"),
    ("application/vnd.rar", "rar"),
    ("application/x-rar-compressed", "rar"),
    ("application/x-7z-compressed", "7z"),
    ("application/octet-stream", "bin"),
    ("video/quicktime", "mov"),
    ("image/svg+xml", "svg"),
];

pub fn extension(mime: &str) -> String {
    let mime = mime.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    if let Some((_, extension)) = EXTENSIONS.iter().find(|(name, _)| *name == mime) {
        return (*extension).to_owned();
    }
    match mime.split_once('/') {
        Some((_, kind)) if (1..=8).contains(&kind.len()) && kind.bytes().all(|byte| byte.is_ascii_alphanumeric()) => {
            kind.to_owned()
        }
        _ => "bin".to_owned(),
    }
}

pub fn mime_of(name: &str) -> Option<&'static str> {
    let suffix = Path::new(name).extension()?.to_str()?.to_ascii_lowercase();
    Some(match suffix.as_str() {
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "jpg" | "jpeg" => "image/jpeg",
        "zip" => "application/zip",
        "pdf" => "application/pdf",
        "mp4" => "video/mp4",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "csv" => "text/csv",
        "html" | "htm" => "text/html",
        "json" => "application/json",
        "xml" => "text/xml",
        "rtf" => "application/rtf",
        "webm" => "video/webm",
        "heic" => "image/heic",
        "wav" => "audio/x-wav",
        suffix => return EXTENSIONS.iter().find(|(_, extension)| *extension == suffix).map(|(mime, _)| *mime),
    })
}

/// A document's name from its sender, as a plain file name.
pub fn safe_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or("");
    let clean: String = base.chars().filter(|char| !char.is_control()).collect();
    let clean = clean.trim().trim_start_matches(['.', '-']).trim();
    let length = clean.chars().count();
    if length <= 200 {
        return clean.to_owned();
    }
    clean.chars().skip(length - 200).collect::<String>().trim_start_matches(['.', '-']).to_owned()
}

pub fn clear(dir: &Path) {
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        let _ = if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            fs::remove_dir_all(path)
        } else {
            fs::remove_file(path)
        };
    }
}

const KEEP_UNSEEN: Duration = Duration::from_secs(7 * 24 * 3600);
const KEEP_SEEN: Duration = Duration::from_secs(3600);
const CACHE_BUDGET: u64 = 900 << 20;

impl Bridge {
    pub fn media_dir(&'static self) -> PathBuf {
        self.cache.join("media")
    }

    pub fn avatar_dir(&'static self) -> PathBuf {
        self.dir.join("avatars")
    }

    pub fn media_file(&'static self, chat: &str, id: &str, mime: &str) -> PathBuf {
        self.media_dir().join(format!("{}.{}", key(chat, id), extension(mime)))
    }

    /// `what`: `thumb`, `frame`, `x` or `link`.
    pub fn thumb_file(&'static self, chat: &str, id: &str, what: &str) -> PathBuf {
        self.media_dir().join(format!("{}.{what}.jpg", key(chat, id)))
    }

    pub fn remove_files(&'static self, chat: &str, ids: &[String]) {
        let keys: Vec<String> = ids.iter().map(|id| key(chat, id) + ".").collect();
        for entry in fs::read_dir(self.media_dir()).into_iter().flatten().flatten() {
            if entry.file_name().to_str().is_some_and(|name| keys.iter().any(|key| name.starts_with(key.as_str()))) {
                let _ = fs::remove_file(entry.path());
            }
        }
    }

    pub fn sweep(&'static self) {
        for dir in [self.media_dir(), self.avatar_dir(), self.cache.join("stickers")] {
            for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
                let path = entry.path();
                if entry.file_type().is_ok_and(|kind| kind.is_file())
                    && let Some(age) = age(&path)
                    && age
                        > if path.extension().is_some_and(|extension| extension == "tmp") {
                            KEEP_SEEN
                        } else {
                            KEEP_UNSEEN
                        }
                {
                    let _ = fs::remove_file(path);
                }
            }
        }
        let mut total = size(&self.cache);
        if total <= CACHE_BUDGET {
            return;
        }
        let build = self.cache.join("go").join("build");
        let build_size = size(&build);
        if build_size > 0 && fs::remove_dir_all(build).is_ok() {
            total -= build_size.min(total);
        }
        let mut files: Vec<(Duration, u64, PathBuf)> = fs::read_dir(self.media_dir())
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| {
                let details = entry.metadata().ok().filter(fs::Metadata::is_file)?;
                Some((details.modified().ok()?.elapsed().unwrap_or_default(), details.len(), entry.path()))
            })
            .collect();
        files.sort_unstable_by(|left, right| right.cmp(left));
        for (age, length, path) in files {
            if total <= CACHE_BUDGET || age < KEEP_SEEN {
                break;
            }
            if fs::remove_file(path).is_ok() {
                total -= length.min(total);
            }
        }
    }
}

/// Marks a file as seen now, and tells if it is there.
pub fn seen(path: &Path) -> bool {
    exists(path) && touch(path)
}

fn size(dir: &Path) -> u64 {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| match entry.metadata() {
            Ok(details) if details.is_file() => details.len(),
            Ok(details) if details.is_dir() => size(&entry.path()),
            _ => 0,
        })
        .sum()
}
