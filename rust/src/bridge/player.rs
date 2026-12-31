//! Audio plays through one idle `mpv`, driven over its JSON socket.

use std::io::{BufRead as _, BufReader, Error, Read as _, Result, Write as _};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::mpsc::sync_channel;
use std::time::{Duration, Instant};

use crate::bridge::dialect::Cmd;
use crate::bridge::engine::Bridge;
use crate::bridge::event::Event;
use crate::bridge::files;
use crate::bridge::json::Value;
use crate::bridge::json::obj;
use crate::bridge::out::lock;
use crate::bridge::queue::go;
use crate::bridge::time::now_ms;

const MOST_EACH: Duration = Duration::from_millis(250);
const MAX_LINE: u64 = 1 << 20;

#[derive(Default)]
pub struct Player(Mutex<State>);

#[derive(Default)]
struct State {
    running: Option<Running>,
    chat: String,
    /// Empty when nothing plays.
    id: String,
    seek_to: f64,
    pos: f64,
    length: f64,
    paused: bool,
    told: Option<Instant>,
}

struct Running {
    pid: u32,
    folder: PathBuf,
    socket: UnixStream,
}

impl State {
    fn send(&mut self, command: Vec<Value>) {
        if let Some(running) = &mut self.running {
            let line = format!("{}\n", obj! {"command": command});
            if let Err(error) = running.socket.write_all(line.as_bytes()) {
                log::warn!("player: {error}");
            }
        }
    }

    fn set(&mut self, name: &str, value: impl Into<Value>) {
        self.send(vec!["set_property".into(), name.into(), value.into()]);
    }

    fn seek(&mut self, to: f64) {
        self.send(vec!["seek".into(), to.into(), "absolute".into()]);
    }

    fn stop(&mut self) {
        self.id.clear();
        self.send(vec!["stop".into()]);
    }
}

fn tell(bridge: &'static Bridge, event: Value) {
    bridge.emit(&Event::Plain("player", event));
}

/// On each change of state, and some times each second while it plays.
fn tell_place(bridge: &'static Bridge, state: &mut State, at_once: bool) {
    if state.id.is_empty() || (!at_once && state.told.is_some_and(|told| told.elapsed() < MOST_EACH)) {
        return;
    }
    state.told = Some(Instant::now());
    tell(
        bridge,
        obj! {"chat": &state.chat, "id": &state.id, "pos": state.pos, "dur": state.length, "playing": !state.paused},
    );
}

impl Player {
    pub fn expire(&self, chat: &str, ids: &[String]) {
        let mut state = lock(&self.0);
        if state.chat == chat && ids.contains(&state.id) {
            state.stop();
        }
    }

    pub fn quit(&self) {
        if let Some(running) = lock(&self.0).running.take() {
            unsafe { libc::kill(running.pid as i32, libc::SIGKILL) };
            let _ = std::fs::remove_dir_all(running.folder);
        }
    }
}

/// In the folder of the session, which only the user can enter: in `/tmp` somebody else could take the name first.
fn socket_folder(prefix: &str) -> Result<PathBuf> {
    let base = std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|dir| !dir.is_empty())
        .map_or_else(std::env::temp_dir, PathBuf::from);
    let folder = base.join(format!("{prefix}{:x}{:x}", std::process::id(), now_ms()));
    std::os::unix::fs::DirBuilderExt::mode(&mut std::fs::DirBuilder::new(), 0o700).create(&folder)?;
    Ok(folder)
}

fn connect(socket: &Path) -> Result<UnixStream> {
    let mut last = Error::other("mpv did not start");
    for _ in 0..50 {
        match UnixStream::connect(socket) {
            Ok(stream) => return Ok(stream),
            Err(error) => last = error,
        }
        std::thread::sleep(Duration::from_millis(40));
    }
    Err(last)
}

impl Bridge {
    pub fn play(&'static self, cmd: Cmd) {
        self.sends.push("player", move || {
            self.player_command(&cmd);
            if cmd.c == "play" && (self.profile.can.played_on_play || cmd.action == "receipt") {
                self.mark_played(&cmd.chat, &cmd.id);
            }
        });
    }

    /// The file of the message, whatever path the command has.
    fn audio_file(&'static self, chat: &str, id: &str) -> Option<String> {
        let mime = self.db.one(
            "SELECT mime FROM messages JOIN media USING (chat, id) WHERE chat = ? AND id = ? AND {live}",
            [chat, id],
            |row| row.get::<_, String>(0),
        )?;
        let path = self.media_file(chat, id, &mime);
        files::seen(&path).then(|| files::text(&path))
    }

    fn player_command(&'static self, cmd: &Cmd) {
        if cmd.c == "play" {
            let failed =
                |error: &str| tell(self, obj! {"chat": &cmd.chat, "id": &cmd.id, "playing": false, "error": error});
            let Some(path) = self.audio_file(&cmd.chat, &cmd.id) else { return failed("unavailable") };
            if lock(&self.player.0).running.is_none()
                && let Err(error) = self.start_player()
            {
                log::warn!("player: {error}");
                return failed("unavailable");
            }
            let mut state = lock(&self.player.0);
            let pos = if cmd.pos.is_finite() { cmd.pos.max(0.0) } else { 0.0 };
            (state.chat, state.id) = (cmd.chat.clone(), cmd.id.clone());
            (state.seek_to, state.pos, state.length) = (pos, pos, 0.0);
            state.send(vec!["loadfile".into(), path.into(), "replace".into()]);
            state.set("speed", if cmd.speed > 0.0 { cmd.speed } else { 1.0 });
            state.set("pause", false);
            return;
        }
        let mut state = lock(&self.player.0);
        match cmd.c.as_str() {
            "pause" => state.set("pause", true),
            "resume" => state.set("pause", false),
            "seek" => {
                state.seek(cmd.pos);
                state.pos = cmd.pos;
                tell_place(self, &mut state, true);
            }
            "speed" => state.set("speed", cmd.speed),
            _ => state.stop(),
        }
    }

    fn start_player(&'static self) -> Result<()> {
        let folder = socket_folder(self.profile.player_folder)?;
        let socket = folder.join("mpv.sock");
        let mut command = Command::new("mpv");
        // Only the file that it gets: no youtube-dl, no playlist that points elsewhere.
        command
            .args([
                "--idle=yes",
                "--no-video",
                "--no-config",
                "--no-terminal",
                "--really-quiet",
                "--audio-display=no",
                "--ytdl=no",
            ])
            .args(["--load-unsafe-playlists=no", "--access-references=no"])
            .arg(format!("--input-ipc-server={}", files::text(&socket)))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let (sender, started) = sync_channel(1);
        let own = folder.clone();
        // This thread stays for as long as mpv: the kernel ends mpv when the thread that started it ends.
        go(move || match crate::bridge::process::spawn(&mut command) {
            Ok(mut child) => {
                let pid = child.id();
                let _ = sender.send(Ok(pid));
                let _ = child.wait();
                let mut state = lock(&self.player.0);
                if state.running.as_ref().is_some_and(|running| running.pid == pid) {
                    state.running = None;
                    if !state.id.is_empty() {
                        tell(
                            self,
                            obj! {"chat": &state.chat, "id": &state.id, "playing": false, "error": "unavailable"},
                        );
                        state.id.clear();
                    }
                }
                drop(state);
                let _ = std::fs::remove_dir_all(own);
            }
            Err(error) => {
                let _ = std::fs::remove_dir_all(own);
                let _ = sender.send(Err(error));
            }
        });
        let pid = started.recv().map_err(Error::other)??;
        let stream = connect(&socket).and_then(|stream| Ok((stream.try_clone()?, stream)));
        let (reader, stream) = match stream {
            Ok(both) => both,
            Err(error) => {
                unsafe { libc::kill(pid as i32, libc::SIGKILL) };
                return Err(error);
            }
        };
        let mut state = lock(&self.player.0);
        state.running = Some(Running { pid, folder, socket: stream });
        for (index, name) in ["time-pos", "duration", "pause"].into_iter().enumerate() {
            state.send(vec!["observe_property".into(), (index as i64 + 1).into(), name.into()]);
        }
        drop(state);
        go(move || self.follow_player(reader));
        Ok(())
    }

    fn follow_player(&'static self, reader: UnixStream) {
        let mut reader = BufReader::with_capacity(4 << 10, reader);
        let mut line = String::new();
        while reader.by_ref().take(MAX_LINE).read_line(&mut line).is_ok_and(|length| length > 0) {
            if let Some(event) = Value::parse(line.trim_end()) {
                self.player_event(&event);
            }
            line.clear();
        }
    }

    fn player_event(&'static self, event: &Value) {
        let mut state = lock(&self.player.0);
        match event.str("event") {
            "file-loaded" => {
                let to = std::mem::take(&mut state.seek_to);
                if to > 0.0 {
                    state.seek(to);
                }
            }
            "property-change" => match (event.str("name"), event.float("data"), event.get("data")) {
                ("time-pos", Some(pos), _) => {
                    state.pos = pos;
                    tell_place(self, &mut state, false);
                }
                ("duration", Some(length), _) => state.length = length,
                ("pause", _, Some(Value::Bool(paused))) => {
                    state.paused = *paused;
                    tell_place(self, &mut state, true);
                }
                _ => {}
            },
            "end-file" if !state.id.is_empty() => match event.str("reason") {
                "error" => {
                    tell(self, obj! {"chat": &state.chat, "id": &state.id, "playing": false, "error": "unavailable"});
                    state.id.clear();
                }
                "stop" => {}
                reason => {
                    let ended = reason == "eof";
                    tell(
                        self,
                        obj! {"chat": &state.chat, "id": &state.id, "pos": 0, "dur": state.length, "playing": false, "ended": ended},
                    );
                    if ended {
                        state.id.clear();
                    }
                }
            },
            _ => {}
        }
    }
}
