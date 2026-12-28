//! What the board shows: cards, chats, and how busy the desktop is. Read from files and `/proc`, on threads of their own.

use crate::agents::{self, helpers, lead};
use crate::agy_quota::{self, AgyQuota};
use crate::clock::{self, Local, clock};
use crate::credit::{self, Credit};
use crate::desk::Card;
use crate::jobs;
use crate::models::ServerModels;
use crate::net;
use crate::paths::{desk, places, read, replace};
use crate::process;
use crate::system::{self, Gpu};
use crate::ui::wrap::clean;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

pub const WEATHER_EVERY: f64 = 20.0 * 60.0;
/// Only the last 64 KB of history or group chat is scanned, keeping board refreshes fast on long logs.
const HISTORY_TAIL: u64 = 64 << 10;
/// Silent gaps longer than 15 minutes are ignored so sleep or forgotten sessions don't inflate working time.
const MAX_WORK_GAP: i64 = 15 * 60;

/// The cards from the last look, the group chat first.
#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub cards: Vec<(String, Card)>,
    /// The last lines of each agent's log.
    pub activity: HashMap<String, Vec<String>>,
    /// The last lines of each agent's live thinking stream.
    pub streams: HashMap<String, Vec<StreamLine>>,
    /// Daily counts, last reply and recent jobs parsed from each agent's history file.
    pub stats: HashMap<String, HistoryStats>,
    /// Token usage from `<agent>_context.txt` for running jobs.
    pub contexts: HashMap<String, ContextUse>,
    /// Live model text from `dashboard/status/<agent>.model` (fresh vs `settings.json`).
    pub models: HashMap<String, String>,
    /// How many messages the group chat has, and who wrote the last one when.
    pub group: Option<(usize, String, String)>,
    /// How many group chat messages were posted today (local time).
    pub group_today: usize,
    /// Seconds since the watcher's last sign of life.
    pub watcher: Option<f64>,
    pub resources: Resources,
    pub lessons: (usize, usize),
}

/// One job row shown in an agent card's recent jobs list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobEntry {
    pub name: String,
    pub state: String,
    /// Measured running seconds; `None` if no RUNNING span preceded the ending line.
    pub took: Option<i64>,
    pub at: i64,
}

/// Duration and timestamp of the agent's most recent completed chat reply.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReplyEntry {
    pub took: i64,
    pub at: i64,
}

/// Daily totals and recent job history parsed from an agent's status log.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HistoryStats {
    pub jobs_today: usize,
    pub answers_today: usize,
    pub working_today: i64,
    pub last_reply: Option<ReplyEntry>,
    /// Finished or paused jobs, newest first.
    pub recent_jobs: Vec<JobEntry>,
}

/// Token count and window size reported for an active job.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContextUse {
    pub used: u64,
    pub total: u64,
}

/// Kind of line written by `desk::Stream` into the live thinking log.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamKind {
    Separator,
    Thought,
    Step,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StreamLine {
    pub kind: StreamKind,
    pub text: String,
}

/// Last 32 KB of a live thinking log, enough to fill the thinking pane.
const STREAM_TAIL: u64 = 32 << 10;

/// Parses lines written by `desk::Stream` (`--- ... ---` separator, `▸ ` step, otherwise thought).
pub fn parse_stream(text: &str) -> Vec<StreamLine> {
    text.lines()
        .filter_map(|line| {
            let raw = line.trim_end();
            if raw.is_empty() {
                return None;
            }
            if raw.starts_with("--- ") && raw.ends_with(" ---") {
                Some(StreamLine { kind: StreamKind::Separator, text: clean(raw) })
            } else if let Some(rest) = raw.strip_prefix("▸ ") {
                Some(StreamLine { kind: StreamKind::Step, text: clean(rest) })
            } else {
                let body = raw.strip_prefix("  ").unwrap_or(raw);
                (!body.trim().is_empty()).then(|| StreamLine { kind: StreamKind::Thought, text: clean(body) })
            }
        })
        .collect()
}

fn stream_tail(name: &str) -> Vec<StreamLine> {
    let Some((text, _)) = tail(&desk().stream_file(name), STREAM_TAIL) else { return Vec::new() };
    parse_stream(&text)
}

impl Snapshot {
    pub fn watcher_is_on(&self) -> bool {
        self.watcher.is_some_and(|age| age < 30.0)
    }

    pub fn card(&self, name: &str) -> Option<&Card> {
        self.cards.iter().find(|(n, _)| n == name).map(|(_, c)| c)
    }
}

/// The state to show, and when it was updated. One that says RUNNING without any news for a while probably died.
pub fn state(name: &str, card: &Card, now: f64) -> (String, f64) {
    let updated = card.updated().map_or(now, |t| t as f64);
    // Agents in the settings say something every minute. The lead can also have a job of the Claude in the app on its card.
    let patience = match agents::named(name) {
        Some(agent) if agent.is_lead() => 15.0,
        Some(_) => 4.0,
        None => 5.0,
    };
    let state = card.get("state").to_uppercase();
    (if state == "RUNNING" && now - updated > patience * 60.0 { "STALE".into() } else { state }, updated)
}

fn group_card() -> Card {
    let changed = desk().chat_file("group").metadata().and_then(|m| m.modified()).ok();
    let changed = changed.and_then(|t| t.elapsed().ok()).map_or(0, |d| d.as_secs() as i64);
    let mut card = Card::default();
    card.set("state", "GROUP");
    card.set("updated", clock::iso(clock::seconds() - changed));
    let note = match (lead(), agents::names(helpers())) {
        (None, _) => "No agents yet. Add one with `a` (the first one leads).".to_string(),
        (Some(l), others) if others.is_empty() => format!("Everyone sees it. {} answers.", l.title()),
        (Some(l), others) => format!("Everyone sees it. {others} speak up if they have something; {} answers.", l.title()),
    };
    card.set("note", note);
    card.set("log", "dashboard/chat/group.md");
    card
}

pub fn cards() -> Vec<(String, Card)> {
    cards_with(desk().cards(), agents::all())
}

fn cards_with(mut all: Vec<(String, Card)>, team: &[agents::Agent]) -> Vec<(String, Card)> {
    for agent in team {
        if !all.iter().any(|(name, _)| *name == agent.name) {
            let mut card = Card::default();
            card.set("agent", &agent.name);
            card.set("state", "IDLE");
            card.set("note", "New. Press Enter to write to it.");
            all.push((agent.name.clone(), card));
        }
    }
    // In the order of the settings. Any other agent goes after these, A-Z.
    all.sort_by_key(|(name, _)| (team.iter().position(|a| a.name == *name).unwrap_or(team.len()), name.clone()));
    all.insert(0, ("group".into(), group_card()));
    all
}

pub fn watcher_age() -> Option<f64> {
    Some(desk().alive_file().metadata().ok()?.modified().ok()?.elapsed().map_or(0.0, |d| d.as_secs_f64()))
}

/// The end of a file, from the start of a line. Also says how long the file is if this isn't all of it.
fn tail(path: &Path, most: u64) -> Option<(String, Option<u64>)> {
    let mut file = File::open(path).ok()?;
    let size = file.metadata().ok()?.len();
    let start = size.saturating_sub(most);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut data = Vec::new();
    file.take(most).read_to_end(&mut data).ok()?;
    let text = String::from_utf8_lossy(&data).into_owned();
    if start == 0 {
        return Some((text, None));
    }
    Some((text.split_once('\n').map_or(String::new(), |(_, rest)| rest.to_string()), Some(size)))
}

/// A line's time and the rest of it, if it starts with one.
fn dated(line: &str) -> Option<(&str, &str)> {
    let (time, rest) = line.split_once(' ')?;
    clock::parse_iso(time).map(|_| (time, rest))
}

/// `Name: text`
fn speaker(text: &str) -> Option<(&str, &str)> {
    let (who, said) = text.split_once(':')?;
    let fits = !who.is_empty() && who.chars().count() <= 24 && who.chars().all(|c| c.is_ascii_alphanumeric() || "_.- ".contains(c));
    fits.then(|| (who.trim(), said.trim()))
}

fn is_chat(path: &Path) -> bool {
    path.parent().is_some_and(|p| p == desk().chat_folder())
}

/// The last lines of an agent's log, for the free rows on its card. A chat isn't activity: that's shown on the right.
fn activity(name: &str, card: &Card) -> Vec<String> {
    let mut path = desk().log_file(name, card);
    if is_chat(&path) {
        path = desk().history_file(name);
    }
    let Some((text, _)) = tail(&path, 16 << 10) else { return Vec::new() };
    let shown = text.lines().filter(|l| !l.trim().is_empty() && !l.trim().starts_with("```")).map(|l| match dated(l) {
        Some((time, rest)) => clean(&format!("{}  {}", clock(time), rest.trim())),
        None => clean(l.trim_end()),
    });
    let all: Vec<String> = shown.collect();
    all[all.len().saturating_sub(24)..].to_vec()
}

/// The last lines of an agent's log, for the plain snapshot. In a chat, a message is one line, and there are four at most.
pub fn log_tail(name: &str, card: &Card) -> Vec<String> {
    let path = desk().log_file(name, card);
    let Some((text, _)) = tail(&path, 16 << 10) else { return Vec::new() };
    let in_chat = is_chat(&path);
    let mut all: Vec<String> = Vec::new();
    for line in text.lines().filter(|l| !l.trim().is_empty() && !l.trim().starts_with("```")) {
        match (dated(line), all.last_mut()) {
            (Some((time, rest)), _) => all.push(format!("{}  {}", clock(time), rest.trim_end().replace('\t', "  "))),
            (None, Some(last)) if in_chat => *last += &format!(" {}", line.trim()),
            (None, None) if in_chat => {}
            (None, _) => all.push(line.trim_end().replace('\t', "  ")),
        }
    }
    all.split_off(all.len().saturating_sub(if in_chat { 4 } else { 8 }))
}

/// Reads `<used> tokens used of <total>` from `<agent>_context.txt`.
pub fn parse_context(text: &str) -> Option<ContextUse> {
    let line = text.lines().find(|l| !l.trim().is_empty())?;
    let (used, rest) = line.trim().split_once(" tokens used of ")?;
    let used = used.trim().parse::<u64>().ok()?;
    let total = rest.split_whitespace().next()?.parse::<u64>().ok()?;
    (total > 0).then_some(ContextUse { used, total })
}

fn context_use(name: &str, card: &Card, now: f64) -> Option<ContextUse> {
    let job = card.get("job");
    if job.is_empty() || job == "chat" || state(name, card, now).0 != "RUNNING" {
        return None;
    }
    let path = jobs::folder(name, job).join(format!("{name}_context.txt"));
    parse_context(&read(&path))
}

/// Returns `(unix_ts, state, job)` for a history log line; skips unrecognized lines (such as a cut first line).
fn parse_history_line(line: &str) -> Option<(i64, String, String)> {
    let (time, rest) = dated(line)?;
    let ts = clock::parse_iso(time)?;
    let head = rest.split_once(':').map_or(rest, |(h, _)| h).trim();
    let (state, job) = match head.split_once(' ') {
        Some((s, j)) => (s.trim().to_uppercase(), j.trim().to_string()),
        None => (head.to_uppercase(), String::new()),
    };
    matches!(state.as_str(), "RUNNING" | "DONE" | "IDLE" | "WAITING" | "BLOCKED" | "ERROR").then_some((ts, state, job))
}

/// Adds optional durations, staying `None` only when neither leg had measured RUNNING time.
fn sum_took(a: Option<i64>, b: Option<i64>) -> Option<i64> {
    match (a, b) {
        (Some(x), Some(y)) => Some(x + y),
        (Some(x), None) | (None, Some(x)) => Some(x),
        (None, None) => None,
    }
}

/// Accumulates elapsed RUNNING time and whether the run answered chat messages before ending.
struct ActiveRun {
    worked: i64,
    has_worked: bool,
    saw_chat: bool,
}

/// Parses an agent's history log (`dashboard/status/<agent>.log`) into daily counts, last chat reply, and recent jobs (newest first).
pub fn parse_history(text: &str, today_date: &str) -> HistoryStats {
    let mut stats = HistoryStats::default();
    let mut prev: Option<(i64, String)> = None;
    let mut run: Option<ActiveRun> = None;
    let is_today = |ts: i64| Local::at(ts).date() == today_date;

    for line in text.lines() {
        let Some((ts, st, job)) = parse_history_line(line) else { continue };
        let prev_state = prev.as_ref().map(|(_, s)| s.as_str()).unwrap_or("");
        // Count elapsed time since the last RUNNING line, clamped to local midnight for today's total.
        if let Some((prev_ts, _)) = prev.as_ref().filter(|(_, s)| s == "RUNNING") {
            let dt = ts - prev_ts;
            if dt > 0 && dt <= MAX_WORK_GAP {
                if is_today(ts) {
                    let add = if is_today(*prev_ts) { dt } else { dt.min(Local::at(ts).since_midnight()) };
                    stats.working_today += add;
                }
                if let Some(r) = run.as_mut() {
                    r.worked += dt;
                    r.has_worked = true;
                }
            }
        }
        match st.as_str() {
            "RUNNING" => match run.as_mut() {
                Some(r) => {
                    if job == "chat" {
                        r.saw_chat = true;
                    }
                }
                None => {
                    run = Some(ActiveRun { worked: 0, has_worked: false, saw_chat: job == "chat" });
                }
            },
            "DONE" => {
                let took = run.take().and_then(|r| r.has_worked.then_some(r.worked));
                if !job.is_empty() && job != "chat" {
                    // Collapse back-to-back DONE lines for the same job so it counts once.
                    let dup_done =
                        prev_state == "DONE" && stats.recent_jobs.last().is_some_and(|last| last.name == job && last.state == "DONE");
                    if !dup_done {
                        if is_today(ts) {
                            stats.jobs_today += 1;
                        }
                        // Merge resumed runs of the same job into one recent-jobs row.
                        if let Some(last) = stats.recent_jobs.last_mut().filter(|l| l.name == job) {
                            last.state = "DONE".into();
                            last.at = ts;
                            last.took = sum_took(last.took, took);
                        } else {
                            stats.recent_jobs.push(JobEntry { name: job, state: "DONE".into(), took, at: ts });
                        }
                    }
                }
            }
            "WAITING" | "BLOCKED" | "ERROR" => {
                let took = run.take().and_then(|r| r.has_worked.then_some(r.worked));
                if !job.is_empty() && job != "chat" {
                    if let Some(last) = stats.recent_jobs.last_mut().filter(|l| l.name == job) {
                        last.state = st.clone();
                        last.at = ts;
                        last.took = sum_took(last.took, took);
                    } else {
                        stats.recent_jobs.push(JobEntry { name: job, state: st.clone(), took, at: ts });
                    }
                }
            }
            "IDLE" => {
                if let Some(r) = run.take()
                    && r.saw_chat
                    && r.has_worked
                {
                    if is_today(ts) {
                        stats.answers_today += 1;
                    }
                    stats.last_reply = Some(ReplyEntry { took: r.worked, at: ts });
                }
            }
            _ => {}
        }
        prev = Some((ts, st));
    }
    stats.recent_jobs.reverse();
    stats
}

fn history_stats(name: &str, today_date: &str) -> HistoryStats {
    let Some((text, _)) = tail(&desk().history_file(name), HISTORY_TAIL) else { return HistoryStats::default() };
    parse_history(&text, today_date)
}

/// Whether any local agent's card is currently RUNNING (not STALE).
pub fn has_local_running(cards: &[(String, Card)], now: f64) -> bool {
    cards.iter().skip(1).any(|(name, card)| agents::named(name).is_some_and(|a| a.local) && state(name, card, now).0 == "RUNNING")
}

/// How many messages the group chat has, the last one's writer and time, and how many are from today.
fn group_chat(today_date: &str) -> (Option<(usize, String, String)>, usize) {
    let Some((text, _)) = tail(&desk().chat_file("group"), HISTORY_TAIL) else { return (None, 0) };
    let messages: Vec<(&str, &str)> = text.lines().filter_map(dated).collect();
    let today = messages.iter().filter(|(t, _)| clock::parse_iso(t).is_some_and(|ts| Local::at(ts).date() == today_date)).count();
    let last = messages.last().map(|(time, last)| (messages.len(), speaker(last).map_or("?", |(who, _)| who).to_string(), clock(time)));
    (last, today)
}

/// Everything at once. `meter` remembers what's needed to tell how busy things are.
pub fn look(meter: &mut Meter) -> Snapshot {
    let cards = cards();
    let now = clock::now();
    let today = Local::at(now as i64).date();
    let (group, group_today) = group_chat(&today);
    Snapshot {
        activity: cards.iter().skip(1).map(|(n, c)| (n.clone(), activity(n, c))).collect(),
        streams: cards.iter().skip(1).map(|(n, _)| (n.clone(), stream_tail(n))).collect(),
        stats: cards.iter().skip(1).map(|(n, _)| (n.clone(), history_stats(n, &today))).collect(),
        contexts: cards.iter().skip(1).filter_map(|(n, c)| Some((n.clone(), context_use(n, c, now)?))).collect(),
        models: cards.iter().skip(1).filter_map(|(n, _)| Some((n.clone(), desk().model(n)?))).collect(),
        cards,
        group,
        group_today,
        watcher: watcher_age(),
        resources: meter.look(),
        lessons: crate::notes::Notes::at(&places().root).status(),
    }
}

// ---- how busy the desktop is ----

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Use {
    /// Percent of one core, as top shows it.
    pub cpu: f64,
    /// Bytes.
    pub memory: u64,
}

#[derive(Clone, Debug, Default)]
pub struct Resources {
    /// Percent of all cores.
    pub cpu: Option<f64>,
    /// Used and total, in bytes.
    pub memory: Option<(u64, u64)>,
    /// NVIDIA, AMD, and Intel GPUs worth showing.
    pub gpus: Vec<Gpu>,
    /// Free on the disk that the workspace is on.
    pub disk: Option<u64>,
    /// What each agent's processes started by this bobs use.
    pub agents: BTreeMap<String, Use>,
}

#[derive(Default)]
pub struct Meter {
    last: Option<Instant>,
    /// The processor time of each process at the last look.
    ticks: HashMap<u32, u64>,
    idle: Option<(u64, u64)>,
    intel: system::Intel,
    shown: Resources,
}

impl Meter {
    /// A new look every 2 seconds at most.
    fn look(&mut self) -> Resources {
        let now = Instant::now();
        let since = self.last.map(|l| now - l);
        if since.is_some_and(|s| s < Duration::from_secs(2)) {
            return self.shown.clone();
        }
        self.last = Some(now);
        // SAFETY: sysconf only returns a number.
        let (tick, page) = unsafe { (libc::sysconf(libc::_SC_CLK_TCK).max(1) as f64, libc::sysconf(libc::_SC_PAGESIZE).max(1) as u64) };
        let root = places().root.to_string_lossy();
        let all_pids = process::all_processes();
        let mut stats = HashMap::new();
        let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
        let mut roots: HashMap<u32, String> = HashMap::new();
        for pid in all_pids {
            let Some(stat) = process::stat(pid) else { continue };
            if let Some(ppid) = stat.get(1).and_then(|n| n.parse::<u32>().ok()) {
                children.entry(ppid).or_default().push(pid);
            }
            if let Some(who) = process::bobs_owner(pid, &root) {
                roots.insert(pid, who);
            }
            stats.insert(pid, stat);
        }
        // Propagate ownership from tagged processes to any descendant that cleared its environment.
        let mut owner_of = roots.clone();
        let mut queue: Vec<(u32, String)> = roots.into_iter().collect();
        while let Some((pid, who)) = queue.pop() {
            if let Some(kids) = children.get(&pid) {
                for &kid in kids {
                    if owner_of.entry(kid).or_insert_with(|| who.clone()) == &who {
                        queue.push((kid, who.clone()));
                    }
                }
            }
        }
        let (mut agents, mut ticks) = (BTreeMap::<String, Use>::new(), HashMap::new());
        for (pid, who) in owner_of {
            let Some(stat) = stats.get(&pid) else { continue };
            let field = |i: usize| stat.get(i).and_then(|n| n.parse::<u64>().ok()).unwrap_or(0);
            let used = field(11) + field(12);
            let agent = agents.entry(who).or_default();
            agent.memory += field(21) * page;
            if let (Some(before), Some(since)) = (self.ticks.get(&pid), since) {
                agent.cpu += used.saturating_sub(*before) as f64 / tick / since.as_secs_f64() * 100.0;
            }
            ticks.insert(pid, used);
        }
        self.ticks = ticks;
        self.shown =
            Resources { cpu: self.processor(), memory: memory(), gpus: system::gpus(&mut self.intel), disk: disk(&places().root), agents };
        self.shown.clone()
    }

    fn processor(&mut self) -> Option<f64> {
        let text = read(Path::new("/proc/stat"));
        let times: Vec<u64> = text.lines().next()?.split_whitespace().skip(1).filter_map(|n| n.parse().ok()).collect();
        let now = (times.get(3)? + times.get(4)?, times.iter().sum::<u64>());
        let before = self.idle.replace(now)?;
        let all = now.1.checked_sub(before.1).filter(|a| *a > 0)?;
        Some(100.0 * (1.0 - now.0.saturating_sub(before.0) as f64 / all as f64))
    }
}

fn memory() -> Option<(u64, u64)> {
    let text = read(Path::new("/proc/meminfo"));
    let get = |name: &str| text.lines().find_map(|l| l.strip_prefix(name)?.split_whitespace().next()?.parse::<u64>().ok());
    let total = get("MemTotal:")? * 1024;
    Some((total.saturating_sub(get("MemAvailable:")? * 1024), total))
}

fn disk(path: &Path) -> Option<u64> {
    let path = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).ok()?;
    // SAFETY: statvfs is plain numbers, for which all zeros is a valid value. The call reads the path, which ends with a zero byte,
    // and only writes to `about`.
    let about = unsafe {
        let mut about: libc::statvfs = std::mem::zeroed();
        (libc::statvfs(path.as_ptr(), &raw mut about) == 0).then_some(about)
    }?;
    Some(about.f_bavail as u64 * about.f_frsize as u64)
}

// ---- what comes over the network ----

#[derive(Clone, Debug, Default)]
pub struct Online {
    pub weather: Option<Value>,
    pub weather_error: Option<String>,
    /// Whether the model server is up, whether it's LM Studio, and every model it knows about.
    pub model_server: Option<Result<ServerModels, String>>,
    pub credit: Option<Result<Credit, String>>,
    pub agy_quota: Option<Result<AgyQuota, String>>,
}

type Look = Box<dyn Fn(&Mutex<Online>) + Send>;

/// Keep looking, on threads of their own: weather only when `weather` is set (every 20 minutes), the model server only when configured
/// (every 30 seconds, or 3 seconds while a local agent is running), OpenRouter credit when a key exists, and Antigravity quota when used.
pub fn go_online(local_running: Arc<AtomicBool>) -> Arc<Mutex<Online>> {
    let online = Arc::new(Mutex::new(Online::default()));
    let every = |seconds: f64, wait: f64, look: Look| {
        let online = online.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_secs_f64(wait));
            loop {
                look(&online);
                thread::sleep(Duration::from_secs_f64(seconds));
            }
        })
    };
    let get = |o: &Mutex<Online>, set: &dyn Fn(&mut Online)| set(&mut o.lock().unwrap_or_else(PoisonError::into_inner));
    if !places().settings.weather.trim().is_empty() {
        let file = places().root.join("dashboard/.cache/weather.json");
        let known: Option<Value> = serde_json::from_str(&read(&file)).ok();
        let age = known.as_ref().map(|w| clock::now() - w["_at"].as_f64().unwrap_or(0.0));
        let wait = age.map_or(0.0, |a| (WEATHER_EVERY - a).clamp(0.0, WEATHER_EVERY));
        get(&online, &|o| o.weather = known.clone());
        every(
            WEATHER_EVERY,
            wait,
            Box::new(move |o| match weather() {
                Ok(w) => {
                    let _ = replace(&file, w.to_string());
                    get(o, &|o| (o.weather, o.weather_error) = (Some(w.clone()), None));
                }
                Err(e) => get(o, &|o| o.weather_error = Some(e.clone())),
            }),
        );
    }
    if !places().settings.model_server.is_empty() {
        let online = online.clone();
        thread::spawn(move || {
            loop {
                let models = crate::models::server_models();
                get(&online, &|o| o.model_server = Some(models.clone()));
                let mut waited = 0u32;
                loop {
                    thread::sleep(Duration::from_secs(1));
                    waited += 1;
                    let limit = if local_running.load(Ordering::Relaxed) { 3 } else { 30 };
                    if waited >= limit {
                        break;
                    }
                }
            }
        });
    }
    every(
        300.0,
        0.0,
        Box::new(move |o| {
            let credit = credit::credit();
            get(o, &|o| o.credit = credit.clone());
        }),
    );
    if agy_quota::available() {
        every(
            300.0,
            0.0,
            Box::new(move |o| {
                let quota = agy_quota::quota();
                get(o, &|o| o.agy_quota = quota.clone());
            }),
        );
    }
    online
}

fn is_us_locale() -> bool {
    for var in ["LC_ALL", "LC_MEASUREMENT", "LC_MESSAGES", "LANG"] {
        if let Some(val) = std::env::var_os(var).and_then(|v| v.into_string().ok())
            && !val.is_empty()
        {
            return val.contains("_US");
        }
    }
    false
}

fn weather() -> Result<Value, String> {
    let us = is_us_locale();
    let place: String = places()
        .settings
        .weather
        .trim()
        .bytes()
        .map(|b| if b.is_ascii_alphanumeric() || b"-_.~,".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") })
        .collect();
    let unit = if us { "u" } else { "m" };
    let url = format!("https://wttr.in/{place}?format=j1&{unit}");
    let all = net::get(&url, &[("User-Agent", "curl/8".into())], Duration::from_secs(15))?;
    let (now, today) = (&all["current_condition"][0], &all["weather"][0]);
    let text = |v: &Value| v.as_str().map(|t| t.trim().to_string()).ok_or("wttr.in sent something else".to_string());
    let rain = today["hourly"].as_array().into_iter().flatten().filter_map(|h| h["chanceofrain"].as_str()?.parse::<u64>().ok()).max();
    let (temp_k, feels_k, wind_k, lo_k, hi_k) = if us {
        ("temp_F", "FeelsLikeF", "windspeedMiles", "mintempF", "maxtempF")
    } else {
        ("temp_C", "FeelsLikeC", "windspeedKmph", "mintempC", "maxtempC")
    };
    Ok(json!({
        "_at": clock::now(), "us": us, "place": text(&all["nearest_area"][0]["areaName"][0]["value"])?,
        "temp": text(&now[temp_k])?, "feels": text(&now[feels_k])?, "desc": text(&now["weatherDesc"][0]["value"])?,
        "wind": text(&now[wind_k])?, "lo": text(&today[lo_k])?, "hi": text(&today[hi_k])?, "rain": rain.unwrap_or(0),
    }))
}

// ---- chats ----

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Message,
    Heading,
    Bullet,
    Text,
    Blank,
    /// Only says that there's more before this.
    More,
}

/// A line of a chat. A message has a time and who wrote it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub kind: Kind,
    pub time: String,
    pub who: String,
    pub text: String,
}

/// The end of a chat, up to 200 KB of it. `None` if there's no such file.
pub fn chat(path: &Path) -> Option<Vec<Entry>> {
    const MOST: u64 = 200 << 10;
    let (text, whole) = tail(path, MOST)?;
    let entry = |kind, text: &str| Entry { kind, time: String::new(), who: String::new(), text: text.into() };
    let mut all = Vec::new();
    if let Some(size) = whole {
        all.push(entry(Kind::More, &format!("... showing last {} KB of {:.1} MB ...", MOST >> 10, size as f64 / (1 << 20) as f64)));
    }
    let is_blank = |all: &[Entry]| all.last().is_none_or(|e| matches!(e.kind, Kind::Blank | Kind::More));
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") {
            continue;
        }
        if trimmed.is_empty() {
            if !is_blank(&all) {
                all.push(entry(Kind::Blank, ""));
            }
        } else if let Some((time, rest)) = dated(line) {
            if !is_blank(&all) {
                all.push(entry(Kind::Blank, ""));
            }
            let rest = clean(rest.trim_end());
            let (who, said) = speaker(&rest).unwrap_or(("", &rest));
            let time = clock::parse_iso(time).map_or_else(String::new, |t| clock::Local::at(t).day_clock());
            all.push(Entry { kind: Kind::Message, time, who: who.into(), text: said.into() });
        } else {
            let number = trimmed.starts_with(|c: char| c.is_ascii_digit()) && matches!(trimmed.get(1..3), Some(". " | ") "));
            let bullet = number || trimmed.starts_with("- ") || trimmed.starts_with("* ");
            let kind = if trimmed.starts_with('#') {
                Kind::Heading
            } else if bullet {
                Kind::Bullet
            } else {
                Kind::Text
            };
            all.push(entry(kind, &clean(line.trim_end())));
        }
    }
    while all.pop_if(|e| e.kind == Kind::Blank).is_some() {}
    Some(all)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desk::Temp;
    use std::fs;

    #[test]
    fn new_agent_without_status_file_shows_as_idle_card() {
        let mut existing_card = Card::default();
        existing_card.set("state", "RUNNING");
        existing_card.set("note", "Working");
        let team = [
            agents::Agent::from(&json!({"name": "claude", "harness": "claude"})).unwrap(),
            agents::Agent::from(&json!({"name": "antigravity", "harness": "agy"})).unwrap(),
        ];
        let out = cards_with(vec![("claude".into(), existing_card), ("extra".into(), Card::default())], &team);
        let names: Vec<&str> = out.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["group", "claude", "antigravity", "extra"]);
        assert_eq!(out[2].1.get("state"), "IDLE");
        assert_eq!(out[2].1.get("note"), "New. Press Enter to write to it.");
    }

    #[test]
    fn a_chat_is_read_into_messages_and_lines() {
        let temp = Temp::new();
        let path = temp.0.join("c.md");
        fs::write(
            &path,
            "2026-12-20T15:21:00Z Qwen: hi: there\n\n\n- one\n```\n# T\nmore\n2026-12-20T15:22:00Z no speaker here (x): y\n\n",
        )
        .unwrap();
        let kinds: Vec<(Kind, String, String)> = chat(&path).unwrap().into_iter().map(|e| (e.kind, e.who, e.text)).collect();
        let want = [
            (Kind::Message, "Qwen", "hi: there"),
            (Kind::Blank, "", ""),
            (Kind::Bullet, "", "- one"),
            (Kind::Heading, "", "# T"),
            (Kind::Text, "", "more"),
            (Kind::Blank, "", ""),
            (Kind::Message, "", "no speaker here (x): y"),
        ];
        assert_eq!(kinds, want.map(|(k, w, t)| (k, w.to_string(), t.to_string())));
        fs::write(&path, "x".repeat(150 << 10) + "\n" + &"line\n".repeat(20 << 10)).unwrap();
        let long = chat(&path).unwrap();
        assert!(long[0].text.starts_with("... showing last 200 KB") && long[1].text == "line");
        assert_eq!(chat(&temp.0.join("none")), None);
    }

    #[test]
    fn an_agent_without_news_is_stale() {
        let mut card = Card::default();
        card.set("state", "RUNNING");
        card.set("updated", clock::iso(1_000_000));
        assert_eq!(state("qwen", &card, 1_000_000.0 + 200.0).0, "RUNNING");
        assert_eq!(state("qwen", &card, 1_000_000.0 + 400.0).0, "STALE");
        assert_eq!(state("claude", &card, 1_000_000.0 + 300.0).0, "RUNNING");
    }

    #[test]
    fn a_stream_is_parsed_into_typed_lines() {
        let parsed = parse_stream("--- 2026-12-28 09:50:12 · job: map ---\n  Checking 日本\n▸ $ ls -a\n");
        let want = [
            (StreamKind::Separator, "--- 2026-12-28 09:50:12 · job: map ---"),
            (StreamKind::Thought, "Checking 日本"),
            (StreamKind::Step, "$ ls -a"),
        ];
        assert_eq!(parsed.iter().map(|l| (l.kind, l.text.as_str())).collect::<Vec<_>>(), want);
    }

    #[test]
    fn history_parser_counts_jobs_chats_and_working_time() {
        // Fixed timestamp whose local date is shared by every line below.
        let t0 = clock::parse_iso("2026-06-15T16:00:00Z").unwrap();
        let today = Local::at(t0).date();
        let at = |delta: i64| clock::iso(t0 + delta);
        let log = format!(
            "{} RUNNING fill_sheet: starting\n\
             {} DONE fill_sheet: DONE\n\
             {} RUNNING chat: Working on your message: hello\n\
             {} IDLE: Waiting for you\n\
             {} RUNNING check_links: starting\n\
             {} DONE check_links: DONE ($0.010 so far)\n",
            at(0),
            at(261),  // +4m 21s
            at(600),  // chat start
            at(696),  // +1m 36s
            at(1000), // second job start
            at(1120), // +2m 00s
        );
        let stats = parse_history(&log, &today);
        assert_eq!(stats.jobs_today, 2);
        assert_eq!(stats.answers_today, 1);
        assert_eq!(stats.working_today, 261 + 96 + 120);
        assert_eq!(stats.last_reply, Some(ReplyEntry { took: 96, at: t0 + 696 }));
        assert_eq!(stats.recent_jobs.len(), 2);
        assert_eq!(stats.recent_jobs[0], JobEntry { name: "check_links".into(), state: "DONE".into(), took: Some(120), at: t0 + 1120 });
        assert_eq!(stats.recent_jobs[1], JobEntry { name: "fill_sheet".into(), state: "DONE".into(), took: Some(261), at: t0 + 261 });
    }

    #[test]
    fn history_parser_merges_paused_job_and_handles_lead_repeats() {
        let t0 = clock::parse_iso("2026-06-15T16:00:00Z").unwrap();
        let today = Local::at(t0).date();
        let at = |delta: i64| clock::iso(t0 + delta);
        // Paused job with a chat in between, then resumed and finished.
        let log = format!(
            "{} RUNNING fill_sheet: starting\n\
             {} WAITING fill_sheet: PAUSED (stopped)\n\
             {} RUNNING chat: Working on your message: status\n\
             {} IDLE: Waiting for you\n\
             {} RUNNING fill_sheet: starting\n\
             {} DONE fill_sheet: DONE\n",
            at(0),
            at(120), // 2m
            at(300),
            at(345), // 45s chat
            at(600),
            at(780), // 3m
        );
        let stats = parse_history(&log, &today);
        assert_eq!(stats.jobs_today, 1);
        assert_eq!(stats.answers_today, 1);
        assert_eq!(stats.working_today, 120 + 45 + 180);
        assert_eq!(stats.recent_jobs, vec![JobEntry { name: "fill_sheet".into(), state: "DONE".into(), took: Some(300), at: t0 + 780 }]);

        // Lead repeats RUNNING every minute and changes job name between two IDLE lines.
        let lead_log = format!(
            "{} RUNNING chat: Answering group chat\n\
             {} RUNNING chat: Answering group chat\n\
             {} RUNNING review_notes: checking\n\
             {} IDLE: Waiting for you\n",
            at(0),
            at(60),
            at(120),
            at(150),
        );
        let lead_stats = parse_history(&lead_log, &today);
        assert_eq!(lead_stats.jobs_today, 0);
        assert_eq!(lead_stats.answers_today, 1);
        assert_eq!(lead_stats.working_today, 150);
        assert_eq!(lead_stats.last_reply, Some(ReplyEntry { took: 150, at: t0 + 150 }));
        assert!(lead_stats.recent_jobs.is_empty());
    }

    #[test]
    fn history_parser_handles_open_lines_old_days_cut_first_line_and_big_gaps() {
        let t0 = clock::parse_iso("2026-06-15T16:00:00Z").unwrap();
        let today = Local::at(t0).date();
        let yesterday = t0 - 86_400;
        let log = format!(
            "trunc ated first line: junk\n\
             {} RUNNING old_job: starting\n\
             {} DONE old_job: DONE\n\
             {} RUNNING gap_job: starting\n\
             {} RUNNING gap_job: step 2\n\
             {} DONE gap_job: DONE\n\
             {} RUNNING open_job: still working\n",
            clock::iso(yesterday),
            clock::iso(yesterday + 300),
            clock::iso(t0),
            clock::iso(t0 + 1800), // 30m silent gap (>15m, ignored)
            clock::iso(t0 + 1920), // +2m counted
            clock::iso(t0 + 2000), // open line without an end
        );
        let stats = parse_history(&log, &today);
        assert_eq!(stats.jobs_today, 1, "yesterday's job excluded from TODAY");
        assert_eq!(stats.answers_today, 0);
        assert_eq!(stats.working_today, 120, "gap over 15m and open line excluded");
        assert_eq!(stats.last_reply, None);
        assert_eq!(stats.recent_jobs.len(), 2);
        assert_eq!(stats.recent_jobs[0], JobEntry { name: "gap_job".into(), state: "DONE".into(), took: Some(120), at: t0 + 1920 });
        assert_eq!(stats.recent_jobs[1], JobEntry { name: "old_job".into(), state: "DONE".into(), took: Some(300), at: yesterday + 300 });
    }

    #[test]
    fn context_file_is_parsed() {
        assert_eq!(parse_context("170457 tokens used of 1048576\n"), Some(ContextUse { used: 170_457, total: 1_048_576 }));
        assert_eq!(parse_context("0 tokens used of 0\n"), None);
        assert_eq!(parse_context("garbage"), None);
    }
}
