//! Runs a command-line agent and reads what it reports, one line of JSON at a time.

use bobs_proto::Stop;
use bobs_proto::json::{self, Value};
use std::collections::VecDeque;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel, sync_channel};
use std::thread;
use std::time::{Duration, Instant};

const MAX_LINE: u64 = 64 << 20;
/// How long it gets to end by itself after being asked to.
const GRACE: Duration = Duration::from_secs(3);

/// Where a program is. A desktop session may not have your shell's PATH, so the usual places are tried too.
pub fn find(name: &str, given: Option<&str>) -> Result<PathBuf, String> {
    let home = std::env::home_dir().unwrap_or_default();
    if let Some(given) = given {
        let path = given.strip_prefix("~/").map_or_else(|| PathBuf::from(given), |rest| home.join(rest));
        return if path.is_file() { Ok(path) } else { Err(format!("{} isn't there", path.display())) };
    }
    std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .chain([home.join(".local/bin"), "/usr/local/bin".into(), "/usr/bin".into(), "/usr/lib/chatgpt/resources".into()])
        .map(|dir| dir.join(name))
        .find(|p| p.is_absolute() && p.is_file())
        .ok_or_else(|| format!("{name} isn't installed"))
}

pub enum Finish {
    Exited(ExitStatus),
    Stopped,
    TimedOut,
}

pub struct Done {
    pub finish: Finish,
    /// The end of what it said on its error output.
    pub errors: String,
}

/// The environment variable that says which run a process belongs to.
const RUN: &str = "BOBS_RUN";

/// End what's left of runs that a daemon was killed in, so it can't go on next to whoever takes over.
/// Only processes that carry one of these marks are touched. A run that ends normally leaves nothing.
pub fn end_leftovers(marks: &[String]) {
    let marks: Vec<_> = marks.iter().map(|m| format!("{RUN}={m}").into_bytes()).collect();
    let ours = |pid: &libc::pid_t| {
        let environment = std::fs::read(format!("/proc/{pid}/environ")).unwrap_or_default();
        environment.split(|b| *b == 0).any(|v| marks.iter().any(|m| m == v))
    };
    let end = Instant::now() + GRACE;
    while !marks.is_empty() && Instant::now() < end {
        let all = std::fs::read_dir("/proc").into_iter().flatten().flatten();
        let pids = all.filter_map(|e| e.file_name().to_str()?.parse().ok());
        let left: Vec<libc::pid_t> = pids.filter(|pid| u32::try_from(*pid) != Ok(std::process::id()) && ours(pid)).collect();
        if left.is_empty() {
            return;
        }
        for pid in left {
            // SAFETY: a plain system call, on a process that was just seen to belong to one of these runs.
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }
        thread::sleep(Duration::from_millis(10)); // then look again: it may have started another one meanwhile
    }
}

/// Run `command` in `folder` with `input`, and give every line of JSON it prints to `line`.
pub fn run(
    command: Command,
    folder: &Path,
    mark: &str,
    input: &str,
    time: Duration,
    stop: &Stop,
    line: &mut dyn FnMut(&Value),
) -> io::Result<Done> {
    // Anything that isn't JSON is chatter.
    run_lines(command, folder, mark, input, time, stop, &mut |data| drop(json::from_slice(data).map(|value| line(&value))))
}

/// The same with every line as it is.
pub fn run_lines(
    command: Command,
    folder: &Path,
    mark: &str,
    input: &str,
    time: Duration,
    stop: &Stop,
    line: &mut dyn FnMut(&[u8]),
) -> io::Result<Done> {
    let (say, says) = channel();
    let _ = say.send(input.as_bytes().to_vec());
    drop(say);
    talk(command, folder, mark, says, time, stop, line)
}

/// The same with input that's still being written while it runs. The input ends when the other side of `says` is dropped.
pub fn talk(
    mut command: Command,
    folder: &Path,
    mark: &str,
    says: Receiver<Vec<u8>>,
    time: Duration,
    stop: &Stop,
    line: &mut dyn FnMut(&[u8]),
) -> io::Result<Done> {
    for (name, _) in std::env::vars_os() {
        // The daemon may have been started from a shell that points these at another model or account.
        let text = name.to_string_lossy();
        let other = ["ANTHROPIC_", "CLAUDE", "OPENAI_", "CODEX_"].iter().any(|p| text.starts_with(p));
        if other && !matches!(&*text, "CLAUDE_CONFIG_DIR" | "CODEX_HOME") {
            command.env_remove(&name);
        }
    }
    command.env(RUN, mark).current_dir(folder).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).process_group(0);
    ends_with_us(&mut command);
    let mut child = Group(command.spawn()?);
    if let Some(mut to) = child.0.stdin.take() {
        thread::spawn(move || says.iter().try_for_each(|data| to.write_all(&data)));
    }
    let stderr = child.0.stderr.take();
    let errors = thread::spawn(move || stderr.map(last_part).unwrap_or_default());
    let (tell, heard) = sync_channel(256);
    if let Some(out) = child.0.stdout.take() {
        thread::spawn(move || {
            let mut out = BufReader::new(out);
            let mut data = Vec::new();
            while out.by_ref().take(MAX_LINE).read_until(b'\n', &mut data).is_ok_and(|n| n > 0) {
                if tell.send(std::mem::take(&mut data)).is_err() {
                    return;
                }
            }
        });
    }
    let end = Instant::now() + time;
    let mut exited: Option<(ExitStatus, Instant)> = None;
    let finish = loop {
        if stop.is_stopped() {
            break Finish::Stopped;
        }
        if Instant::now() >= end {
            break Finish::TimedOut;
        }
        match heard.recv_timeout(Duration::from_millis(50)) {
            Ok(data) => {
                line(&data);
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => thread::sleep(Duration::from_millis(5)),
            Err(RecvTimeoutError::Timeout) => {}
        }
        // Something it left running can hold its output open, so its own end counts, not the end of the output.
        if let Some((status, at)) = exited {
            if at.elapsed() > Duration::from_millis(100) {
                break Finish::Exited(status);
            }
        } else if let Some(status) = child.0.try_wait()? {
            exited = Some((status, Instant::now()));
        }
    };
    child.end();
    let errors = if errors.is_finished() || !matches!(finish, Finish::Stopped) { wait_a_little(errors) } else { String::new() };
    Ok(Done { finish, errors })
}

/// If the daemon dies, nobody watches this program any more, so it should end too. That goes for the thread that starts it as
/// well, so that has to be one that waits for it.
pub fn ends_with_us(command: &mut Command) {
    // SAFETY: the closure only makes one system call, which is allowed between fork and exec, and touches no memory.
    unsafe {
        command.pre_exec(|| {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
            Ok(())
        });
    }
}

/// What a thread that reads a program's errors has got. Something the program left running can keep it from ending.
pub fn wait_a_little(thread: thread::JoinHandle<String>) -> String {
    let end = Instant::now() + Duration::from_millis(500);
    while !thread.is_finished() && Instant::now() < end {
        thread::sleep(Duration::from_millis(5));
    }
    if thread.is_finished() { thread.join().unwrap_or_default() } else { String::new() }
}

fn last_part(mut from: impl Read) -> String {
    let (mut kept, mut buffer) = (VecDeque::new(), [0; 4096]);
    while let Ok(n @ 1..) = from.read(&mut buffer) {
        kept.extend(&buffer[..n]);
        kept.drain(..kept.len().saturating_sub(4000));
    }
    String::from_utf8_lossy(kept.make_contiguous()).into_owned()
}

/// A program and everything it started. All of it ends when this is dropped.
struct Group(Child);

impl Group {
    fn signal(&self, signal: libc::c_int) {
        if let Ok(id) = libc::pid_t::try_from(self.0.id()) {
            // SAFETY: a plain system call. The group is ours: `process_group(0)` made it.
            unsafe { libc::kill(-id, signal) };
        }
    }

    fn end(&mut self) {
        self.signal(libc::SIGTERM);
        let end = Instant::now() + GRACE;
        while matches!(self.0.try_wait(), Ok(None)) && Instant::now() < end {
            thread::sleep(Duration::from_millis(10));
        }
        self.signal(libc::SIGKILL);
        let _ = self.0.wait();
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(None)) {
            self.end();
        }
    }
}
