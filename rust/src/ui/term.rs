//! The terminal itself.

use super::keys::{Decoder, Key};
use super::screen::Screen;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::sync::mpsc::Sender;
use std::thread;

// The other screen, no cursor, marked pastes, and clicks and the wheel.
const BEGIN: &[u8] = b"\x1b[?1049h\x1b[?25l\x1b[?2004h\x1b[?1000h\x1b[?1006h\x1b[2J";
const FINISH: &[u8] = b"\x1b[0m\x1b[?1006l\x1b[?1000l\x1b[?2004l\x1b[?25h\x1b[?1049l";

/// The terminal, giving every key as it's pressed and showing none. It's as before when this is dropped.
struct Raw {
    tty: File,
    before: libc::termios,
}

impl Raw {
    fn open() -> io::Result<Self> {
        let tty = File::options().read(true).write(true).open("/dev/tty")?;
        // SAFETY: termios is plain numbers, for which all zeros is a valid value, and tcgetattr only writes to it.
        let mut before: libc::termios = unsafe { std::mem::zeroed() };
        // SAFETY: the file is open and `before` lives until after the call.
        if unsafe { libc::tcgetattr(tty.as_raw_fd(), &raw mut before) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let mut raw = before;
        // SAFETY: both calls only read or write `raw`, which is a valid termios.
        let done = unsafe {
            libc::cfmakeraw(&raw mut raw);
            libc::tcsetattr(tty.as_raw_fd(), libc::TCSANOW, &raw const raw)
        };
        if done == 0 { Ok(Raw { tty, before }) } else { Err(io::Error::last_os_error()) }
    }
}

impl Drop for Raw {
    fn drop(&mut self) {
        // SAFETY: `before` is what tcgetattr gave us for this same terminal.
        unsafe { libc::tcsetattr(self.tty.as_raw_fd(), libc::TCSANOW, &raw const self.before) };
    }
}

/// What comes from the terminal.
#[derive(Debug)]
pub enum Input {
    Key(Key),
    Size(usize, usize),
    /// The window was closed.
    Gone,
}

pub struct Terminal {
    raw: Raw,
    colors: bool,
}

impl Terminal {
    pub fn open() -> io::Result<Self> {
        let raw = Raw::open()?;
        let var = |name| std::env::var(name).unwrap_or_default();
        let colors = var("TERM").contains("256") || !var("COLORTERM").is_empty();
        let mut terminal = Terminal { raw, colors };
        terminal.raw.tty.write_all(BEGIN)?;
        Ok(terminal)
    }

    pub fn size(&self) -> (usize, usize) {
        size(&self.raw.tty)
    }

    /// Send keys and new sizes from a thread of its own.
    pub fn listen<T: From<Input> + Send + 'static>(&self, tell: Sender<T>) -> io::Result<()> {
        let mut tty = self.raw.tty.try_clone()?;
        thread::spawn(move || {
            let (mut decoder, mut known, mut buffer) = (Decoder::default(), size(&tty), [0; 4096]);
            loop {
                let mut wait = libc::pollfd { fd: tty.as_raw_fd(), events: libc::POLLIN, revents: 0 };
                // SAFETY: `wait` is one valid pollfd and lives until after the call.
                let ready = unsafe { libc::poll(&raw mut wait, 1, if decoder.is_waiting() { 40 } else { 150 }) };
                let now = size(&tty);
                if now != known {
                    known = now;
                    if tell.send(Input::Size(now.0, now.1).into()).is_err() {
                        return;
                    }
                }
                let keys = if ready > 0 {
                    match tty.read(&mut buffer) {
                        Ok(0) | Err(_) => return drop(tell.send(Input::Gone.into())),
                        Ok(n) => decoder.add(&buffer[..n]),
                    }
                } else {
                    decoder.flush()
                };
                for key in keys {
                    if tell.send(Input::Key(key).into()).is_err() {
                        return;
                    }
                }
            }
        });
        Ok(())
    }

    pub fn show(&mut self, screen: &mut Screen) -> io::Result<()> {
        let out = screen.changes(self.colors);
        if out.is_empty() { Ok(()) } else { self.raw.tty.write_all(out.as_bytes()) }
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = self.raw.tty.write_all(FINISH);
    }
}

fn size(tty: &File) -> (usize, usize) {
    let mut size = libc::winsize { ws_row: 0, ws_col: 0, ws_xpixel: 0, ws_ypixel: 0 };
    // SAFETY: TIOCGWINSZ writes one winsize, and `size` lives until after the call.
    unsafe { libc::ioctl(tty.as_raw_fd(), libc::TIOCGWINSZ, &raw mut size) };
    if size.ws_col == 0 || size.ws_row == 0 { (80, 24) } else { (size.ws_col.into(), size.ws_row.into()) }
}
