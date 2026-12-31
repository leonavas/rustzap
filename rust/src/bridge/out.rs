use std::io::Write as _;
use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::bridge::json::Value;

pub fn lock<T: ?Sized>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn emit(event: Value) {
    let mut line = String::with_capacity(256);
    event.write(&mut line);
    line.push('\n');
    let mut out = std::io::stdout().lock();
    if out.write_all(line.as_bytes()).and_then(|()| out.flush()).is_err() {
        std::process::exit(1);
    }
}

struct Stderr;

impl log::Log for Stderr {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        metadata.level() <= log::Level::Warn
            || (metadata.target().starts_with(env!("CARGO_CRATE_NAME")) && metadata.level() <= log::Level::Info)
    }

    fn log(&self, record: &log::Record<'_>) {
        if self.enabled(record.metadata()) {
            let _ = writeln!(
                std::io::stderr(),
                "{} {} {}",
                crate::bridge::time::local(crate::bridge::time::now()),
                record.level(),
                record.args()
            );
        }
    }

    fn flush(&self) {}
}

pub fn start_log() {
    if log::set_logger(&Stderr).is_ok() {
        log::set_max_level(log::LevelFilter::Info);
    }
}
