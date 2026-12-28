//! The board. [`App`] decides what a key does and [`view`] draws the result. Files and the network are read on other threads (`data`).

mod add_card;
mod data;
mod settings_screen;
mod view;

use crate::agents::{self, Agent, helpers, lead};
use crate::clock::{self, Local, clock, now};
use crate::desk::Card;
use crate::harness::Choices;
use crate::paths::desk;
use crate::text::{first, one_line};
use crate::ui::keys::Key;
use crate::ui::screen::{Screen, clip};
use crate::ui::term::{Input, Terminal};
use add_card::{AddUi, Found};
use data::{Online, Snapshot};
use settings_screen::SettingsUi;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use view::{Laid, NARROW, Scroll, WIDE, capitalized};

/// Seconds that a line at the bottom stays.
const FLASH: f64 = 8.0;
const STATE_ENV: &str = "BOBS_BOARD_STATE";

/// Events delivered to the board's main loop from the terminal and background threads.
enum Event {
    Input(Input),
    Look(Box<Snapshot>),
    Choices(String, Result<Choices, String>),
    Found(Vec<Found>),
    AddChoices(u64, Result<Choices, String>),
    Restart,
}

impl From<Input> for Event {
    fn from(input: Input) -> Self {
        Event::Input(input)
    }
}

/// Collapses newlines and tabs to spaces and drops control chars so pastes into single-line inputs never act as keys.
fn clean_paste(text: &str) -> String {
    text.replace("\r\n", " ")
        .chars()
        .map(|c| if matches!(c, '\r' | '\n' | '\t') { ' ' } else { c })
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim()
        .to_string()
}

#[derive(Default)]
struct App {
    width: usize,
    shown: Snapshot,
    online: Arc<Mutex<Online>>,
    local_running: Arc<AtomicBool>,
    /// The card that's chosen, by name, because their order can change.
    chosen: String,
    scrolls: HashMap<String, Scroll>,
    laid: Laid,
    /// The message that's being written.
    writing: Option<String>,
    /// The chat that waits for a y to be cleared.
    clearing: Option<String>,
    /// The agent card that waits for a y to be removed.
    removing: Option<String>,
    /// A line at the bottom, and until when.
    flash: Option<(String, f64)>,
    /// In a narrow window: the chat instead of the cards.
    full_chat: bool,
    /// Row and columns of the button that clears the chat.
    clear_button: Option<(usize, usize, usize)>,
    /// Whether the thinking pane is open (only rendered at WIDE columns or more).
    show_thinking: bool,
    /// Row and columns of the button that toggles the thinking pane.
    thinking_button: Option<(usize, usize, usize)>,
    /// Row and columns of the button that closes the thinking pane.
    close_thinking_button: Option<(usize, usize, usize)>,
    /// Whether the settings screen is open.
    show_settings: bool,
    /// Row and inclusive columns of the `[ settings ]` and `[ close ]` buttons.
    settings_button: Option<(usize, usize, usize)>,
    close_settings_button: Option<(usize, usize, usize)>,
    settings: SettingsUi,
    /// Whether the add-card pane is open.
    show_add: bool,
    /// Row and inclusive columns of the `[ add card ]` and `[ close ]` buttons.
    add_button: Option<(usize, usize, usize)>,
    close_add_button: Option<(usize, usize, usize)>,
    add: AddUi,
    /// Set once a restart is wanted (binary/settings change or agent add/remove); waits for `can_restart()`.
    restart_pending: bool,
}

pub fn run() -> Result<(), String> {
    let restore = std::env::var_os(STATE_ENV).map(|s| s.to_string_lossy().into_owned());
    // SAFETY: board::run() has not spawned any threads yet.
    unsafe { std::env::remove_var(STATE_ENV) };
    let program = crate::watch::Program::find();
    let mut terminal = Terminal::open().map_err(|e| format!("the board needs a terminal: {e}"))?;
    let (width, height) = terminal.size();
    let mut meter = data::Meter::default();
    let local_running = Arc::new(AtomicBool::new(false));
    let (tell, events) = channel::<Event>();
    let mut app = App { width, online: data::go_online(local_running.clone()), local_running, ..App::default() };
    app.settings.tell = Some(tell.clone());
    app.look(data::look(&mut meter));
    if let Some(raw) = restore {
        app.apply_state(&raw);
    } else if agents::all().is_empty() {
        app.toggle_add();
    }
    terminal.listen(tell.clone()).map_err(|e| e.to_string())?;
    let watch_program = crate::watch::Program::find();
    let mut sent_restart = false;
    thread::spawn(move || {
        loop {
            thread::sleep(Duration::from_secs(1));
            if !sent_restart && watch_program.has_changed() {
                sent_restart = true;
                let _ = tell.send(Event::Restart);
            }
            if tell.send(Event::Look(Box::new(data::look(&mut meter)))).is_err() {
                return;
            }
        }
    });
    let mut screen = Screen::new(width, height);
    loop {
        if app.restart_pending && app.can_restart() {
            let state = app.encode_state();
            drop(terminal);
            program.start_again(&[(STATE_ENV, &state)]);
            return Err("the new version didn't start".into());
        }
        view::draw(&mut app, &mut screen);
        terminal.show(&mut screen).map_err(|e| e.to_string())?;
        // The clock shows seconds, so wait for the next one at most.
        let wait = Duration::from_millis(1000 - (now() * 1000.0) as u64 % 1000);
        let mut event = match events.recv_timeout(wait) {
            Ok(event) => Some(event),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
        };
        // Take what else has arrived before drawing again, but not for so long that a key would feel slow.
        let start = Instant::now();
        while let Some(e) = event {
            match e {
                Event::Look(shown) => app.look(*shown),
                Event::Choices(name, result) => app.got_choices(name, result),
                Event::Found(found) => {
                    app.add.finding = false;
                    app.add.found = found;
                    app.add.sel = app.add.sel.min(app.add.found.len());
                }
                Event::AddChoices(seq, result) => app.got_add_choices(seq, result),
                Event::Restart => app.restart_pending = true,
                Event::Input(Input::Gone) => return Ok(()),
                Event::Input(Input::Size(width, height)) => {
                    app.width = width;
                    screen = Screen::new(width, height);
                }
                Event::Input(Input::Key(key)) => {
                    if app.key(key) {
                        return Ok(());
                    }
                }
            }
            if app.restart_pending && app.can_restart() {
                break;
            }
            event = if start.elapsed() < Duration::from_millis(8) { events.try_recv().ok() } else { None };
        }
    }
}

impl App {
    fn look(&mut self, shown: Snapshot) {
        self.local_running.store(data::has_local_running(&shown.cards, now()), Ordering::Relaxed);
        self.shown = shown;
        if self.shown.card(&self.chosen).is_none() {
            self.chosen = self.shown.cards.first().map_or(String::new(), |(n, _)| n.clone());
        }
    }

    fn chosen_index(&self) -> usize {
        self.shown.cards.iter().position(|(n, _)| *n == self.chosen).unwrap_or(0)
    }

    fn chosen(&self) -> Option<&str> {
        Some(self.chosen.as_str()).filter(|c| !c.is_empty())
    }

    fn say(&mut self, text: impl Into<String>, seconds: f64) {
        self.flash = Some((text.into(), now() + seconds));
    }

    fn scroll(&mut self) -> &mut Scroll {
        self.scrolls.entry(self.chosen.clone()).or_default()
    }

    /// Defers restarting while the user is typing, confirming, picking a setting, or adding a card.
    fn can_restart(&self) -> bool {
        self.writing.is_none() && self.clearing.is_none() && self.removing.is_none() && self.settings.open_row.is_none() && !self.show_add
    }

    /// Packs UI state and remaining flash time into a single tab-separated string for `BOBS_BOARD_STATE`.
    fn encode_state(&self) -> String {
        let (flash_text, flash_left) = self
            .flash
            .as_ref()
            .map(|(text, until)| (text.as_str(), (*until - now()).max(0.0)))
            .filter(|(_, left)| *left > 0.0)
            .unwrap_or(("", 0.0));
        let clean_flash = flash_text.replace(['\t', '\n', '\r'], " ");
        format!(
            "{}\t{}\t{}\t{}\t{}\t{flash_left:.3}\t{clean_flash}",
            self.chosen,
            u8::from(self.show_thinking),
            u8::from(self.show_settings),
            self.settings.row,
            u8::from(self.full_chat)
        )
    }

    /// Restores UI state saved across a self-restart, ignoring cards that no longer exist.
    fn apply_state(&mut self, raw: &str) {
        let mut parts = raw.splitn(7, '\t');
        if let Some(chosen) = parts.next().filter(|c| !c.is_empty() && self.shown.card(c).is_some()) {
            self.chosen = chosen.to_string();
        }
        if let Some(t) = parts.next() {
            self.show_thinking = t == "1";
        }
        if let Some(s) = parts.next() {
            self.show_settings = s == "1";
        }
        if let Some(r) = parts.next().and_then(|r| r.parse::<usize>().ok()) {
            self.settings.row = r.min(self.settings.rows().len().saturating_sub(1));
        }
        if let Some(f) = parts.next() {
            self.full_chat = f == "1";
        }
        if let (Some(left), Some(text)) = (parts.next().and_then(|s| s.parse::<f64>().ok()), parts.next())
            && left > 0.0
            && !text.is_empty()
        {
            self.flash = Some((text.to_string(), now() + left));
        }
    }

    /// True to quit.
    fn key(&mut self, key: Key) -> bool {
        if let Some(chat) = self.clearing.take() {
            match key {
                Key::Char('y' | 'Y') => self.clear(&chat),
                // The rest of a click, or the wheel, doesn't answer the question.
                Key::Click(..) | Key::MiddleClick | Key::RightClick | Key::WheelUp | Key::WheelDown | Key::Paste(_) => {
                    self.clearing = Some(chat)
                }
                _ => self.say("Not cleared.", FLASH),
            }
            return false;
        }
        if let Some(name) = self.removing.take() {
            match key {
                Key::Char('y' | 'Y') => self.remove_card(&name),
                Key::Click(..) | Key::MiddleClick | Key::RightClick | Key::WheelUp | Key::WheelDown | Key::Paste(_) => {
                    self.removing = Some(name)
                }
                _ => self.say(format!("Kept {}.", capitalized(&name)), FLASH),
            }
            return false;
        }
        let on = |btn: Option<(usize, usize, usize)>, x, y| btn.is_some_and(|(row, from, to)| y == row && (from..=to).contains(&x));
        if self.show_add {
            match key {
                Key::Ctrl('c') => return true,
                Key::Click(x, y) if on(self.add_button, x, y) || on(self.close_add_button, x, y) => self.show_add = false,
                Key::Click(x, y) if on(self.settings_button, x, y) => self.toggle_settings(),
                Key::Click(x, y) if on(self.close_thinking_button, x, y) => self.show_thinking = false,
                _ => self.add_key(key),
            }
            return false;
        }
        if self.show_settings {
            match key {
                Key::Ctrl('c') => return true,
                Key::Click(x, y) if on(self.settings_button, x, y) || on(self.close_settings_button, x, y) => self.toggle_settings(),
                Key::Click(x, y) if on(self.add_button, x, y) => self.toggle_add(),
                Key::Click(x, y) if on(self.close_thinking_button, x, y) => self.show_thinking = false,
                _ => self.settings_key(key),
            }
            return false;
        }
        if let Key::Paste(text) = &key {
            // It goes into the message, and opens one if needed. Enter still sends it.
            let text: String = text.replace('\t', " ").chars().filter(|c| *c == '\n' || !c.is_control()).collect();
            if self.chosen().is_some() && !text.trim().is_empty() {
                self.writing.get_or_insert_default().push_str(text.trim_matches('\n'));
            }
            return false;
        }
        if self.writing.is_some() {
            self.write(key);
            return false;
        }
        let page = isize::try_from(self.scroll().page.saturating_sub(2).max(1)).unwrap_or(1);
        match key {
            Key::Ctrl('c') => return true,
            Key::Char('q' | 'Q') if !self.full_chat => return true,
            Key::Char('q' | 'Q') | Key::Esc => self.full_chat = false,
            Key::Click(x, y) if self.settings_button.is_some_and(|(row, from, to)| y == row && (from..=to).contains(&x)) => {
                self.toggle_settings()
            }
            Key::Click(x, y) if self.add_button.is_some_and(|(row, from, to)| y == row && (from..=to).contains(&x)) => self.toggle_add(),
            Key::Char('s' | 'S') => self.toggle_settings(),
            Key::Char('a' | 'A') if !self.full_chat => self.toggle_add(),
            Key::Char('r' | 'R') if !self.full_chat => self.ask_to_remove(),
            Key::WheelUp => self.scroll().by(-3),
            Key::WheelDown => self.scroll().by(3),
            Key::PageUp => self.scroll().by(-page),
            Key::PageDown => self.scroll().by(page),
            Key::Home => self.scroll().by(isize::MIN),
            Key::End => self.scroll().by(isize::MAX),
            Key::Up | Key::Char('k') if self.full_chat => self.scroll().by(-1),
            Key::Down | Key::Char('j') if self.full_chat => self.scroll().by(1),
            Key::Click(x, y) if self.clear_button.is_some_and(|(row, from, to)| y == row && (from..=to).contains(&x)) => {
                self.ask_to_clear()
            }
            Key::Click(x, y) if self.thinking_button.is_some_and(|(row, from, to)| y == row && (from..=to).contains(&x)) => {
                if self.width >= WIDE {
                    self.show_thinking = !self.show_thinking;
                }
            }
            Key::Click(x, y) if self.close_thinking_button.is_some_and(|(row, from, to)| y == row && (from..=to).contains(&x)) => {
                self.show_thinking = false;
            }
            Key::Char('c' | 'C') if !self.full_chat => self.ask_to_clear(),
            Key::Char('t' | 'T') if !self.full_chat => {
                if self.width >= WIDE {
                    self.show_thinking = !self.show_thinking;
                }
            }
            _ if self.full_chat => {}
            Key::Up | Key::BackTab | Key::Char('k') => self.choose_next(self.shown.cards.len().saturating_sub(1)),
            Key::Down | Key::Tab | Key::Char('j') => self.choose_next(1),
            Key::Char(c @ '1'..='9') => {
                if let Some((name, _)) = self.shown.cards.get(c as usize - '1' as usize) {
                    self.chosen = name.clone();
                }
            }
            Key::Enter | Key::Char('m' | 'M') if self.chosen().is_some() => {
                self.writing = Some(String::new());
                self.flash = None;
            }
            Key::Char('v' | 'V') if self.width < NARROW => self.full_chat = true,
            _ => {}
        }
        false
    }

    fn choose_next(&mut self, by: usize) {
        let count = self.shown.cards.len().max(1);
        if let Some((name, _)) = self.shown.cards.get((self.chosen_index() + by) % count) {
            self.chosen = name.clone();
        }
    }

    fn write(&mut self, key: Key) {
        let Some(text) = &mut self.writing else { return };
        match key {
            Key::Char(c) => text.push(c),
            Key::Backspace => drop(text.pop()),
            Key::Ctrl('u') => text.clear(),
            Key::Esc | Key::Ctrl('c') => {
                self.writing = None;
                self.say("Message cancelled.", FLASH);
            }
            Key::Enter => {
                let text = self.writing.take().unwrap_or_default();
                if text.trim().is_empty() {
                    return self.say("Message cancelled.", FLASH);
                }
                let to = self.chosen.clone();
                match desk().send(&to, &text) {
                    Ok(()) => {
                        self.scroll().follow = true;
                        let target = if to == "group" { lead().map_or("", |a| a.name.as_str()) } else { to.as_str() };
                        let card = desk().card(target);
                        self.say(format!("Sent to {}. {}", to.to_uppercase(), when_read(&to, self.shown.watcher_is_on(), &card)), FLASH);
                    }
                    Err(e) => {
                        self.writing = Some(text); // so it can be sent again
                        self.say(format!("That couldn't be saved: {e}"), FLASH);
                    }
                }
            }
            _ => {}
        }
    }

    fn ask_to_clear(&mut self) {
        let Some(name) = self.chosen().map(str::to_string) else { return };
        let who = if name == "group" { "the group".into() } else { name.to_uppercase() };
        self.say(
            format!("Clear the chat with {who}? It's saved to the archive first. Press y to clear, any other key to keep it."),
            3600.0,
        );
        self.clearing = Some(name);
    }

    fn clear(&mut self, chat: &str) {
        self.scrolls.remove(chat);
        let who = if chat == "group" { "everyone".into() } else { capitalized(chat) };
        let lead_name = lead().map_or("", |a| a.name.as_str());
        let done = desk().clear(chat, lead_name).map(|_| {
            format!(
                "Cleared the {} chat. The old messages are in dashboard/chat/archive/{chat}.md, and {who} starts a fresh conversation.",
                chat.to_uppercase()
            )
        });
        self.say(done.unwrap_or_else(|e| format!("That chat couldn't be cleared: {e}")), FLASH);
    }
}

/// What to expect after sending a message. The card is the one of whoever answers.
fn when_read(to: &str, watcher: bool, card: &Card) -> String {
    if to != "group" && agents::named(to).is_none() {
        return "It reads it the next time it checks in.".into();
    }
    if !watcher {
        return "The watcher is off (run `bobs service on` or `bobs watch`), so nobody answers until it's back on.".into();
    }
    let what = [card.get("note"), card.get("job"), "another task"].into_iter().find(|t| !t.is_empty()).unwrap_or("");
    let busy = (card.get("state") == "RUNNING").then(|| clip(&one_line(what), 70));
    let in_job = !matches!(card.get("job"), "" | "chat");
    let (who, others) =
        (if to == "group" { lead().map_or_else(|| "the lead".into(), Agent::title) } else { capitalized(to) }, agents::names(helpers()));
    match (to, busy) {
        ("group", Some(busy)) => format!("{others} speak up if they have something; {who} is busy with: {busy}, and answers after."),
        ("group", None) => format!("{others} speak up if they have something to add; {who} answers when it's free."),
        (_, Some(busy)) if in_job && !agents::named(to).is_some_and(|a| a.is_lead()) => {
            format!("{who} is in a job ({busy}), and gets it there at the next step.")
        }
        (_, Some(busy)) => format!("{who} is busy with: {busy}. It answers when that's done."),
        (_, None) => format!("{who} answers here, usually within a minute."),
    }
}

/// `bobs --once`: everything as plain text.
pub fn print_once(width: usize) {
    let time = now();
    let on = data::watcher_age().is_some_and(|age| age < 30.0);
    println!("AI agents   {}   {}\n", Local::at(time as i64).clock_seconds(), if on { "watcher on" } else { "watcher off" });
    let print = |text: String| println!("{}", first(&text, width));
    for (i, (name, card)) in data::cards().iter().enumerate() {
        let (state, updated) = data::state(name, card, time);
        let label = match state.as_str() {
            "WAITING" => "WAITING - between chunks",
            "BLOCKED" => "BLOCKED - needs input",
            "STALE" => "STALE? - no update lately",
            "GROUP" => "everyone",
            other => other,
        };
        let mut info = Vec::new();
        if !card.get("job").is_empty() {
            info.push(format!("job: {}", card.get("job")));
        }
        if !card.get("chunk").is_empty() {
            info.push(format!("chunk {}", card.get("chunk")));
        }
        info.push(format!("updated {} ({})", clock::ago(time - updated), Local::at(updated as i64).clock()));
        print(format!("{} {:<7} {label}   {}", i + 1, name.to_uppercase(), info.join("   ")));
        print(format!("  {}", if card.get("note").is_empty() { "-" } else { card.get("note") }));
        if let Some(agent) = agents::named(name) {
            let model = agent.shown_model(desk().model(name).as_deref());
            print(format!("  model: {model}   role: {}", agent.role));
        }
        if let Some((when, text, unread)) = desk().last_message(name).filter(|(_, _, unread)| *unread > 0) {
            print(format!("  you, {}: {}  ({unread} waiting to be read)", clock(&when), one_line(&text)));
        }
        for line in data::log_tail(name, card) {
            print(format!("    {line}"));
        }
        println!("{}", "-".repeat(width.min(72)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(width: usize) -> App {
        let card = |state: &str| {
            let mut card = Card::default();
            card.set("state", state);
            card.set("updated", clock::iso_now());
            card.set("note", "Table fill 日本 for a report");
            card.set("job", "report");
            card
        };
        let cards = [("group", "GROUP"), ("claude", "IDLE"), ("qwen", "RUNNING"), ("checker", "BLOCKED")];
        let cards = cards.map(|(n, s)| (n.to_string(), card(s))).to_vec();
        let mut app = App { width, ..App::default() };
        app.look(Snapshot { cards, ..Snapshot::default() });
        app
    }

    fn keys(app: &mut App, keys: &str) -> bool {
        keys.chars().any(|c| app.key(if c == '\n' { Key::Enter } else { Key::Char(c) }))
    }

    #[test]
    fn it_fits_in_any_window() {
        for (width, height) in
            [(1, 1), (24, 3), (60, 12), (80, 24), (119, 40), (120, 6), (120, 30), (179, 40), (180, 40), (200, 50), (344, 90)]
        {
            for writing in [false, true] {
                for show_thinking in [false, true] {
                    let mut app = app(width);
                    app.full_chat = height % 4 == 0;
                    app.show_thinking = show_thinking;
                    app.writing = writing.then(|| "a long message 日本 ".repeat(30));
                    let mut screen = Screen::new(width, height);
                    view::draw(&mut app, &mut screen);
                    assert!(screen.text().lines().count() <= height);
                }
            }
        }
    }

    #[test]
    fn the_board_shows_the_cards_the_header_and_the_chat() {
        let mut app = app(200);
        app.key(Key::Char('3'));
        let mut screen = Screen::new(200, 50);
        view::draw(&mut app, &mut screen);
        let text = screen.text();
        for part in
            ["BOBS", "Qwen report RUNNING", "Checker BLOCKED: Table fill 日本", "▶ 3 QWEN [", "CHAT // QWEN", "[ clear chat ]", "NEEDS YOU"]
        {
            assert!(text.contains(part), "{part} isn't in\n{text}");
        }
        assert!(!text.contains("·  Rust"), "should not show · Rust in header:\n{text}");
        app.key(Key::Char('2'));
        app.shown.models.insert("claude".into(), "demo-model in Claude Code".into());
        view::draw(&mut app, &mut screen);
        assert!(screen.text().contains("MODEL demo-model in Claude Code"), "{}", screen.text());
    }

    #[test]
    fn keys_choose_write_and_quit() {
        let mut app = app(200);
        keys(&mut app, "jj");
        assert_eq!(app.chosen, "qwen");
        app.key(Key::Up);
        app.key(Key::Up);
        app.key(Key::Up);
        assert_eq!(app.chosen, "checker", "it goes round");
        assert!(!keys(&mut app, "2\nqcv"), "while writing, letters are letters");
        app.key(Key::Paste("a\nq\x1b\n".into()));
        assert_eq!((app.chosen.as_str(), app.writing.as_deref()), ("claude", Some("qcva\nq")));
        app.key(Key::Esc);
        assert_eq!(app.writing, None);
        app.key(Key::Paste("only pasted".into()));
        assert_eq!(app.writing.as_deref(), Some("only pasted"));
        app.key(Key::Ctrl('u'));
        app.key(Key::Enter);
        assert!(app.writing.is_none() && app.flash.as_ref().unwrap().0.contains("cancelled"));
        assert!(keys(&mut app, "q"));
    }

    #[test]
    fn clearing_asks_first() {
        let mut app = app(200);
        let mut screen = Screen::new(200, 50);
        view::draw(&mut app, &mut screen);
        let (row, from, _) = app.clear_button.unwrap();
        app.key(Key::Click(from, row));
        assert_eq!(app.clearing.as_deref(), Some("group"));
        app.key(Key::WheelUp);
        assert!(app.clearing.is_some());
        app.key(Key::Char('n'));
        assert!(app.clearing.is_none() && app.flash.as_ref().unwrap().0 == "Not cleared.");
    }

    #[test]
    fn a_narrow_window_has_the_chat_on_its_own() {
        let mut app = app(100);
        keys(&mut app, "3v");
        assert!(app.full_chat);
        app.key(Key::Down);
        assert_eq!(app.chosen, "qwen", "the arrows scroll there");
        assert!(!keys(&mut app, "q") && !app.full_chat);
    }

    #[test]
    fn system_row_and_needs_you_show_agy_quota() {
        use crate::agy_quota::{AgyQuota, Bucket, Group};
        let render = |quota: Option<Result<AgyQuota, String>>| {
            let mut app = app(260);
            app.online = Arc::new(Mutex::new(Online {
                agy_quota: quota,
                model_server: Some(Ok(crate::models::ServerModels {
                    is_lm_studio: true,
                    models: vec![crate::models::ModelInfo {
                        id: "some-model".into(),
                        state: "loaded".into(),
                        context_length: Some(163_840),
                    }],
                })),
                ..Online::default()
            }));
            let mut screen = Screen::new(260, 40);
            view::draw(&mut app, &mut screen);
            screen.text()
        };
        let make = |g_week: f64, c_week: f64| AgyQuota {
            groups: vec![
                Group {
                    name: "Gemini Models".into(),
                    buckets: vec![
                        Bucket { window: "weekly".into(), remaining_fraction: g_week, reset_time: Some("2027-01-05T19:15:00Z".into()) },
                        Bucket { window: "5h".into(), remaining_fraction: 0.90, reset_time: None },
                    ],
                },
                Group {
                    name: "Claude and GPT models".into(),
                    buckets: vec![Bucket { window: "weekly".into(), remaining_fraction: c_week, reset_time: None }],
                },
            ],
        };

        let none = render(None);
        assert!(!none.contains("Antigravity"), "nothing shown when unset:\n{none}");

        let ok = render(Some(Ok(make(0.734, 1.0))));
        assert!(ok.contains("Antigravity Gemini 73% week 90% 5h, Claude/GPT 100%"), "{ok}");
        let at = |text: &str, part: &str| text.find(part).unwrap_or_else(|| panic!("no {part} in {text}"));
        assert!(at(&ok, "Antigravity") < at(&ok, "LM Studio"), "before the long parts of the row, which get cut first:\n{ok}");
        assert!(ok.contains("Claude/GPT 100%"), "{ok}");
        assert!(!ok.contains("Antigravity Gemini quota is low"), "{ok}");

        let low = render(Some(Ok(make(0.149, 1.0))));
        assert!(low.contains("Antigravity Gemini quota is low (week 14.9% left, resets "), "{low}");

        let claude_low = render(Some(Ok(make(0.80, 0.05))));
        assert!(claude_low.contains("Claude/GPT 5% week"), "{claude_low}");
        assert!(!claude_low.contains("Antigravity Gemini quota is low"), "{claude_low}");

        let failed = render(Some(Err("timed out".into())));
        assert!(failed.contains("Antigravity timed out"), "{failed}");
    }

    #[test]
    fn thinking_pane_toggles_by_width_key_and_buttons() {
        use data::{StreamKind, StreamLine};
        let line = |kind, text: &str| StreamLine { kind, text: text.into() };

        // Below WIDE: key does nothing and no thinking pane is rendered; help line shows hint.
        let mut narrow = app(WIDE - 1);
        narrow.key(Key::Char('t'));
        assert!(!narrow.show_thinking);
        let mut s = Screen::new(WIDE - 1, 40);
        view::draw(&mut narrow, &mut s);
        let text = s.text();
        assert!(!text.contains("THINKING //"), "{text}");
        assert!(text.contains("thinking 180+"), "{text}");
        assert!(narrow.thinking_button.is_none());

        // At WIDE: toggle via [ thinking ] button, close via [ close ] button, and reopen via 't'.
        let mut wide = app(WIDE);
        let mut s = Screen::new(WIDE, 45);
        view::draw(&mut wide, &mut s);
        let (row, from, _) = wide.thinking_button.expect("thinking button visible at WIDE");
        assert!(s.text().contains("[ thinking ]"));
        assert!(!s.text().contains("THINKING //"));
        wide.key(Key::Click(from, row));
        assert!(wide.show_thinking);

        // Agent with no stream shows the empty message.
        wide.key(Key::Char('3')); // qwen
        view::draw(&mut wide, &mut s);
        let text = s.text();
        assert!(text.contains("THINKING // QWEN"), "{text}");
        assert!(text.contains("[ close ]"), "{text}");
        assert!(text.contains("nothing yet: it fills while Qwen works"), "{text}");

        // Close button closes it.
        let (crow, cfrom, _) = wide.close_thinking_button.expect("close button visible");
        wide.key(Key::Click(cfrom, crow));
        assert!(!wide.show_thinking);
        view::draw(&mut wide, &mut s);
        assert!(!s.text().contains("THINKING //"));

        // Reopen with 't' on the group card and verify every agent's section is shown.
        wide.key(Key::Char('1')); // group
        wide.key(Key::Char('t'));
        assert!(wide.show_thinking);
        wide.shown.streams.insert(
            "qwen".into(),
            vec![
                line(StreamKind::Separator, "--- 2026-12-28 09:50:12 · job: fill ---"),
                line(StreamKind::Thought, "Checking 日本 layout"),
                line(StreamKind::Step, "$ ls -a"),
            ],
        );
        view::draw(&mut wide, &mut s);
        let text = s.text();
        assert!(text.contains("THINKING // GROUP"), "{text}");
        for who in ["CLAUDE", "QWEN", "CHECKER"] {
            assert!(text.contains(&format!(" {who} ")), "missing {who} section:\n{text}");
        }
        assert!(text.contains("Checking 日本 layout"), "{text}");
        assert!(text.contains("▸ $ ls -a"), "{text}");
        assert!(text.contains("nothing yet: it fills while Checker works"), "{text}");
    }

    #[test]
    fn renders_mock_thinking_pane_views() {
        use crate::agy_quota::{AgyQuota, Bucket, Group};
        use crate::credit::Credit;
        use crate::models::ModelInfo;
        use data::{ContextUse, HistoryStats, JobEntry, ReplyEntry, StreamKind, StreamLine};
        let line = |kind, text: &str| StreamLine { kind, text: text.into() };
        let now_s = clock::seconds();
        let mut app = app(212);
        let card = |state: &str, job: &str, note: &str| {
            let mut card = Card::default();
            card.set("state", state);
            card.set("updated", clock::iso(now_s - 25));
            card.set("job", job);
            card.set("note", note);
            if !job.is_empty() && state == "RUNNING" {
                card.set("started", clock::iso(now_s - 260));
            }
            card
        };
        let cards = vec![
            (
                "group".into(),
                card("GROUP", "", "Everyone sees it. Qwen, Antigravity and Checker speak up if they have something; Claude answers."),
            ),
            ("claude".into(), card("IDLE", "", "Waiting for you")),
            ("qwen".into(), card("RUNNING", "fill_sheet", "Updating totals in the summary sheet")),
            ("antigravity".into(), card("RUNNING", "check_links", "Checking references across the draft")),
            ("checker".into(), card("IDLE", "", "Waiting for you")),
        ];
        let mut streams = HashMap::new();
        streams.insert(
            "qwen".into(),
            vec![
                line(StreamKind::Separator, "--- 2026-12-28 09:45:02 · job: fill_sheet ---"),
                line(StreamKind::Thought, "Opening the workbook to compare the numbers against the task list."),
                line(StreamKind::Step, "Read fill_sheet/task.txt"),
                line(StreamKind::Thought, "Row 4 needs a formula update. Writing a small check script first."),
                line(StreamKind::Step, "$ sh check.sh --strict"),
                line(StreamKind::Thought, "Totals match. Checking formatting and UTF-8 notes (日本語)."),
                line(StreamKind::Step, "$ sh update.sh --write"),
            ],
        );
        streams.insert(
            "antigravity".into(),
            vec![
                line(StreamKind::Separator, "--- 2026-12-28 09:47:10 · job: check_links ---"),
                line(StreamKind::Thought, "Scanning each markdown file for broken local links."),
                line(StreamKind::Step, "Read docs/index.md"),
                line(StreamKind::Thought, "Three anchors point to renamed headings; noting the exact lines."),
                line(StreamKind::Step, "$ grep -rn '](' docs/"),
            ],
        );
        streams.insert(
            "checker".into(),
            vec![
                line(StreamKind::Separator, "--- 2026-12-28 09:20:00 · job: review_draft ---"),
                line(StreamKind::Thought, "Finished checking the headings and test notes."),
            ],
        );
        let mut contexts = HashMap::new();
        contexts.insert("qwen".into(), ContextUse { used: 170_457, total: 1_048_576 });
        contexts.insert("antigravity".into(), ContextUse { used: 42_000, total: 200_000 });
        let mut stats = HashMap::new();
        stats.insert(
            "claude".into(),
            HistoryStats {
                jobs_today: 1,
                answers_today: 4,
                working_today: 11 * 60,
                last_reply: Some(ReplyEntry { took: 58, at: now_s - 420 }),
                recent_jobs: vec![JobEntry { name: "plan_tasks".into(), state: "DONE".into(), took: Some(300), at: now_s - 2400 }],
            },
        );
        stats.insert(
            "qwen".into(),
            HistoryStats {
                jobs_today: 2,
                answers_today: 6,
                working_today: 14 * 60,
                last_reply: Some(ReplyEntry { took: 96, at: now_s - 300 }),
                recent_jobs: vec![
                    JobEntry { name: "fill_sheet".into(), state: "DONE".into(), took: Some(240), at: now_s - 1800 },
                    JobEntry { name: "check_links".into(), state: "WAITING".into(), took: Some(720), at: now_s - 90_000 },
                    JobEntry { name: "build_index".into(), state: "DONE".into(), took: Some(180), at: now_s - 175_000 },
                ],
            },
        );
        stats.insert(
            "antigravity".into(),
            HistoryStats {
                jobs_today: 1,
                answers_today: 3,
                working_today: 9 * 60,
                last_reply: Some(ReplyEntry { took: 44, at: now_s - 600 }),
                recent_jobs: vec![JobEntry { name: "tidy_notes".into(), state: "DONE".into(), took: Some(360), at: now_s - 3600 }],
            },
        );
        stats.insert(
            "checker".into(),
            HistoryStats {
                jobs_today: 1,
                answers_today: 2,
                working_today: 6 * 60,
                last_reply: Some(ReplyEntry { took: 35, at: now_s - 900 }),
                recent_jobs: vec![JobEntry { name: "review_draft".into(), state: "DONE".into(), took: Some(210), at: now_s - 1200 }],
            },
        );
        let quota = AgyQuota {
            groups: vec![
                Group {
                    name: "Gemini Models".into(),
                    buckets: vec![
                        Bucket { window: "weekly".into(), remaining_fraction: 0.82, reset_time: Some(clock::iso(now_s + 86_400 + 3600)) },
                        Bucket { window: "5h".into(), remaining_fraction: 0.82, reset_time: Some(clock::iso(now_s + 2 * 3600)) },
                    ],
                },
                Group {
                    name: "Claude and GPT models".into(),
                    buckets: vec![Bucket { window: "weekly".into(), remaining_fraction: 1.0, reset_time: None }],
                },
            ],
        };
        app.online = Arc::new(Mutex::new(Online {
            model_server: Some(Ok(crate::models::ServerModels {
                is_lm_studio: true,
                models: vec![ModelInfo { id: "model-alpha".into(), state: "loading".into(), context_length: None }],
            })),
            agy_quota: Some(Ok(quota)),
            credit: Some(Ok(Credit { balance: Some(7.25), loaded: 20.0, used: 12.75, budget: None })),
            ..Online::default()
        }));
        let resources = data::Resources {
            cpu: Some(18.0),
            memory: Some((12 << 30, 64 << 30)),
            gpus: vec![crate::system::Gpu { busy: Some(45), memory: Some((8 << 30, 20 << 30)), built_in: false }],
            disk: Some(1200 << 30),
            ..Default::default()
        };
        app.look(Snapshot {
            cards,
            streams,
            stats,
            contexts,
            group: Some((12, "Antigravity".into(), "9:55 AM".into())),
            group_today: 12,
            watcher: Some(3.0),
            resources,
            lessons: (4, 1),
            ..Snapshot::default()
        });
        app.show_thinking = true;

        let mut s = Screen::new(212, 88);
        app.key(Key::Char('3')); // qwen
        view::draw(&mut app, &mut s);
        let agent_text = s.text();
        assert!(agent_text.contains("THINKING // QWEN") && agent_text.contains("[ close ]"));
        assert!(agent_text.contains("LM Studio loading model-alpha"), "{agent_text}");

        app.key(Key::Char('1')); // group
        view::draw(&mut app, &mut s);
        let group_text = s.text();
        assert!(group_text.contains("THINKING // GROUP") && group_text.contains("[ close ]"));
        assert!(group_text.contains("BUSY  Qwen (fill_sheet), Antigravity (check_links)"), "{group_text}");
        assert!(group_text.contains("TODAY 12 messages"), "{group_text}");

        if let Some(dir) = std::env::var_os("BOBS_MOCK_DIR") {
            let dir = std::path::PathBuf::from(dir);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("mock_agent.txt"), format!("{agent_text}\n")).unwrap();
            std::fs::write(dir.join("mock_group.txt"), format!("{group_text}\n")).unwrap();
        }
    }
}
