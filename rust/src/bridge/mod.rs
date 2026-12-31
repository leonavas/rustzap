//! WhatsApp for a desktop app: JSON lines in, JSON lines out, one process for each account.

mod actions;
mod agent;
mod backup;
mod calls;
mod chats;
mod content;
mod dialect;
mod engine;
mod event;
mod expiry;
mod files;
mod incoming;
mod json;
mod media;
mod merge;
mod model;
mod names;
mod notify;
mod out;
mod people;
mod picture;
mod player;
mod policy;
mod preview;
mod process;
mod profile;
mod qr;
mod queue;
mod send;
mod stickers;
mod storage;
mod time;

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use crate::net::Trust;
use crate::socket::Endpoint;

use crate::bridge::profile::Profile;

const USAGE: &str = "usage: rustzap [--mode=<whatstui|omawhats|desktop>] <server> <data folder> [cache folder]
server, required:
  --target <host:port> <CA certificate, DER file> <Noise root key, hex>   a local fake server
  --live                                                                  the real WhatsApp
Only whatstui, by --mode or by the program's name, works without a cache folder: it then uses the user's own.";

fn hex_key(text: &str) -> Option<[u8; 32]> {
    let mut key = [0; 32];
    if text.len() != 64 || !text.is_ascii() {
        return None;
    }
    for (index, byte) in key.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[index * 2..index * 2 + 2], 16).ok()?;
    }
    Some(key)
}

fn target(address: &str, certificate: &str, noise_root: &str) -> Result<Endpoint, String> {
    let (host, port) = address.rsplit_once(':').ok_or("the target needs host:port")?;
    if !matches!(host, "localhost" | "127.0.0.1") {
        return Err("--target takes only localhost or 127.0.0.1".to_owned());
    }
    Ok(Endpoint {
        host: host.to_owned(),
        port: port.parse().map_err(|_| "invalid port")?,
        trust: Trust::Only(std::fs::read(certificate).map_err(|error| format!("{certificate}: {error}"))?),
        noise_root: hex_key(noise_root).ok_or("the Noise root key needs 64 hex digits")?,
    })
}

struct Start {
    profile: &'static Profile,
    endpoint: Endpoint,
    data: PathBuf,
    cache: PathBuf,
}

fn user_cache() -> Option<PathBuf> {
    let set = |name: &str| std::env::var_os(name).filter(|dir| !dir.is_empty()).map(PathBuf::from);
    set("XDG_CACHE_HOME").or_else(|| Some(set("HOME")?.join(".cache")))
}

fn start(program: &str, args: &[&str]) -> Result<Start, String> {
    let (mode, args) = match args {
        [first, rest @ ..] if first.starts_with("--mode=") => (first.strip_prefix("--mode="), rest),
        args => (None, args),
    };
    let (endpoint, folders) = match args {
        ["--live", rest @ ..] => (Endpoint::whatsapp(), rest),
        ["--target", address, certificate, noise_root, rest @ ..] => (target(address, certificate, noise_root)?, rest),
        _ => return Err(USAGE.to_owned()),
    };
    if folders.iter().any(|folder| folder.is_empty() || folder.starts_with('-')) {
        return Err(USAGE.to_owned());
    }
    let profile = Profile::choose(mode, program, folders.len()).ok_or(USAGE)?;
    let cache = match (folders, profile.own_cache) {
        ([_, cache], _) => PathBuf::from(cache),
        (_, Some(name)) => user_cache().ok_or("neither XDG_CACHE_HOME nor HOME is set")?.join(name),
        _ => return Err(USAGE.to_owned()),
    };
    Ok(Start { profile, endpoint, data: PathBuf::from(folders[0]), cache })
}

/// Runs the bridge until its stdin closes, and gives the exit code. `args` are those of the `rustzap`
/// program, its name first.
///
/// It takes the whole process: stdin, stdout, the logger, the umask and a panic hook that ends it. An app starts
/// its own executable again with an argument of its own choice, and calls this there before anything else.
pub fn run(args: impl IntoIterator<Item = OsString>) -> ExitCode {
    let panic = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        panic(info);
        std::process::abort();
    }));
    unsafe {
        libc::umask(0o077);
    }
    process::keep_descriptors_private();
    let args: Vec<String> = args.into_iter().map(|arg| arg.to_string_lossy().into_owned()).collect();
    let program = args.first().and_then(|path| Path::new(path).file_name()?.to_str()).unwrap_or("");
    let args: Vec<&str> = args.iter().skip(1).map(String::as_str).collect();
    let Start { profile, endpoint, data, cache } = match start(program, &args) {
        Ok(start) => start,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::from(2);
        }
    };
    dialect::text::choose(&std::env::var("WHATSTUI_LANG").unwrap_or_default());
    out::start_log();
    engine::run(profile, endpoint, data, cache);
    ExitCode::SUCCESS
}
