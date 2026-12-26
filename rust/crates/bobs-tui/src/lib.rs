//! The board. It only talks to the daemon, and only shows what the daemon says.
//!
//! [`app`] decides what a key or a message does, [`view`] draws the result, and both can be tested without a terminal.
//! [`term`] and [`system`] are the only parts that touch the computer.

mod app;
mod browse;
mod clipboard;
mod jobs;
mod keys;
mod model;
mod screen;
mod skills;
mod swap;
mod system;
mod term;
mod text;
mod view;

pub use term::ask_hidden;

use app::{App, Do, Msg};
use bobs_proto::{Card, CardKind, Reply, Request};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// How many events of a project's past the board loads.
const RECENT: usize = 50_000;
const RETRY: Duration = Duration::from_secs(1);

/// How the board reaches the daemon.
pub trait Daemon: Send + Sync + 'static {
    fn ask(&self, request: &Request) -> Result<Reply, String>;
    /// The answers as they come. An answer that's an error ends them.
    fn stream(&self, request: &Request) -> Result<Box<dyn Iterator<Item = Result<Reply, String>>>, String>;
}

/// Show the board until the owner quits. The work goes on without it.
/// `folder` is offered for a new project.
pub fn run(daemon: Arc<dyn Daemon>, project: Option<String>, folder: Option<String>) -> Result<(), String> {
    let mut terminal = term::Terminal::open().map_err(|e| format!("the board needs a terminal: {e}"))?;
    let (tell, messages) = channel();
    let (width, height) = terminal.size();
    let mut app = App::new(width, height, project, folder);
    // Which project's events are wanted now. Threads for an earlier one see that it moved on, and end.
    let current = Arc::new(AtomicU64::new(0));
    let process = Arc::new(AtomicU32::new(0));
    let (work, asks) = channel::<(Request, app::Purpose)>();
    {
        let (daemon, tell) = (daemon.clone(), tell.clone());
        thread::spawn(move || {
            for (request, purpose) in asks {
                let answer = daemon.ask(&request);
                if tell.send(Msg::Answer(purpose, answer)).is_err() {
                    return;
                }
            }
        });
    }
    {
        let (daemon, tell) = (daemon.clone(), tell.clone());
        let process = process.clone();
        thread::spawn(move || overviews(&*daemon, &tell, &process));
    }
    terminal.listen(tell.clone()).map_err(|e| e.to_string())?;
    system::watch(tell.clone(), process);

    let mut screen = screen::Screen::new(width, height);
    let mut todo = app.start();
    loop {
        for what in todo.drain(..) {
            match what {
                Do::Quit => return Ok(()),
                Do::Paste { selected } => {
                    let tell = tell.clone();
                    thread::spawn(move || drop(tell.send(Msg::Pasted(clipboard::read(selected)))));
                }
                Do::Ask(request, purpose) if takes_a_moment(&request) => {
                    let (daemon, tell) = (daemon.clone(), tell.clone());
                    thread::spawn(move || drop(tell.send(Msg::Answer(purpose, daemon.ask(&request)))));
                }
                Do::Ask(request, purpose) => drop(work.send((request, purpose))),
                Do::Open(project) => {
                    let mine = current.fetch_add(1, Ordering::SeqCst) + 1;
                    app.generation = mine;
                    let (daemon, tell, current) = (daemon.clone(), tell.clone(), current.clone());
                    thread::spawn(move || events(&*daemon, &tell, &project, mine, &current));
                }
            }
        }
        app.now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
        if (app.width, app.height) != (screen.width, screen.height) {
            screen = screen::Screen::new(app.width, app.height);
        }
        view::draw(&mut app, &mut screen);
        terminal.show(&mut screen).map_err(|e| e.to_string())?;
        // The clock shows seconds, so wait for the next one at most.
        let mut message = match messages.recv_timeout(Duration::from_millis(1000 - app.now % 1000)) {
            Ok(message) => Some(message),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
        };
        // Take what else has arrived before drawing again, but not for so long that a key would feel slow.
        let start = Instant::now();
        while let Some(m) = message {
            todo.extend(app.on(m));
            message = if start.elapsed() < Duration::from_millis(8) { messages.try_recv().ok() } else { None };
        }
    }
}

/// Whether nothing else should wait for the answer, such as stopping an agent. The others are done in the order they're asked:
/// the first card that's added leads, for example.
fn takes_a_moment(request: &Request) -> bool {
    matches!(
        request,
        Request::Discover
            | Request::OfferSkills { .. }
            | Request::CardModels { .. }
            | Request::Models { .. }
            | Request::AddCard { card: Card { kind: CardKind::OpenRouter(_), .. } }
            | Request::ChangeCard { kind: CardKind::OpenRouter(_), .. }
    )
}

fn overviews(daemon: &dyn Daemon, tell: &Sender<Msg>, process: &AtomicU32) {
    loop {
        if let Ok(replies) = daemon.stream(&Request::Overview { follow: true }) {
            for reply in replies.map_while(Result::ok) {
                if let Reply::Overview(overview) = reply {
                    process.store(overview.daemon, Ordering::Relaxed);
                    if tell.send(Msg::Overview(overview)).is_err() {
                        return;
                    }
                }
            }
        }
        process.store(0, Ordering::Relaxed);
        if tell.send(Msg::DaemonGone).is_err() {
            return;
        }
        thread::sleep(RETRY);
    }
}

/// Pass on a project's events: its past, then what happens. Starts over whenever the connection is lost.
fn events(daemon: &dyn Daemon, tell: &Sender<Msg>, project: &str, mine: u64, current: &AtomicU64) {
    let wanted = || current.load(Ordering::SeqCst) == mine;
    while wanted() {
        let request = Request::Watch { project: project.into(), run: None, after: None, recent: Some(RECENT) };
        if let Ok(replies) = daemon.stream(&request) {
            if tell.send(Msg::StartOver(mine)).is_err() {
                return;
            }
            for reply in replies.map_while(Result::ok) {
                if !wanted() {
                    return;
                }
                if let Reply::Event { event } = reply
                    && tell.send(Msg::Event(mine, event)).is_err()
                {
                    return;
                }
            }
        }
        thread::sleep(RETRY);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bobs_proto::Subscription;

    #[test]
    fn nothing_waits_for_the_internet() {
        let slow = CardKind::OpenRouter(Box::default());
        let quick = CardKind::Codex(Subscription::default());
        for (kind, own) in [(slow, true), (quick, false)] {
            let card = Card { name: "a".into(), lead: false, kind: kind.clone() };
            assert_eq!(takes_a_moment(&Request::AddCard { card }), own);
            assert_eq!(takes_a_moment(&Request::ChangeCard { card: "a".into(), kind }), own);
        }
        assert!(!takes_a_moment(&Request::Stop { project: "p".into(), card: None }));
    }
}
