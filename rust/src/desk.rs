//! Status cards, messages and chats: what the agents, the watcher and the board tell each other, as small files in `dashboard/`.
//!
//! - `status/<agent>.txt`: the card, as `key=value` lines. `status/<agent>.log`: its history
//! - `inbox/<agent>.txt`: your messages. `inbox/<agent>.read`: how many of them were read
//! - `chat/<agent>.md`: messages and answers. `chat/archive/<agent>.md`: what was cleared

use crate::clock;
use crate::paths::{append, read, replace};
use crate::text::{first, one_line};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

pub const STATES: [&str; 6] = ["RUNNING", "WAITING", "BLOCKED", "ERROR", "DONE", "IDLE"];
const KEYS: [&str; 10] = ["agent", "job", "state", "chunk", "updated", "note", "log", "started", "chunks", "eta"];
/// Stands for a line break inside a message, so each message stays on one line of the inbox.
const LINE_SEP: char = '\u{2028}';

/// A message that ends what an agent is doing, instead of being read by it.
pub fn is_stop(message: &str) -> bool {
    message.trim().eq_ignore_ascii_case("/stop")
}

/// Splits messages at your last `/stop`: what that called off, and what came after it. `None` without one.
pub fn at_stop(messages: &[String]) -> Option<(Vec<String>, Vec<String>)> {
    let at = messages.iter().rposition(|m| is_stop(m))?;
    let before = messages[..at].iter().filter(|m| !is_stop(m)).cloned().collect();
    Some((before, messages[at + 1..].to_vec()))
}

/// A status card. What isn't there reads as "".
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Card(BTreeMap<String, String>);

impl Card {
    pub fn get(&self, key: &str) -> &str {
        self.0.get(key).map_or("", String::as_str)
    }

    pub fn set(&mut self, key: &str, value: impl Into<String>) {
        self.0.insert(key.into(), value.into());
    }

    fn parse(text: &str) -> Self {
        Card(text.lines().filter_map(|l| l.split_once('=')).map(|(k, v)| (k.trim().into(), v.into())).collect())
    }

    pub fn json(&self) -> serde_json::Value {
        serde_json::json!(self.0)
    }

    pub fn from_json(value: &serde_json::Value) -> Option<Self> {
        serde_json::from_value(value.clone()).ok().map(Card)
    }

    /// When it was last updated.
    pub fn updated(&self) -> Option<i64> {
        clock::parse_iso(self.get("updated"))
    }
}

/// News for a card. What's `None` stays as it is, unless the job is another one.
#[derive(Clone, Debug, Default)]
pub struct News<'a> {
    pub job: Option<&'a str>,
    pub chunk: Option<String>,
    pub note: &'a str,
    pub log: Option<&'a Path>,
    /// How many chunks the job should take in all.
    pub of: Option<u32>,
    /// Minutes until it should be finished.
    pub eta: Option<f64>,
}

#[derive(Clone, Debug)]
pub struct Desk {
    root: PathBuf,
}

/// A name becomes part of a file's name, so it can't be just anything.
pub fn name(text: &str) -> Result<String, String> {
    let name = text.to_lowercase();
    let fits = !name.is_empty() && name.len() <= 40 && name.chars().all(|c| c.is_alphanumeric() || "-_".contains(c));
    if fits { Ok(name) } else { Err(format!("{text:?} can't be an agent's name: use letters, numbers, - and _")) }
}

impl Desk {
    pub fn at(root: &Path) -> Self {
        Desk { root: root.into() }
    }

    pub fn status_folder(&self) -> PathBuf {
        self.root.join("dashboard/status")
    }

    pub fn chat_folder(&self) -> PathBuf {
        self.root.join("dashboard/chat")
    }

    pub fn chat_file(&self, agent: &str) -> PathBuf {
        self.chat_folder().join(format!("{agent}.md"))
    }

    pub fn stream_folder(&self) -> PathBuf {
        self.root.join("dashboard/stream")
    }

    pub fn stream_file(&self, agent: &str) -> PathBuf {
        self.stream_folder().join(format!("{agent}.log"))
    }

    pub fn history_file(&self, agent: &str) -> PathBuf {
        self.status_folder().join(format!("{agent}.log"))
    }

    fn card_file(&self, agent: &str) -> PathBuf {
        self.status_folder().join(format!("{agent}.txt"))
    }

    pub fn model_file(&self, agent: &str) -> PathBuf {
        self.status_folder().join(format!("{agent}.model"))
    }

    /// What `dashboard/status/<agent>.model` says the agent runs on, if present and not older than `settings.json`.
    pub fn model(&self, agent: &str) -> Option<String> {
        let path = self.model_file(agent);
        let mtime = fs::metadata(&path).ok()?.modified().ok()?;
        if let Ok(settings_mtime) = fs::metadata(self.root.join("settings.json")).and_then(|m| m.modified())
            && mtime < settings_mtime
        {
            return None;
        }
        let text = read(&path);
        let line = text.trim();
        (!line.is_empty()).then(|| line.to_string())
    }

    /// Save the live model text, unless the file already has the same text and isn't older than `settings.json`.
    pub fn set_model(&self, agent: &str, text: &str) -> io::Result<()> {
        let line = one_line(text);
        if line.is_empty() || self.model(agent).as_deref() == Some(line.as_str()) {
            return Ok(());
        }
        replace(&self.model_file(agent), format!("{line}\n"))
    }

    fn inbox(&self, agent: &str, kind: &str) -> PathBuf {
        self.root.join("dashboard/inbox").join(format!("{agent}.{kind}"))
    }

    /// The conversation that an agent goes on with: its own (`qwen`), or the one for the group (`qwen_group`).
    pub fn session_file(&self, of: &str) -> PathBuf {
        self.chat_folder().join(format!("{of}_session.txt"))
    }

    /// How much of the group chat an agent has seen.
    pub fn seen_file(&self, agent: &str) -> PathBuf {
        self.chat_folder().join(format!("{agent}_group_seen.txt"))
    }

    /// Changes whenever a chat is cleared.
    pub fn cleared_file(&self) -> PathBuf {
        self.chat_folder().join(".cleared")
    }

    /// Touched by the watcher every few seconds.
    pub fn alive_file(&self) -> PathBuf {
        self.chat_folder().join(".watcher_alive")
    }

    /// Nobody else changes this agent's files until this is dropped. Without it, a runner and the watcher could both take the
    /// same message.
    fn lock(&self, agent: &str) -> io::Result<File> {
        crate::paths::lock(&self.root, agent)
    }

    // ---- cards ----

    pub fn card(&self, agent: &str) -> Card {
        Card::parse(&read(&self.card_file(agent)))
    }

    /// Every agent that has a card, with it.
    pub fn cards(&self) -> Vec<(String, Card)> {
        let files = fs::read_dir(self.status_folder()).into_iter().flatten().flatten();
        let names = files.filter_map(|f| f.file_name().to_str()?.strip_suffix(".txt").map(str::to_string));
        names.map(|n| (n.clone(), self.card(&n))).filter(|(_, c)| !c.get("state").is_empty()).collect()
    }

    pub fn report(&self, agent: &str, state: &str, news: &News) -> io::Result<Card> {
        let _lock = self.lock(agent)?;
        let old = self.card(agent);
        let same_job = news.job.is_none_or(|j| j == old.get("job"));
        let keep = |key: &str| if same_job { old.get(key).to_string() } else { String::new() };
        let (now, job) = (clock::now(), news.job.unwrap_or(old.get("job")));
        let mut card = Card::default();
        card.set("agent", agent);
        card.set("job", one_line(job));
        card.set("state", state);
        card.set("chunk", news.chunk.as_deref().map_or_else(|| keep("chunk"), one_line));
        card.set("updated", clock::iso(now as i64));
        card.set("note", first(&one_line(news.note), 200));
        card.set("log", news.log.map_or_else(|| keep("log"), |l| self.relative(l)));
        let started = keep("started");
        card.set("started", if started.is_empty() && !job.is_empty() { clock::iso(now as i64) } else { started });
        card.set("chunks", news.of.map_or_else(|| keep("chunks"), |of| of.to_string()));
        card.set("eta", news.eta.map_or_else(|| keep("eta"), |m| clock::iso((now + m * 60.0) as i64)));
        if matches!(state, "DONE" | "IDLE") || job.is_empty() {
            card.set("eta", "");
        }
        self.write_card(agent, &card)?;
        // The history has every update of an agent without a log of its own, otherwise only another state or job.
        if card.get("log").is_empty() || state != old.get("state") || card.get("job") != old.get("job") {
            let job = if job.is_empty() { String::new() } else { format!(" {}", card.get("job")) };
            append(&self.history_file(agent), &format!("{} {state}{job}: {}\n", card.get("updated"), card.get("note")))?;
        }
        Ok(card)
    }

    /// How long ago any other agent's card last changed.
    pub fn last_news(&self, but: &str) -> Duration {
        let files = fs::read_dir(self.status_folder()).into_iter().flatten().flatten();
        let others = files.filter(|f| f.file_name().to_str().is_some_and(|n| n.strip_suffix(".txt").is_some_and(|n| n != but)));
        others.filter_map(|f| f.metadata().ok()?.modified().ok()?.elapsed().ok()).min().unwrap_or(Duration::MAX)
    }

    /// Put a card back exactly as it was, with its time.
    pub fn restore(&self, agent: &str, card: &Card) -> io::Result<()> {
        let _lock = self.lock(agent)?;
        self.write_card(agent, card)
    }

    fn write_card(&self, agent: &str, card: &Card) -> io::Result<()> {
        let text: String = KEYS.iter().map(|k| format!("{k}={}\n", card.get(k))).collect();
        replace(&self.card_file(agent), text)
    }

    /// Paths in our folder are kept without it, so they work both on the desktop and in Claude's sandbox.
    fn relative(&self, path: &Path) -> String {
        let real = path.canonicalize().unwrap_or_else(|_| path.into());
        real.strip_prefix(&self.root).unwrap_or(&real).display().to_string()
    }

    /// The agent's own log, or its history if it has none.
    pub fn log_file(&self, agent: &str, card: &Card) -> PathBuf {
        let own = self.root.join(card.get("log")); // an absolute path stays as it is
        if !card.get("log").is_empty() && own.exists() { own } else { self.history_file(agent) }
    }

    // ---- messages ----

    /// All of an agent's messages, with their time. A last line that isn't finished yet is left for later.
    fn messages(&self, agent: &str) -> Vec<(String, String)> {
        let text = read(&self.inbox(agent, "txt"));
        let whole = text.rfind('\n').map_or("", |end| &text[..end]);
        let message = |l: &str| l.split_once('\t').map(|(t, m)| (t.to_string(), m.replace(LINE_SEP, "\n")));
        whole.split('\n').filter_map(message).collect()
    }

    fn read_count(&self, agent: &str) -> usize {
        read(&self.inbox(agent, "read")).trim().parse().unwrap_or(0)
    }

    /// A message from you. It shows in the chat right away, whoever reads it and whenever.
    pub fn send(&self, agent: &str, text: &str) -> io::Result<()> {
        let lines: Vec<String> = text.lines().map(one_line).filter(|l| !l.is_empty()).collect();
        if lines.is_empty() {
            return Ok(());
        }
        let _lock = self.lock(agent)?;
        let inbox = format!("{}\t{}\n", clock::iso_now(), lines.join(&LINE_SEP.to_string()));
        append(&self.inbox(agent, "txt"), &inbox)?;
        self.add_to_chat(agent, "You", &lines.join("\n"))
    }

    /// All messages, and how many of them are new.
    pub fn counts(&self, agent: &str) -> (usize, usize) {
        let all = self.messages(agent).len();
        (all, all.saturating_sub(self.read_count(agent)))
    }

    /// Whether you sent it `/stop`, and it hasn't read that yet.
    pub fn stop_asked(&self, agent: &str) -> bool {
        self.messages(agent).iter().skip(self.read_count(agent)).any(|(_, text)| is_stop(text))
    }

    /// What's new since the last time, oldest first. That marks it as read.
    pub fn take(&self, agent: &str) -> io::Result<Vec<String>> {
        self.take_after(agent, |_| ())
    }

    /// The same, but `keep` gets the messages before they're marked. If this program is ended in between, they come again instead of
    /// being lost.
    pub fn take_after(&self, agent: &str, keep: impl FnOnce(&[String])) -> io::Result<Vec<String>> {
        let _lock = self.lock(agent)?;
        let (all, seen) = (self.messages(agent), self.read_count(agent));
        let count = all.len();
        let new: Vec<String> = all.into_iter().skip(seen).map(|(_, text)| text).collect();
        if !new.is_empty() {
            keep(&new);
            replace(&self.inbox(agent, "read"), count.to_string())?;
        }
        Ok(new)
    }

    /// A message that was taken but not dealt with. It's new again, and isn't added to the chat a second time.
    pub fn put_back(&self, agent: &str, text: &str) -> io::Result<()> {
        let _lock = self.lock(agent)?;
        append(&self.inbox(agent, "txt"), &format!("{}\t{}\n", clock::iso_now(), text.replace('\n', &LINE_SEP.to_string())))
    }

    /// Messages that an agent answered in its chat while a job was paused. The job gets them too when it goes on.
    pub fn keep_for_job(&self, agent: &str, messages: &[String]) -> io::Result<()> {
        let _lock = self.lock(agent)?;
        messages.iter().try_for_each(|m| append(&self.inbox(agent, "job"), &format!("{}\n", m.replace('\n', &LINE_SEP.to_string()))))
    }

    pub fn kept_for_job(&self, agent: &str) -> io::Result<Vec<String>> {
        let _lock = self.lock(agent)?;
        let kept: Vec<String> = read(&self.inbox(agent, "job")).lines().map(|l| l.replace(LINE_SEP, "\n")).collect();
        if !kept.is_empty() {
            replace(&self.inbox(agent, "job"), "")?;
        }
        Ok(kept)
    }

    /// The newest message: its time, the text, and how many are still unread.
    pub fn last_message(&self, agent: &str) -> Option<(String, String, usize)> {
        let (_, unread) = self.counts(agent);
        self.messages(agent).pop().map(|(time, text)| (time, text, unread))
    }

    // ---- chats ----

    /// Add to a chat. Not while it's being cleared, or this could end up nowhere.
    pub fn say(&self, chat: &str, who: &str, text: &str) -> io::Result<()> {
        let _lock = self.lock(chat)?;
        self.add_to_chat(chat, who, text)
    }

    fn add_to_chat(&self, chat: &str, who: &str, text: &str) -> io::Result<()> {
        let lines: Vec<&str> = text.trim().lines().map(str::trim_end).collect();
        append(&self.chat_file(chat), &format!("{} {who}: {}\n", clock::iso_now(), lines.join("\n")))
    }

    /// Move a chat to its archive and start it empty. Whoever writes there starts a new conversation. `lead` has one for both its own chat
    /// and the group's.
    pub fn clear(&self, chat: &str, lead: &str) -> io::Result<PathBuf> {
        static CLEARS: AtomicU64 = AtomicU64::new(0);
        let _lock = self.lock(chat)?;
        let (from, to) = (self.chat_file(chat), self.chat_folder().join(format!("archive/{chat}.md")));
        let text = read(&from);
        if !text.trim().is_empty() {
            append(&to, &format!("\n## Archived {} (chat cleared)\n\n{text}", clock::iso_now()))?;
            File::options().write(true).truncate(true).open(&from)?;
        }
        // Tells an agent that's still answering not to bring the old conversation back.
        let count = CLEARS.fetch_add(1, Ordering::Relaxed);
        replace(&self.cleared_file(), format!("{} {} {count}", clock::now(), std::process::id()))?;
        let files = fs::read_dir(self.chat_folder()).into_iter().flatten().flatten().map(|f| f.path());
        let is_of_group = |p: &PathBuf| {
            p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.ends_with("_group_session.txt") || n.ends_with("_group_seen.txt"))
        };
        let (own, of_group) = (self.session_file(if chat == "group" { lead } else { chat }), files.filter(is_of_group));
        for file in of_group.filter(|_| chat == "group").chain([own]).filter(|f| f.exists()) {
            replace(&file, "")?;
        }
        Ok(to)
    }
}

/// Max lines and bytes kept in an agent's live stream file before trimming (keeps the thinking pane fast and logs small).
pub const STREAM_MAX_LINES: usize = 2000;
pub const STREAM_MAX_BYTES: u64 = 200 << 10;

/// Writes what an agent is thinking and doing to `dashboard/stream/<agent>.log`, keeping the file bounded.
///
/// Line prefixes:
/// - `--- YYYY-MM-DD HH:MM:SS · <label> ---` starts a new turn.
/// - `  <text>` is thought text (streamed chunk by chunk).
/// - `▸ <step>` is a tool or command step.
///
/// What it answers isn't in here: that's in its chat, or in the job's log and report.
pub struct Stream {
    path: PathBuf,
    max_lines: usize,
    max_bytes: u64,
    keep_lines: usize,
    keep_bytes: u64,
    size: u64,
    lines: usize,
    at_line_start: bool,
}

impl Stream {
    pub fn start(desk: &Desk, agent: &str, label: &str) -> Self {
        Self::at(desk.stream_file(agent), label, STREAM_MAX_LINES, STREAM_MAX_BYTES)
    }

    pub fn at(path: PathBuf, label: &str, max_lines: usize, max_bytes: u64) -> Self {
        // Trim down to 4/5 of the cap so we don't rewrite the file on every appended line.
        let keep_lines = (max_lines * 4 / 5).max(1);
        let keep_bytes = (max_bytes * 4 / 5).max(64);
        let (size, lines, at_line_start) = match fs::read(&path) {
            Ok(bytes) => (bytes.len() as u64, bytes.iter().filter(|b| **b == b'\n').count(), bytes.is_empty() || bytes.ends_with(b"\n")),
            Err(_) => (0, 0, true),
        };
        let mut stream = Stream { path, max_lines, max_bytes, keep_lines, keep_bytes, size, lines, at_line_start };
        let local = clock::Local::at(clock::seconds());
        let label = one_line(label);
        let sep = if label.is_empty() {
            format!("--- {} {} ---\n", local.date(), local.stamp())
        } else {
            format!("--- {} {} · {label} ---\n", local.date(), local.stamp())
        };
        if !stream.at_line_start {
            stream.write("\n");
        }
        stream.write(&sep);
        stream.at_line_start = true;
        stream.trim_if_needed();
        stream
    }

    pub fn hear(&mut self, what: &crate::harness::Heard) {
        use crate::harness::Heard;
        match *what {
            Heard::Thought(piece) => self.thought(piece),
            Heard::Step(step) => self.step(step),
            _ => {}
        }
    }

    pub fn thought(&mut self, piece: &str) {
        if piece.is_empty() {
            return;
        }
        let mut buf = String::new();
        for ch in piece.chars() {
            if ch == '\r' {
                continue;
            }
            if ch == '\n' {
                buf.push('\n');
                self.at_line_start = true;
            } else {
                if self.at_line_start {
                    buf.push_str("  ");
                    self.at_line_start = false;
                }
                buf.push(ch);
            }
        }
        if !buf.is_empty() {
            self.write(&buf);
            self.trim_if_needed();
        }
    }

    pub fn step(&mut self, step: &str) {
        let step = one_line(step);
        if step.is_empty() {
            return;
        }
        if !self.at_line_start {
            self.write("\n");
        }
        self.write(&format!("▸ {step}\n"));
        self.at_line_start = true;
        self.trim_if_needed();
    }

    fn write(&mut self, text: &str) {
        if append(&self.path, text).is_ok() {
            self.size += text.len() as u64;
            self.lines += text.bytes().filter(|b| *b == b'\n').count();
        }
    }

    fn trim_if_needed(&mut self) {
        if self.size <= self.max_bytes && self.lines <= self.max_lines {
            return;
        }
        let Ok(bytes) = fs::read(&self.path) else { return };
        let text = String::from_utf8_lossy(&bytes);
        let mut kept: Vec<&str> = text.split_inclusive('\n').collect();
        if kept.len() > self.keep_lines {
            kept.drain(..kept.len() - self.keep_lines);
        }
        let mut total: usize = kept.iter().map(|l| l.len()).sum();
        let max_bytes = usize::try_from(self.keep_bytes).unwrap_or(usize::MAX);
        while kept.len() > 1 && total > max_bytes {
            total -= kept.remove(0).len();
        }
        let mut out = kept.concat();
        if out.len() > max_bytes {
            let mut from = out.len() - max_bytes;
            while !out.is_char_boundary(from) {
                from += 1;
            }
            out = out[from..].to_string();
        }
        if replace(&self.path, &out).is_ok() {
            self.size = out.len() as u64;
            self.lines = out.bytes().filter(|b| *b == b'\n').count();
            self.at_line_start = out.is_empty() || out.ends_with('\n');
        }
    }
}

/// An empty folder for a test, gone when it's dropped.
#[cfg(test)]
pub struct Temp(pub PathBuf);

#[cfg(test)]
impl Temp {
    pub fn new() -> Self {
        static COUNT: AtomicU64 = AtomicU64::new(0);
        let name = format!("bobs-test-{}-{}", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed));
        let path = std::env::temp_dir().canonicalize().unwrap().join(name);
        fs::create_dir_all(&path).unwrap();
        Temp(path)
    }

    /// A small program in it, for a test to run. Another program writes it: while this one has a file open for writing, any program that a
    /// test on another thread starts just then has it open too, and running it fails with "Text file busy".
    pub fn program(&self, name: &str, text: &str) -> PathBuf {
        let path = self.0.join(name);
        let mut writer = std::process::Command::new("sh");
        writer.args(["-c", "cat > \"$1\" && chmod 755 \"$1\"", "sh"]).arg(&path).stdin(std::process::Stdio::piped());
        let mut child = writer.spawn().unwrap();
        std::io::Write::write_all(&mut child.stdin.take().unwrap(), text.as_bytes()).unwrap();
        assert!(child.wait().unwrap().success());
        path
    }
}

#[cfg(test)]
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_card_keeps_what_belongs_to_its_job() {
        let temp = Temp::new();
        let desk = Desk::at(&temp.0);
        fs::create_dir_all(temp.0.join("qwen")).unwrap();
        let log = temp.0.join("qwen/log.md");
        fs::write(&log, "x").unwrap();
        let news = News { job: Some("a"), chunk: Some("2".into()), note: " two\n words ", log: Some(&log), of: Some(5), eta: Some(10.0) };
        let first = desk.report("qwen", "RUNNING", &news).unwrap();
        assert_eq!(desk.card("qwen"), first);
        assert_eq!((first.get("note"), first.get("log"), first.get("chunks")), ("two words", "qwen/log.md", "5"));
        assert_eq!(desk.log_file("qwen", &first), log);
        assert!(!first.get("started").is_empty() && !first.get("eta").is_empty());
        let second = desk.report("qwen", "WAITING", &News { note: "x", ..News::default() }).unwrap();
        for key in ["job", "chunk", "log", "started", "chunks", "eta"] {
            assert_eq!(second.get(key), first.get(key), "{key}");
        }
        let other = desk.report("qwen", "RUNNING", &News { job: Some("b"), ..News::default() }).unwrap();
        assert_eq!((other.get("chunk"), other.get("log"), other.get("chunks"), other.get("eta")), ("", "", "", ""));
        desk.restore("qwen", &first).unwrap();
        assert_eq!(desk.card("qwen"), first);
        assert_eq!(read(&desk.history_file("qwen")).lines().count(), 3);
    }

    #[test]
    fn messages_are_read_once_and_keep_their_lines() {
        let temp = Temp::new();
        let desk = Desk::at(&temp.0);
        desk.send("qwen", "  one\n\n two   words \t").unwrap();
        desk.send("qwen", " \n ").unwrap();
        desk.send("qwen", "three").unwrap();
        assert_eq!(desk.counts("qwen"), (2, 2));
        assert_eq!(desk.take("qwen").unwrap(), ["one\ntwo words", "three"]);
        assert_eq!((desk.take("qwen").unwrap().len(), desk.counts("qwen")), (0, (2, 0)));
        assert_eq!(desk.last_message("qwen").unwrap().1, "three");
        append(&desk.inbox("qwen", "txt"), "2026-12-20T00:00:00Z\tnot finis").unwrap();
        assert_eq!(desk.counts("qwen"), (2, 0));
        assert!(!desk.stop_asked("checker"));
        desk.send("checker", " /STOP ").unwrap();
        assert!(desk.stop_asked("checker"));
        desk.take("checker").unwrap();
        assert!(!desk.stop_asked("checker"));
        let lines = read(&desk.chat_file("checker")).lines().count();
        desk.put_back("checker", "a\nb").unwrap();
        assert_eq!((desk.take("checker").unwrap(), read(&desk.chat_file("checker")).lines().count()), (vec!["a\nb".to_string()], lines));
        desk.keep_for_job("checker", &["x\ny".into(), "z".into()]).unwrap();
        assert_eq!(
            (desk.kept_for_job("checker").unwrap(), desk.kept_for_job("checker").unwrap().len()),
            (vec!["x\ny".to_string(), "z".into()], 0)
        );
    }

    #[test]
    fn a_message_goes_to_only_one_reader() {
        let temp = Temp::new();
        let desk = Desk::at(&temp.0);
        let taken = std::thread::scope(|s| {
            let readers: Vec<_> = (0..4)
                .map(|_| {
                    s.spawn(|| {
                        let mut mine = 0;
                        for _ in 0..200 {
                            mine += desk.take("qwen").unwrap().len();
                        }
                        mine
                    })
                })
                .collect();
            for i in 0..50 {
                desk.send("qwen", &format!("m{i}")).unwrap();
            }
            readers.into_iter().map(|r| r.join().unwrap()).sum::<usize>()
        });
        assert_eq!(taken + desk.take("qwen").unwrap().len(), 50);
    }

    #[test]
    fn clearing_keeps_the_old_messages_and_starts_fresh() {
        let temp = Temp::new();
        let desk = Desk::at(&temp.0);
        for of in ["claude", "qwen", "qwen_group"] {
            replace(&desk.session_file(of), "abc").unwrap();
        }
        replace(&desk.seen_file("qwen"), "5").unwrap();
        desk.say("qwen", "Qwen", "hello\nthere").unwrap();
        let archive = desk.clear("qwen", "claude").unwrap();
        let before = read(&desk.cleared_file());
        assert!(read(&archive).contains("Qwen: hello\nthere\n"));
        let left = || ["claude", "qwen", "qwen_group"].map(|of| read(&desk.session_file(of)));
        assert_eq!((read(&desk.chat_file("qwen")), left()), (String::new(), ["abc", "", "abc"].map(String::from)));
        desk.clear("group", "claude").unwrap();
        assert_ne!(read(&desk.cleared_file()), before, "whoever is still answering can tell");
        assert_eq!((left(), read(&desk.seen_file("qwen"))), (["", "", ""].map(String::from), String::new()));
    }

    #[test]
    fn a_name_cannot_leave_the_folder() {
        assert_eq!(name("Codex").as_deref(), Ok("codex"));
        for bad in ["", "../x", "a/b", "a b", "."] {
            assert!(name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn stream_writes_separator_thoughts_and_steps() {
        let temp = Temp::new();
        let path = temp.0.join("qwen.log");
        let mut s = Stream::at(path.clone(), "job: map", 200, 10_000);
        s.thought("Let me ");
        s.thought("check.\nLine 2");
        s.step("$ ls -a");
        s.hear(&crate::harness::Heard::Said("Found two files."));
        let text = read(&path);
        let lines: Vec<&str> = text.lines().collect();
        assert!(lines[0].starts_with("--- ") && lines[0].ends_with(" · job: map ---"), "{text}");
        assert_eq!(lines[1], "  Let me check.");
        assert_eq!(lines[2], "  Line 2");
        assert_eq!(lines[3], "▸ $ ls -a");
        assert_eq!(lines.len(), 4, "the answer isn't in it: {text}");
        let mut s2 = Stream::at(path.clone(), "chat", 200, 10_000);
        s2.thought("again");
        let text2 = read(&path);
        assert_eq!(text2.matches("--- ").count(), 2, "{text2}");
        assert!(text2.contains("· chat ---\n  again"), "{text2}");
    }

    #[test]
    fn stream_is_bounded_by_lines_and_bytes() {
        let temp = Temp::new();
        let by_lines = temp.0.join("lines.log");
        let mut s = Stream::at(by_lines.clone(), "t", 50, 100_000);
        for i in 0..120 {
            s.thought(&format!("thought {i}\n"));
        }
        let text = read(&by_lines);
        assert!(text.lines().count() <= 50, "got {} lines", text.lines().count());
        assert!(text.contains("thought 119") && !text.contains("thought 0\n"), "{text}");

        let by_bytes = temp.0.join("bytes.log");
        let mut s = Stream::at(by_bytes.clone(), "t", 5000, 300);
        for i in 0..30 {
            s.thought(&format!("chunk {i:02} abcdefghijklmnop\n"));
        }
        let text = read(&by_bytes);
        assert!(text.len() <= 300, "got {} bytes", text.len());
        assert!(text.contains("chunk 29"), "{text}");
    }

    #[test]
    fn model_file_is_ignored_by_cards_and_respects_settings_mtime() {
        use std::os::unix::fs::MetadataExt;
        use std::time::SystemTime;
        let temp = Temp::new();
        let desk = Desk::at(&temp.0);
        let settings = temp.0.join("settings.json");
        fs::write(&settings, "{}").unwrap();
        desk.set_model("qwen", "demo-a in Hermes").unwrap();
        assert_eq!(desk.model("qwen").as_deref(), Some("demo-a in Hermes"));
        assert!(desk.cards().is_empty(), ".model must not be treated as a card");

        let ino_before = fs::metadata(desk.model_file("qwen")).unwrap().ino();
        desk.set_model("qwen", "demo-a in Hermes").unwrap();
        assert_eq!(fs::metadata(desk.model_file("qwen")).unwrap().ino(), ino_before, "unchanged text skips rewrite");

        desk.set_model("qwen", "demo-b in Hermes").unwrap();
        assert_eq!(desk.model("qwen").as_deref(), Some("demo-b in Hermes"));

        let older = SystemTime::now() - Duration::from_secs(60);
        fs::File::options().write(true).open(desk.model_file("qwen")).unwrap().set_modified(older).unwrap();
        assert_eq!(desk.model("qwen"), None, "older than settings.json is ignored");

        desk.set_model("qwen", "demo-b in Hermes").unwrap();
        assert_eq!(desk.model("qwen").as_deref(), Some("demo-b in Hermes"), "same text rewrites when stale");
    }
}
