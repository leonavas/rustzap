//! The engine: one per process, alive until the process ends.

use std::fs::File;
use std::io::{BufRead as _, BufReader, Read as _};
use std::os::fd::AsRawFd as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::client::{ClientEvent, ConnectFailure, QrItem, Refusal};
use crate::socket::{Endpoint, FrameError, HandshakeError};
use crate::store::{Adopted, Store, has_unused_device};
use crate::types::GroupInfo;
use crate::{Client, Config, Event as Incoming, Jid, appstate, info, media, message};

use crate::bridge::actions::Repairs;
use crate::bridge::calls::Calls;
use crate::bridge::chats::ChatList;
use crate::bridge::dialect::{Cmd, Dialect};
use crate::bridge::event::{Event, State};
use crate::bridge::expiry::Clock;
use crate::bridge::files;
use crate::bridge::json::obj;
use crate::bridge::media::Downloads;
use crate::bridge::names::digits;
use crate::bridge::notify::Notices;
use crate::bridge::out;
use crate::bridge::people::People;
use crate::bridge::player::Player;
use crate::bridge::preview::Previews;
use crate::bridge::profile::Profile;
use crate::bridge::queue::{Lanes, Pool, go, within};
use crate::bridge::storage::Db;
use crate::bridge::time::now;

pub struct Bridge {
    pub profile: &'static Profile,
    pub cli: Arc<Client>,
    pub db: Db,
    pub dir: PathBuf,
    pub cache: PathBuf,
    pub list: ChatList,
    pub clock: Clock,
    pub calls: Calls,
    /// Before `media_mu` when both are needed.
    pub message_mu: Mutex<()>,
    pub media_mu: Mutex<()>,
    pub player: Player,
    pub downloads: Downloads,
    pub people: People,
    pub previews: Previews,
    pub notices: Notices,
    pub repairs: Repairs,
    pub work: Pool,
    pub sends: Lanes,
    pub online: AtomicBool,
    /// Since when the server delivers, in Unix seconds. 0 while offline.
    pub ready_since: AtomicI64,
    _lock: File,
}

const MAX_LINE: u64 = 16 << 20;
const MAX_WAITING: usize = 1024;
/// The key of the queue for changes to the chat settings: a pin and its undo keep their order.
pub const ACTIONS: &str = "";

fn say(profile: &Profile, event: &Event<'_>, me: &str) {
    if let Some(value) = profile.dialect.write(event, me) {
        out::emit(value);
    }
}

fn fatal(profile: &Profile, error: &dyn std::fmt::Display) -> ! {
    stop(profile, "fatal", error)
}

fn stop(profile: &Profile, code: &str, error: &dyn std::fmt::Display) -> ! {
    log::error!("{code}: {error}");
    say(profile, &Event::Error { code, text: &error.to_string(), fatal: true }, "");
    std::process::exit(1)
}

/// For how long the phone helps with messages that no session of ours can open.
const HELP_AFTER_IMPORT: i64 = 14 * 24 * 3600;

/// Takes over the device of the Go bridge at the first start, after a copy of both databases. `false`: it has one that
/// cannot work. After an error nothing was changed, and the next start tries again.
fn open_store(profile: &Profile, dir: &Path) -> (Store, bool) {
    let path = dir.join("session.db");
    let alone =
        || crate::bridge::backup::wait_alone(&path).unwrap_or_else(|error| stop(profile, "account_busy", &error));
    alone();
    let takes_over = has_unused_device(&path).unwrap_or_else(|error| fatal(profile, &error));
    let open = || -> Result<(Store, Adopted), Box<dyn std::error::Error>> {
        if takes_over {
            crate::bridge::backup::make(dir, profile.schema.file())?;
        }
        let store = Store::open(&path)?;
        let adopted = store.adopt_previous()?;
        Ok((store, adopted))
    };
    let (store, adopted) =
        open().unwrap_or_else(|error| stop(profile, if takes_over { "import_halted" } else { "fatal" }, &error));
    if adopted != Adopted::Nothing {
        log::info!("the device of the earlier program: {adopted:?}");
    }
    // It may have started meanwhile.
    alone();
    (store, adopted != Adopted::Unusable)
}

/// The app may start a new program before the old one has ended.
fn take_lock(dir: &Path) -> std::io::Result<File> {
    let file = File::options().create(true).truncate(false).write(true).open(dir.join("bridge.lock"))?;
    let end = Instant::now() + Duration::from_secs(5);
    while unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        let error = std::io::Error::last_os_error();
        if error.kind() != std::io::ErrorKind::WouldBlock {
            return Err(error);
        }
        if Instant::now() >= end {
            return Err(std::io::Error::other("another program uses this account"));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(file)
}

/// By the wall clock, which goes on while the computer sleeps.
fn sleep_until(end: i64) {
    loop {
        let left = end.saturating_sub(now());
        if left <= 0 {
            return;
        }
        std::thread::sleep(Duration::from_secs(left.min(60) as u64));
    }
}

fn is_wrong_clock(error: &crate::Error) -> bool {
    use rustls::CertificateError::{Expired, ExpiredContext, NotValidYet, NotValidYetContext};
    let io = match error {
        crate::Error::Io(io) | crate::Error::Handshake(HandshakeError::Frame(FrameError::Io(io))) => io,
        crate::Error::Handshake(HandshakeError::Certificate(why)) => return matches!(*why, "expired" | "not valid yet"),
        _ => return false,
    };
    matches!(
        io.get_ref().and_then(|inner| inner.downcast_ref()),
        Some(rustls::Error::InvalidCertificate(
            Expired | ExpiredContext { .. } | NotValidYet | NotValidYetContext { .. }
        ))
    )
}

pub fn run(profile: &'static Profile, endpoint: Endpoint, dir: PathBuf, cache: PathBuf) {
    let failed = |error: &dyn std::fmt::Display| -> ! { fatal(profile, error) };
    for folder in [&dir, &cache, &cache.join("media"), &dir.join("avatars")] {
        files::make_dir(folder).unwrap_or_else(|error| failed(&error));
    }
    if profile.can.strict_folder {
        files::guard(&dir).unwrap_or_else(|error| failed(&error));
    }
    let guard = take_lock(&dir).unwrap_or_else(|error| stop(profile, "account_busy", &error));
    say(profile, &Event::State(State::Starting, Default::default()), "");
    let mut config = Config::new(endpoint);
    config.os_name = profile.os_name.to_owned();
    config.app_state_events_on_full_sync = true;
    let (store, is_usable) = open_store(profile, &dir);
    let imported_at = store.imported_at().unwrap_or_else(|error| failed(&error));
    config.rerequest_from_phone = profile.can.rerequest || imported_at.is_some_and(|at| now() - at < HELP_AFTER_IMPORT);
    let old_cache = profile.old_cache.map(|name| files::text(&cache.with_file_name(name)));
    let db = Db::open(&dir, profile, &files::text(&cache), old_cache.as_deref()).unwrap_or_else(|error| failed(&error));
    let bridge: &'static Bridge = Box::leak(Box::new(Bridge {
        profile,
        cli: Client::new(store, config).unwrap_or_else(|error| failed(&error)),
        db,
        dir,
        cache,
        list: ChatList::default(),
        clock: Clock::default(),
        calls: Calls::default(),
        message_mu: Mutex::default(),
        media_mu: Mutex::default(),
        player: Player::default(),
        downloads: Downloads::default(),
        people: People::default(),
        previews: Previews::default(),
        notices: Notices::default(),
        repairs: Repairs::default(),
        work: Pool::new(24, MAX_WAITING),
        sends: Lanes::default(),
        online: AtomicBool::new(false),
        ready_since: AtomicI64::new(0),
        _lock: guard,
    }));
    bridge.start(is_usable);
    bridge.commands();
    bridge.quit(0);
}

impl Bridge {
    pub fn emit(&'static self, event: &Event<'_>) {
        say(self.profile, event, &self.me_text());
    }

    pub fn fail(&'static self, code: &str, error: impl std::fmt::Display) {
        let text = error.to_string();
        log::warn!("{code}: {text}");
        self.emit(&Event::Error { code, text: &text, fatal: false });
    }

    pub fn state(&'static self, state: State) {
        self.emit(&Event::State(state, self.account()));
    }

    pub fn quit(&'static self, code: i32) -> ! {
        self.player.quit();
        self.cli.disconnect();
        let _whole_lines = std::io::stdout().lock();
        std::process::exit(code)
    }

    fn start(&'static self, is_usable: bool) {
        self.cli.add_event_handler(move |_, event| self.handle(event));
        if self.stored() {
            self.finish_migration();
        } else {
            self.start_unlinked();
        }
        self.merge_all();
        self.recover_expiry();
        self.expire_messages();
        go(move || self.clock_loop());
        self.send_all_chats();
        go(move || self.chat_loop());
        if self.stored() {
            self.state(State::Connecting);
            go(move || self.connect());
        } else {
            if !is_usable {
                self.fail("import_failed", "the earlier session cannot be read");
            }
            go(move || self.pair());
        }
    }

    /// Without a device, the history belongs to an account that logged out: unless the device is still
    /// there in the format of the earlier program, and only waits for a new link.
    fn start_unlinked(&'static self) {
        match self.cli.store.previous_account() {
            Ok(Some(account)) => {
                self.db.set_meta("migrate_from", &account.to_string());
                self.pause_chats(true);
            }
            Ok(None) => self.wipe(),
            Err(error) => fatal(self.profile, &error),
        }
    }

    pub fn finish_migration(&'static self) {
        let from = self.db.meta("migrate_from");
        if from.is_empty() || !self.stored() {
            return;
        }
        if from == self.me_text() {
            match self.cli.store.import_previous() {
                Ok(_) => {
                    self.db.forget_meta(&["migrate_from", "resynced", "calls", "stickers"]);
                    self.merge_all();
                }
                Err(error) => log::error!("import of the earlier session: {error}"),
            }
        } else {
            self.wipe();
        }
        self.pause_chats(false);
    }

    pub fn wipe(&'static self) {
        if let Err(error) = self.db.wipe() {
            log::error!("wipe: {error}");
        }
        for folder in [self.avatar_dir(), self.media_dir(), self.cache.join("stickers")] {
            files::clear(&folder);
        }
    }

    fn connect(&'static self) {
        let mut pause = Duration::from_secs(2);
        let mut told = false;
        while let Err(error) = self.cli.connect() {
            self.no_connection(&error, &mut told);
            std::thread::sleep(pause);
            pause = (pause * 2).min(Duration::from_secs(60));
        }
    }

    /// The plain dialect has no state for this. Its app shows a notice for some seconds over the chats, so it comes at each
    /// attempt; with no chats only a fatal error is visible, and a later `qr` or `ready` ends that.
    fn no_connection(&'static self, error: &crate::Error, told: &mut bool) {
        if self.profile.dialect == Dialect::Plain || !std::mem::replace(told, true) {
            self.cannot_connect(error);
            if is_wrong_clock(error) {
                self.emit(&Event::Refused { why: "clock", until: 0 });
            }
        }
    }

    fn cannot_connect(&'static self, error: impl std::fmt::Display) {
        let text = error.to_string();
        log::warn!("connect: {text}");
        let fatal = self.profile.dialect == Dialect::Plain && !(self.stored() && !self.chat_rows().is_empty());
        self.emit(&Event::Error { code: "connect", text: &text, fatal });
    }

    /// The error comes first: an app that knows the state shows it last.
    fn refused(&'static self, refusal: &Refusal) {
        let Refusal { reason, expires_in, message } = refusal;
        self.cannot_connect(format!("{reason} {message}").trim_end());
        match *reason {
            ConnectFailure::TEMP_BANNED => {
                let until = if *expires_in > 0 { now().saturating_add(*expires_in) } else { 0 };
                self.emit(&Event::Refused { why: "banned", until });
            }
            ConnectFailure::CLIENT_OUTDATED => self.emit(&Event::Refused { why: "outdated", until: 0 }),
            _ => {}
        }
    }

    /// The device of the Go bridge no longer works. The history waits for a new link of the same account.
    fn link_again(&'static self) {
        self.cli.disconnect();
        self.start_unlinked();
        self.fail("import_refused", "the server refused the earlier session");
        self.pair();
    }

    fn pair(&'static self) {
        let mut pause = Duration::from_secs(2);
        let mut told = false;
        loop {
            let codes = self.cli.qr_channel().unwrap_or_else(|error| fatal(self.profile, &error));
            if let Err(error) = self.cli.connect() {
                self.no_connection(&error, &mut told);
                self.cli.disconnect();
                std::thread::sleep(pause);
                pause = (pause * 2).min(Duration::from_secs(60));
                continue;
            }
            told = false;
            self.state(State::Pairing);
            let mut has_code = false;
            for item in codes {
                match item {
                    QrItem::Code { text, timeout } => {
                        has_code = true;
                        self.emit(&Event::Qr { code: &text, timeout: timeout.as_secs_f64() })
                    }
                    QrItem::Success => {
                        if self.db.meta("migrate_from").is_empty() {
                            self.db.set_meta("resynced", "1");
                            self.db.set_meta("stickers", "1");
                        }
                        self.finish_migration();
                        self.state(State::Paired);
                        return;
                    }
                    QrItem::Timeout => self.state(State::QrTimeout),
                    QrItem::ScannedWithoutMultidevice => self.fail("pair", "the phone has no multi-device support"),
                    QrItem::ClientOutdated => {}
                    QrItem::Error(error) => {
                        if self.cli.refusal().is_none() {
                            self.fail("pair", error);
                        }
                    }
                }
            }
            self.cli.disconnect();
            if self.stored() {
                return;
            }
            let refusal = self.cli.refusal();
            if let Some(refusal) = &refusal {
                self.refused(refusal);
            }
            match refusal {
                Some(Refusal { reason: ConnectFailure::TEMP_BANNED, expires_in, .. }) if expires_in > 0 => {
                    sleep_until(now().saturating_add(expires_in));
                }
                // Only a new version, or the user, can change these.
                Some(Refusal { reason: ConnectFailure::TEMP_BANNED | ConnectFailure::CLIENT_OUTDATED, .. }) => return,
                _ if has_code => {
                    pause = Duration::from_secs(2);
                    std::thread::sleep(Duration::from_millis(500));
                }
                _ => {
                    std::thread::sleep(pause);
                    pause = (pause * 2).min(Duration::from_secs(60));
                }
            }
        }
    }

    fn pair_phone(&'static self, phone: &str) {
        let phone = digits(phone);
        if phone.len() < 8 {
            self.fail("pair_phone_number", "");
            return;
        }
        match self.cli.pair_phone(&phone, true, "1", "Chrome (Linux)") {
            Ok(code) => self.emit(&Event::PairCode { code: &code, phone: &phone }),
            Err(error) => self.fail("pair_phone", error),
        }
    }

    fn logout(&'static self) {
        if let Err(error) = self.cli.logout() {
            self.fail("logout", error);
            return;
        }
        self.logged_out()
    }

    fn logged_out(&'static self) -> ! {
        self.wipe();
        self.state(State::LoggedOut);
        self.quit(0)
    }

    pub fn wa_group_info(&'static self, group: &Jid, limit: Duration) -> Result<GroupInfo, String> {
        let (cli, group) = (self.cli.clone(), group.clone());
        within(limit, move || cli.group_info(&group))
            .ok_or("the server did not answer in time")?
            .map_err(|error| error.to_string())
    }

    /// Takes work that needs the network. A flood of commands gets an error, not a thread each.
    pub fn later(&'static self, code: &str, job: impl FnOnce(&'static Self) + Send + 'static) {
        if !self.work.offer(move || job(self)) {
            self.fail(code, "too many commands wait");
        }
    }

    fn commands(&'static self) {
        let mut input = BufReader::with_capacity(64 << 10, std::io::stdin().lock());
        let mut line = Vec::new();
        loop {
            line.clear();
            line.shrink_to(64 << 10);
            match input.by_ref().take(MAX_LINE + 1).read_until(b'\n', &mut line) {
                Ok(0) | Err(_) => return,
                Ok(length) if length as u64 > MAX_LINE => return,
                Ok(_) => {}
            }
            let Ok(text) = std::str::from_utf8(&line) else { continue };
            let Some(mut cmd) = self.profile.dialect.parse(text, self.profile.can.quiet_by_default) else { continue };
            if !self.profile.can.admit || self.admit(&mut cmd) {
                self.command(cmd);
            }
        }
    }

    pub fn command(&'static self, cmd: Cmd) {
        let code = cmd.c.clone();
        match code.as_str() {
            "chats" => self.send_all_chats(),
            "history" => self.history(&cmd),
            "unread" => self.unread(&cmd.chat, cmd.limit),
            "starred" => self.starred(&cmd.chat),
            "older" => self.later(&code, move |bridge| bridge.older(&cmd.chat)),
            "search" => self.later(&code, move |bridge| bridge.search(&cmd.text, &cmd.chat)),
            "media_list" => self.media_list(&cmd.chat, &cmd.kind),
            "msg_info" => self.later(&code, move |bridge| bridge.msg_info(&cmd.chat, &cmd.id)),
            "contacts" => self.contact_list(),
            "chat_subs" => self.later(&code, |bridge| bridge.chat_subs()),
            "members" => self.later(&code, move |bridge| bridge.members(&cmd.chat)),
            "profile" => self.later(&code, move |bridge| bridge.show_profile(&cmd.chat)),
            "avatar" => self.want_avatar(cmd.chat, false),
            "set_name" => self.later(&code, move |bridge| bridge.set_name(&cmd.text)),
            "set_about" => self.later(&code, move |bridge| bridge.set_about(&cmd.text)),
            "set_photo" => self.later(&code, move |bridge| bridge.set_photo(&cmd.text)),
            "subscribe" => self.later(&code, move |bridge| bridge.subscribe(&cmd.chat)),
            "typing" => self.sends.push("typing", move || self.typing(&cmd.chat, &cmd.state)),
            "presence" => self.sends.push("typing", move || self.set_presence(cmd.state == "available")),
            "send" => {
                self.send(cmd);
            }
            "send_file" => {
                self.send_file(cmd);
            }
            "send_sticker" => {
                let chat = cmd.chat.clone();
                self.sends.push(&chat, move || self.send_sticker(&cmd));
            }
            "forward" => self.later(&code, move |bridge| bridge.forward(&cmd.chat, &cmd.ids, &cmd.to)),
            "react" => self.later(&code, move |bridge| {
                bridge.send_reaction(&cmd.chat, &cmd.id, &cmd.text);
            }),
            "vote" => self.later(&code, move |bridge| bridge.send_vote(&cmd.chat, &cmd.id, &cmd.options)),
            "edit" => self.later(&code, move |bridge| {
                bridge.edit(&cmd.chat, &cmd.id, &cmd.text);
            }),
            "delete_msgs" => self.later(&code, move |bridge| {
                bridge.delete_msgs(&cmd.chat, &cmd.ids, cmd.everyone);
            }),
            "star" => self.later(&code, move |bridge| bridge.star(&cmd.chat, &cmd.ids, cmd.action != "unstar")),
            "read" => self.later(&code, move |bridge| {
                let swap = bridge.profile.can.swap_read;
                let quiet = if swap { cmd.action != "receipt" } else { cmd.quiet };
                bridge.mark_read(&cmd.chat, quiet, false, if swap { &cmd.id } else { "" });
            }),
            "chat_action" => self.sends.push(ACTIONS, move || self.chat_action(&cmd)),
            "sticker_fav" => self.sends.push(ACTIONS, move || self.sticker_fav(&cmd.chat, &cmd.id, &cmd.action)),
            "stickers" => self.later(&code, |bridge| bridge.sticker_list()),
            "download" => self.download(cmd.chat, cmd.id, cmd.auto),
            "link_preview" => self.link_preview(cmd.text),
            "play" | "pause" | "resume" | "seek" | "speed" | "stop" => self.play(cmd),
            "pair_phone" => self.later(&code, move |bridge| bridge.pair_phone(&cmd.phone)),
            "notify" => self.sends.push("notify", move || self.notify(&cmd)),
            "agent" => self.later(&code, move |bridge| bridge.agent(cmd)),
            "logout" => self.later(&code, |bridge| bridge.logout()),
            _ => {}
        }
    }

    /// `false`: the server sends the message again.
    fn handle(&'static self, event: &Incoming) -> bool {
        match event {
            Incoming::Client(event) => self.client_event(event),
            Incoming::Message(message::Event::Message(message)) => return self.live_message(message),
            Incoming::Message(message::Event::Undecryptable(message)) => self.placeholder(message),
            Incoming::Message(message::Event::Receipt(receipt)) => self.receipt(receipt),
            Incoming::Message(message::Event::HistorySync { data, .. }) => self.history_sync(data),
            Incoming::Message(message::Event::IdentityChange { jid, implicit, .. }) => {
                let whose = if self.mine(&jid.to_non_ad()) { "this account" } else { "a contact" };
                let how = if *implicit { "found in a message" } else { "told by the server" };
                log::warn!("{whose} has a new identity key on device {}, {how}", jid.device);
            }
            Incoming::AppState(appstate::Event::Mutation(mutation)) => self.mutation(mutation),
            Incoming::AppState(appstate::Event::SyncComplete { collection, recovery, .. }) => {
                self.state_synced(*collection, *recovery)
            }
            Incoming::AppState(appstate::Event::SyncError { collection, error, full }) => {
                self.state_error(*collection, error, *full)
            }
            Incoming::Info(event) => self.info_event(event),
            Incoming::Media(media::Event::MediaRetry(retry)) => self.media_retry(retry),
        }
        true
    }

    fn client_event(&'static self, event: &ClientEvent) {
        match event {
            ClientEvent::PairSuccess(_) => self.finish_migration(),
            ClientEvent::Connected => {
                self.finish_migration();
                self.ready_since.store(now(), Ordering::Relaxed);
                self.wake_clock();
                self.state(State::Ready);
                go(move || self.after_connect());
            }
            ClientEvent::KeepAliveRestored => self.state(State::Ready),
            ClientEvent::Disconnected => {
                self.ready_since.store(0, Ordering::Relaxed);
                self.state(State::Offline);
            }
            ClientEvent::KeepAliveTimeout { .. } => self.state(State::Offline),
            ClientEvent::ImportRefused { .. } => go(move || self.link_again()),
            ClientEvent::StreamReplaced => self.state(State::Replaced),
            ClientEvent::LoggedOut { .. } => go(move || self.logged_out()),
            ClientEvent::OfflineSyncPreview { total, .. } => {
                self.emit(&Event::OfflineSync { total: *total, done: false })
            }
            ClientEvent::OfflineSyncCompleted { count } => self.emit(&Event::OfflineSync { total: *count, done: true }),
            ClientEvent::PairError { error, .. } => self.fail("pair", error),
            ClientEvent::PasskeyRequired => self.fail("pair", "the phone asks for a passkey"),
            ClientEvent::TemporaryBan { .. } | ClientEvent::ClientOutdated | ClientEvent::ConnectFailure { .. } => {
                // Without a device `pair` tells it, after its own `pairing`.
                match (self.cli.refusal(), event) {
                    (Some(refusal), _) if self.stored() => self.refused(&refusal),
                    (None, ClientEvent::ConnectFailure { reason, message }) => {
                        self.cannot_connect(format!("{reason} {message}").trim_end());
                    }
                    _ => {}
                }
            }
            ClientEvent::StreamError { code } => log::warn!("stream error {code}"),
            ClientEvent::Qr(_)
            | ClientEvent::QrRotated
            | ClientEvent::QrScannedWithoutMultidevice
            | ClientEvent::PairCodeRefresh { .. } => {}
        }
    }

    fn after_connect(&'static self) {
        if self.profile.can.presence_at_connect {
            self.set_presence(self.online.load(Ordering::Relaxed));
        }
        self.want_avatar(self.me_text(), false);
        self.ask_parked_avatars();
        self.want_business_names();
        self.sync_groups();
        self.read_state_once();
    }

    fn info_event(&'static self, event: &info::Event) {
        match event {
            info::Event::Call(call) => self.call_event(call),
            info::Event::ChatPresence { source, state, media } => {
                use crate::types::{ChatPresence, ChatPresenceMedia};
                let (chat, sender) = (self.norm(&source.chat).to_string(), self.norm(&source.sender));
                let state = if *state == ChatPresence::Composing && *media == ChatPresenceMedia::Audio {
                    "recording"
                } else {
                    state.as_str()
                };
                let who = self.sender_name(&sender, "");
                self.emit(&Event::Typing { chat: &chat, jid: &sender.to_string(), who: &who, state });
            }
            info::Event::Presence { from, unavailable, last_seen } => {
                let jid = self.norm(from).to_string();
                self.emit(&Event::Plain(
                    "presence",
                    obj! {"jid": jid, "online": !unavailable, "last_seen"?: *last_seen},
                ));
            }
            info::Event::Group(change) => {
                let change = change.clone();
                self.sends.push("groups", move || self.group_change(&change));
            }
            info::Event::JoinedGroup { .. } => self.sends.push("groups", move || self.sync_groups()),
            info::Event::Picture { jid, .. } => self.want_avatar(self.norm(jid).to_string(), true),
            info::Event::PushName { .. } | info::Event::BusinessName { .. } => self.touch_chats(),
            info::Event::About { .. } | info::Event::PrivacySettings(_) => {}
        }
    }
}
