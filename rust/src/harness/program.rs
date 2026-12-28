//! A harness as a running program: what it prints, line by line, and a way to end it with everything it started.

use crate::paths::find_program;
use std::io::{self, BufRead, BufReader, Read};
use std::os::unix::process::CommandExt;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

/// How much of what it complains about is kept.
const ERRORS: usize = 64 << 10;

pub struct Program {
    child: Child,
    pub input: Option<ChildStdin>,
    lines: Receiver<Vec<u8>>,
    errors: Arc<Mutex<Vec<u8>>>,
    /// When it last printed something.
    pub alive: Instant,
}

pub enum Line {
    Text(Vec<u8>),
    /// Nothing for now.
    Quiet,
    /// It has closed its output.
    End,
}

/// A program by its name, or why it can't be found. `HERMES_BIN=/path` and the like win.
pub fn find(name: &str) -> Result<Command, String> {
    let variable = format!("{}_BIN", name.to_uppercase().replace('-', "_"));
    let path = if name.contains('/') { Some(crate::paths::places().named(name)) } else { find_program(name, &variable) };
    path.map(Command::new).ok_or(format!("{name} isn't installed, or isn't in PATH"))
}

fn pump(from: impl Read + Send + 'static, mut to: impl FnMut(Vec<u8>) -> bool + Send + 'static) {
    thread::spawn(move || {
        let mut from = BufReader::new(from);
        loop {
            let mut line = Vec::new();
            if !matches!(from.read_until(b'\n', &mut line), Ok(n) if n > 0) || !to(line) {
                return;
            }
        }
    });
}

/// Mark a child command so `board::data::Meter` attributes only processes started by this bobs instance to the right agent card.
pub fn tag_agent(command: &mut Command, agent: &str) {
    command.env("BOBS_ROOT", &crate::paths::places().root).env("BOBS_AGENT", agent);
}

impl Program {
    pub fn start(command: &mut Command, with_input: bool) -> io::Result<Self> {
        // In a session of its own, so that everything it starts can be ended with it, and nothing waits for an answer in this terminal.
        // SAFETY: this runs in the new process before the program starts, and only calls setsid, which is allowed there.
        unsafe {
            command.pre_exec(|| if libc::setsid() == -1 { Err(io::Error::last_os_error()) } else { Ok(()) });
        }
        command.stdin(if with_input { Stdio::piped() } else { Stdio::null() }).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = command.spawn()?;
        let (tell, lines) = channel();
        let errors: Arc<Mutex<Vec<u8>>> = Arc::default();
        if let Some(output) = child.stdout.take() {
            pump(output, move |line| tell.send(line).is_ok());
        }
        if let Some(output) = child.stderr.take() {
            let errors = errors.clone();
            pump(output, move |line| {
                let mut errors = errors.lock().unwrap_or_else(PoisonError::into_inner);
                errors.extend(line);
                let over = errors.len().saturating_sub(ERRORS);
                errors.drain(..over);
                true
            });
        }
        Ok(Program { input: child.stdin.take(), child, lines, errors, alive: Instant::now() })
    }

    /// The next line. Waits a second for it at most.
    pub fn line(&mut self) -> Line {
        match self.lines.recv_timeout(Duration::from_secs(1)) {
            Ok(line) => {
                self.alive = Instant::now();
                Line::Text(line)
            }
            Err(RecvTimeoutError::Timeout) => Line::Quiet,
            Err(RecvTimeoutError::Disconnected) => Line::End,
        }
    }

    /// The end of what it complained about.
    pub fn errors(&self) -> String {
        // It may have only just been written.
        thread::sleep(Duration::from_millis(50));
        String::from_utf8_lossy(&self.errors.lock().unwrap_or_else(PoisonError::into_inner)).into_owned()
    }

    /// Let it finish: nothing more comes. One that's still there after `patience` is ended. Returns its exit code.
    pub fn finish(mut self, patience: Duration) -> Option<i32> {
        drop(self.input.take());
        let asked = Instant::now();
        while asked.elapsed() < patience {
            match self.child.try_wait() {
                Ok(None) => thread::sleep(Duration::from_millis(20)),
                Ok(Some(status)) => return status.code(),
                Err(_) => break,
            }
        }
        None // dropping it ends it
    }
}

impl Drop for Program {
    /// Ask its whole group to stop, and make it stop after five seconds.
    fn drop(&mut self) {
        for signal in [libc::SIGTERM, libc::SIGKILL] {
            if !matches!(self.child.try_wait(), Ok(None)) {
                return;
            }
            if let Ok(group) = libc::pid_t::try_from(self.child.id()) {
                // SAFETY: killpg only sends a signal. The child leads this group and hasn't been waited for, so the number is its own.
                unsafe { libc::killpg(group, signal) };
            }
            let asked = Instant::now();
            while asked.elapsed() < Duration::from_secs(5) && matches!(self.child.try_wait(), Ok(None)) {
                thread::sleep(Duration::from_millis(20));
            }
        }
    }
}
