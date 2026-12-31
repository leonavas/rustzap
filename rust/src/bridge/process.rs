use std::fs::File;
use std::io::{Error, ErrorKind, Read as _, Result, Write as _};
use std::os::fd::{AsRawFd as _, OwnedFd};
use std::os::unix::process::CommandExt as _;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// The app may hand down a lock's descriptor. It must stay open here, and not reach mpv or ffmpeg.
pub fn keep_descriptors_private() {
    let Ok(entries) = std::fs::read_dir("/proc/self/fd") else { return };
    for entry in entries.flatten() {
        if let Some(fd) = entry.file_name().to_str().and_then(|name| name.parse::<i32>().ok()).filter(|fd| *fd > 2) {
            unsafe {
                let flags = libc::fcntl(fd, libc::F_GETFD);
                if flags >= 0 {
                    libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC);
                }
            }
        }
    }
}

/// The kernel ties the signal to the thread that spawns: that thread must also wait for the child.
pub fn spawn(command: &mut Command) -> Result<Child> {
    let parent = std::process::id();
    unsafe {
        command.pre_exec(move || {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL);
            if libc::getppid() as u32 != parent {
                return Err(Error::from(ErrorKind::NotFound));
            }
            Ok(())
        });
    }
    command.spawn()
}

pub fn run(program: &str, args: &[&str], input: Option<&[u8]>, max_output: usize, limit: Duration) -> Result<Vec<u8>> {
    output(program, args, input, false, max_output, limit)
}

/// What the program writes to its error stream.
pub fn errors_of(program: &str, args: &[&str], max_output: usize, limit: Duration) -> Result<String> {
    output(program, args, None, true, max_output, limit).map(|text| String::from_utf8_lossy(&text).into_owned())
}

fn output(
    program: &str,
    args: &[&str],
    input: Option<&[u8]>,
    errors: bool,
    max_output: usize,
    limit: Duration,
) -> Result<Vec<u8>> {
    let deadline = Instant::now() + limit;
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(if errors { Stdio::null() } else { Stdio::piped() })
        .stderr(if errors { Stdio::piped() } else { Stdio::null() });
    let mut child = spawn(&mut command)?;
    let stdin = child.stdin.take();
    let from: Option<OwnedFd> = child.stdout.take().map(Into::into).or(child.stderr.take().map(Into::into));
    let result = std::thread::scope(|scope| {
        if let (Some(mut stdin), Some(input)) = (stdin, input) {
            let _ =
                std::thread::Builder::new().stack_size(64 << 10).spawn_scoped(scope, move || stdin.write_all(input));
        }
        let read = from.map_or(Ok(Vec::new()), |from| collect(from.into(), max_output, deadline));
        if read.is_err() {
            let _ = child.kill();
        }
        read
    });
    let ended = wait(&mut child, deadline);
    let output = result?;
    match ended? {
        status if status.success() => Ok(output),
        status => Err(Error::other(format!("{program}: {status}"))),
    }
}

fn collect(mut from: File, max: usize, deadline: Instant) -> Result<Vec<u8>> {
    let mut output = Vec::new();
    let mut chunk = [0; 16 << 10];
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(ErrorKind::TimedOut.into());
        }
        let mut poll = libc::pollfd { fd: from.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        let ready = unsafe { libc::poll(&mut poll, 1, left.as_millis().clamp(1, 1 << 30) as i32) };
        if ready == 0 || (ready < 0 && Error::last_os_error().kind() == ErrorKind::Interrupted) {
            continue;
        }
        match from.read(&mut chunk)? {
            0 => return Ok(output),
            read if output.len() + read > max => return Err(Error::other("too much output")),
            read => output.extend_from_slice(&chunk[..read]),
        }
    }
}

fn wait(child: &mut Child, deadline: Instant) -> Result<std::process::ExitStatus> {
    let mut pause = Duration::from_millis(1);
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            child.wait()?;
            return Err(ErrorKind::TimedOut.into());
        }
        std::thread::sleep(pause);
        pause = (pause * 2).min(Duration::from_millis(50));
    }
}
