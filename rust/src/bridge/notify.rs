//! Desktop notifications, over a small D-Bus client. `notify-send` would show who wrote and what in its arguments, which
//! every user of the machine can read.

use std::collections::BTreeMap;
use std::io::{Error, Read as _, Result, Write as _};
use std::os::linux::net::SocketAddrExt as _;
use std::os::unix::net::{SocketAddr, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

use crate::bridge::dialect::Cmd;
use crate::bridge::engine::Bridge;
use crate::bridge::event::Event;
use crate::bridge::files;
use crate::bridge::json::obj;
use crate::bridge::out::lock;
use crate::bridge::process;
use crate::bridge::queue::go;

const SERVER: &str = "org.freedesktop.Notifications";
const BUS: &str = "org.freedesktop.DBus";
const MAX_MESSAGE: usize = 1 << 20;
const MAX_KEPT: usize = 256;

#[derive(Default)]
pub struct Notices {
    bus: Mutex<Option<Bus>>,
    /// By the number that the server gave: the chat, the message and the server.
    kept: Mutex<BTreeMap<u32, [String; 3]>>,
}

struct Bus {
    stream: UnixStream,
    serial: u32,
    answers: Receiver<Message>,
}

struct Message {
    kind: u8,
    reply: u32,
    member: String,
    sender: String,
    signature: String,
    body: Vec<u8>,
}

#[derive(Default)]
struct Writer(Vec<u8>);

impl Writer {
    fn align(&mut self, size: usize) {
        self.0.resize(self.0.len().next_multiple_of(size), 0);
    }

    fn number(&mut self, number: u32) {
        self.align(4);
        self.0.extend(number.to_le_bytes());
    }

    fn text(&mut self, text: &str) {
        self.number(text.len() as u32);
        self.0.extend(text.as_bytes());
        self.0.push(0);
    }

    fn signature(&mut self, signature: &str) {
        self.0.push(signature.len() as u8);
        self.0.extend(signature.as_bytes());
        self.0.push(0);
    }

    /// An array: its length does not count the space before the first item.
    fn array(&mut self, align: usize, items: impl FnOnce(&mut Self)) {
        self.number(0);
        let length = self.0.len() - 4;
        self.align(align);
        let start = self.0.len();
        items(self);
        let size = (self.0.len() - start) as u32;
        self.0[length..length + 4].copy_from_slice(&size.to_le_bytes());
    }

    fn hint(&mut self, name: &str, signature: &str, value: impl FnOnce(&mut Self)) {
        self.align(8);
        self.text(name);
        self.signature(signature);
        value(self);
    }
}

struct Reader<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn bytes(&mut self, length: usize) -> Option<&'a [u8]> {
        let end = self.at.checked_add(length)?;
        let bytes = self.data.get(self.at..end)?;
        self.at = end;
        Some(bytes)
    }

    fn number(&mut self) -> Option<u32> {
        self.at = self.at.next_multiple_of(4);
        Some(u32::from_le_bytes(self.bytes(4)?.try_into().ok()?))
    }

    fn text(&mut self) -> Option<String> {
        let length = self.number()? as usize;
        let text = std::str::from_utf8(self.bytes(length)?).ok()?.to_owned();
        self.bytes(1)?;
        Some(text)
    }

    fn signature(&mut self) -> Option<String> {
        let length = usize::from(*self.bytes(1)?.first()?);
        let text = std::str::from_utf8(self.bytes(length)?).ok()?.to_owned();
        self.bytes(1)?;
        Some(text)
    }
}

/// The address of the session bus: a path, or an abstract name.
fn dial() -> Result<UnixStream> {
    let fallback = || format!("unix:path={}/bus", std::env::var("XDG_RUNTIME_DIR").unwrap_or_default());
    let addresses =
        std::env::var("DBUS_SESSION_BUS_ADDRESS").ok().filter(|text| !text.is_empty()).unwrap_or_else(fallback);
    let mut last = Error::other("no address of a session bus");
    for address in addresses.split(';').filter_map(|address| address.strip_prefix("unix:")) {
        for (key, value) in address.split(',').filter_map(|part| part.split_once('=')) {
            let result = match key {
                "path" => UnixStream::connect(value),
                "abstract" => {
                    SocketAddr::from_abstract_name(value).and_then(|address| UnixStream::connect_addr(&address))
                }
                _ => continue,
            };
            match result {
                Ok(stream) => return Ok(stream),
                Err(error) => last = error,
            }
        }
    }
    Err(last)
}

fn read_message(stream: &mut UnixStream) -> Result<Message> {
    let mut head = [0; 16];
    stream.read_exact(&mut head)?;
    let number = |at: usize| u32::from_le_bytes([head[at], head[at + 1], head[at + 2], head[at + 3]]) as usize;
    let (length, fields) = (number(4), number(12));
    if head[0] != b'l' || length > MAX_MESSAGE || fields > MAX_MESSAGE {
        return Err(Error::other("unknown D-Bus message"));
    }
    let mut rest = vec![0; fields.next_multiple_of(8) + length];
    stream.read_exact(&mut rest)?;
    let mut message = Message {
        kind: head[1],
        reply: 0,
        member: String::new(),
        sender: String::new(),
        signature: String::new(),
        body: rest.split_off(fields.next_multiple_of(8)),
    };
    let mut reader = Reader { data: &rest[..fields], at: 0 };
    let mut field = || {
        reader.at = reader.at.next_multiple_of(8);
        let code = *reader.bytes(1)?.first()?;
        match (code, reader.signature()?.as_str()) {
            (3, "s") => message.member = reader.text()?,
            (7, "s") => message.sender = reader.text()?,
            (8, "g") => message.signature = reader.signature()?,
            (5, "u") => message.reply = reader.number()?,
            (_, "s" | "o") => drop(reader.text()?),
            (_, "g") => drop(reader.signature()?),
            (_, "u") => drop(reader.number()?),
            _ => return None,
        }
        Some(())
    };
    while field().is_some() {}
    Ok(message)
}

impl Bus {
    fn call(&mut self, [server, path, member]: [&str; 3], signature: &str, body: &[u8]) -> Result<Message> {
        self.serial += 1;
        let mut out = Writer(vec![b'l', 1, 0, 1]);
        out.number(body.len() as u32);
        out.number(self.serial);
        out.array(8, |fields| {
            for (code, value) in [(1, path), (2, server), (3, member), (6, server)] {
                fields.align(8);
                fields.0.push(code);
                fields.signature(if code == 1 { "o" } else { "s" });
                fields.text(value);
            }
            if !signature.is_empty() {
                fields.align(8);
                fields.0.push(8);
                fields.signature("g");
                fields.signature(signature);
            }
        });
        out.align(8);
        out.0.extend(body);
        self.stream.write_all(&out.0)?;
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            match self.answers.recv_timeout(end.saturating_duration_since(Instant::now())) {
                Ok(answer) if answer.reply != self.serial => {}
                Ok(answer) if answer.kind == 2 => return Ok(answer),
                Ok(answer) => {
                    let text =
                        Reader { data: &answer.body, at: 0 }.text().filter(|_| answer.signature.starts_with('s'));
                    return Err(Error::other(text.unwrap_or_else(|| "the server refused it".to_owned())));
                }
                Err(RecvTimeoutError::Timeout) => return Err(std::io::ErrorKind::TimedOut.into()),
                Err(RecvTimeoutError::Disconnected) => return Err(std::io::ErrorKind::BrokenPipe.into()),
            }
        }
    }
}

struct Pixels(Vec<u8>);

const SIDE: usize = 96;
const BIG: usize = 64;
const SMALL: usize = 56;
const EDGE: usize = 3;

/// The middle of a picture, as RGB rows.
fn square(path: &Path, side: usize) -> Option<Vec<u8>> {
    let filter = format!("crop='min(iw,ih)':'min(iw,ih)',scale={side}:{side}:flags=area");
    let input = format!("file:{}", files::text(path));
    let args = ["-v", "error", "-nostdin", "-protocol_whitelist", "file", "-f", "jpeg_pipe", "-i", &input];
    let args = [&args[..], &["-frames:v", "1", "-vf", &filter, "-f", "rawvideo", "-pix_fmt", "rgb24", "-"]].concat();
    let size = side * side * 3;
    process::run("ffmpeg", &args, None, size, Duration::from_secs(5)).ok().filter(|data| data.len() == size)
}

/// The group on the top left, and over its corner, nearly as big, the person, with a clear edge between them.
fn together(group: &Path, person: &Path) -> Option<Pixels> {
    const START: usize = SIDE - SMALL;
    let (under, over) = (square(group, BIG)?, square(person, SMALL)?);
    let mut out = vec![0; SIDE * SIDE * 4];
    for y in 0..SIDE {
        for x in 0..SIDE {
            let (from, at) = if x >= START && y >= START {
                (&over, (y - START) * SMALL + x - START)
            } else if x >= BIG || y >= BIG || (x + EDGE >= START && y + EDGE >= START) {
                continue;
            } else {
                (&under, y * BIG + x)
            };
            let pixel = &mut out[(y * SIDE + x) * 4..][..4];
            pixel[..3].copy_from_slice(&from[at * 3..][..3]);
            pixel[3] = 255;
        }
    }
    Some(Pixels(out))
}

/// A picture that was asked for a moment ago.
fn arrived(path: &str, end: Instant) -> Option<PathBuf> {
    let path = Some(PathBuf::from(path)).filter(|path| !path.as_os_str().is_empty())?;
    let none = path.with_extension("none");
    while !files::exists(&path) {
        if none.exists() || Instant::now() >= end {
            return None;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Some(path)
}

impl Bridge {
    fn bus(&'static self) -> Result<Bus> {
        let mut stream = dial()?;
        stream.set_read_timeout(Some(Duration::from_secs(10)))?;
        stream.set_write_timeout(Some(Duration::from_secs(10)))?;
        let user: String = unsafe { libc::getuid() }.to_string().bytes().map(|byte| format!("{byte:02x}")).collect();
        stream.write_all(format!("\0AUTH EXTERNAL {user}\r\n").as_bytes())?;
        let mut line = Vec::new();
        while !line.ends_with(b"\n") {
            let mut byte = [0];
            stream.read_exact(&mut byte)?;
            line.push(byte[0]);
            if line.len() > 512 {
                return Err(Error::other("unknown answer of the session bus"));
            }
        }
        if !line.starts_with(b"OK ") {
            return Err(Error::other("the session bus refused the user"));
        }
        stream.write_all(b"BEGIN\r\n")?;
        stream.set_read_timeout(None)?;
        let (sender, answers) = channel();
        let reader = stream.try_clone()?;
        go(move || self.read_bus(reader, &sender));
        let mut bus = Bus { stream, serial: 0, answers };
        bus.call([BUS, "/org/freedesktop/DBus", "Hello"], "", &[])?;
        if self.profile.can.rich_notices {
            let mut rule = Writer::default();
            rule.text(&format!("type='signal',sender='{SERVER}',interface='{SERVER}',member='ActionInvoked'"));
            bus.call([BUS, "/org/freedesktop/DBus", "AddMatch"], "s", &rule.0)?;
        }
        Ok(bus)
    }

    fn read_bus(&'static self, mut stream: UnixStream, answers: &Sender<Message>) {
        while let Ok(message) = read_message(&mut stream) {
            if message.kind == 4 {
                if message.member == "ActionInvoked" && message.signature == "us" {
                    // Behind the notice, whose number may not be here yet.
                    self.sends.push("notify", move || self.clicked(&message));
                }
            } else if answers.send(message).is_err() {
                return;
            }
        }
    }

    fn clicked(&'static self, message: &Message) {
        let mut body = Reader { data: &message.body, at: 0 };
        let (Some(number), Some(action)) = (body.number(), body.text()) else { return };
        let mut kept = lock(&self.notices.kept);
        // A server that started again counts from 1 again, under a new name.
        if action != "default" || kept.get(&number).is_none_or(|[_, _, server]| *server != message.sender) {
            return;
        }
        if let Some([chat, id, _]) = kept.remove(&number) {
            self.emit(&Event::Plain("notify_open", obj! {"chat": chat, "id": id}));
        }
    }

    pub fn notify(&'static self, cmd: &Cmd) {
        let rich = self.profile.can.rich_notices;
        let (mut icon, mut faces) = (cmd.icon.clone(), None);
        if rich {
            let end = Instant::now() + Duration::from_secs(3);
            let (person, group) = (arrived(&cmd.icon, end), arrived(&cmd.path, end));
            if let (Some(person), Some(group)) = (&person, &group) {
                faces = together(group, person);
            }
            icon = group.or(person).map(|path| files::text(&path)).unwrap_or_default();
        }
        let mut body = Writer::default();
        body.text(&cmd.app);
        body.number(0);
        body.text(&icon);
        body.text(&cmd.title);
        body.text(&cmd.text);
        body.array(4, |actions| {
            if rich && !cmd.chat.is_empty() {
                actions.text("default");
                actions.text(self.profile.notice_action);
            }
        });
        body.array(8, |hints| {
            if rich {
                hints.hint("suppress-sound", "b", |value| value.number(cmd.quiet.into()));
                // The window is the app's, not this program's.
                hints.hint("sender-pid", "x", |value| {
                    value.align(8);
                    value.0.extend(i64::from(unsafe { libc::getppid() }).to_le_bytes());
                });
                if !icon.is_empty() {
                    hints.hint("image-path", "s", |value| value.text(&icon));
                }
                if let Some(Pixels(data)) = &faces {
                    hints.hint("image-data", "(iiibiiay)", |value| {
                        value.align(8);
                        for number in [SIDE, SIDE, SIDE * 4, 1, 8, 4] {
                            value.number(number as u32);
                        }
                        value.array(1, |bytes| bytes.0.extend(data));
                    });
                }
                if !cmd.quiet {
                    hints.hint("sound-name", "s", |value| value.text("message-new-instant"));
                }
            }
            if !cmd.exec.is_empty() {
                hints.hint("omarchy-exec-argv", "s", |value| value.text(&cmd.exec));
            }
        });
        body.number(u32::MAX);
        match self.show(&body.0) {
            Ok(answer) => {
                if let Some(number) =
                    (Reader { data: &answer.body, at: 0 }).number().filter(|_| rich && !cmd.chat.is_empty())
                {
                    let mut kept = lock(&self.notices.kept);
                    while kept.len() >= MAX_KEPT {
                        kept.pop_first();
                    }
                    kept.insert(number, [cmd.chat.clone(), cmd.id.clone(), answer.sender]);
                }
            }
            Err(error) => log::warn!("notify: {error}"),
        }
    }

    fn show(&'static self, body: &[u8]) -> Result<Message> {
        let mut bus = lock(&self.notices.bus);
        loop {
            let fresh = bus.is_none();
            let current = match &mut *bus {
                Some(current) => current,
                None => bus.insert(self.bus()?),
            };
            match current.call([SERVER, "/org/freedesktop/Notifications", "Notify"], "susssasa{sv}i", body) {
                Err(error) if error.kind() == std::io::ErrorKind::BrokenPipe => {
                    *bus = None;
                    if fresh {
                        return Err(error);
                    }
                }
                result => return result,
            }
        }
    }
}
