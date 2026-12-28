//! The watcher: answers the messages that you send from the board. It runs as the systemd user service `bobs-watch`.
//!
//! - To one agent: it answers in its own chat, in its harness, in one ongoing conversation (`/new` starts a fresh one). A job it's running
//!   gets the message itself.
//! - To the group: everyone but the lead answers, then the lead does, having seen their replies, with any work that was asked for.
//!
//! Each conversation has its own lane (a thread), so a long one never holds up the others. An agent does one thing at a time.

use crate::agents::{self, Agent, helpers, lead};
use crate::clock;
use crate::desk::{Card, News, Stream, at_stop};
use crate::harness::{self, Ask, EVERY, Ear, End, GONE, Heard, Permit, Wish};
use crate::jobs;
use crate::notes::Notes;
use crate::paths::{self, desk, places, read, replace};
use crate::settings::Settings;
use crate::text::{first, one_line};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, VecDeque};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

const POLL: Duration = Duration::from_secs(3);
/// A message whose answer is interrupted this often is given up on, with a note in the chat.
const MAX_TRIES: u64 = 2;
/// A group reply of just this isn't posted.
const QUIET: &str = "PASS";
/// New notes are tidied once they've waited this long, or sooner when three are waiting.
const NOTES_WAIT: i64 = 15 * 60;
/// After a tidy that failed, wait this long before trying (and paying for) another.
const NOTES_RETRY: i64 = 60 * 60;
/// And at least once a day, so stale lessons get archived.
const NOTES_DAILY: i64 = 24 * 3600;

/// How a reply starts when you stopped the agent.
const STOPPED: &str = "Stopped.";

const INTERRUPTED: &str = "(The watcher or the desktop restarted while you were working on this, so it was cut off. Check what's already done \
before you do anything, then finish the rest.)\n\n";

/// Messages that an agent owes an answer to. For the group's, with what the others said.
#[derive(Clone, Debug, Default, PartialEq)]
struct Owed {
    messages: Vec<String>,
    replies: BTreeMap<String, String>,
}

impl Owed {
    fn json(&self, tries: u64) -> Value {
        json!({"msgs": self.messages, "replies": self.replies, "tries": tries})
    }

    fn read(value: &Value) -> Self {
        let replies = value["replies"].as_object().into_iter().flatten();
        Owed {
            messages: strings(&value["msgs"]),
            replies: replies.filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string()))).collect(),
        }
    }
}

fn strings(value: &Value) -> Vec<String> {
    value.as_array().into_iter().flatten().filter_map(|v| v.as_str().map(str::to_string)).collect()
}

fn lock<T>(what: &Mutex<T>) -> MutexGuard<'_, T> {
    what.lock().unwrap_or_else(PoisonError::into_inner)
}

type Done = Result<(), String>;

#[derive(Default)]
struct Watcher {
    lanes: Mutex<BTreeMap<String, JoinHandle<()>>>,
    owed: Mutex<VecDeque<Owed>>,
    pending: Mutex<()>,
    /// Held while an agent answers, so its own chat and the group take turns.
    turns: BTreeMap<&'static str, Mutex<()>>,
}

/// `--once` handles what's waiting and ends, for testing.
pub fn run(once: bool) -> Done {
    let program = Program::find();
    let turns = agents::all().iter().map(|a| (a.name.as_str(), Mutex::default())).collect();
    let watcher = Arc::new(Watcher { turns, ..Watcher::default() });
    let alive = desk().alive_file();
    // Two watchers would answer everything twice.
    let _only = paths::try_lock(&places().root, "the watcher").map_err(|e| e.to_string())?.ok_or("the watcher is already running")?;
    touch(&alive);
    if !once {
        thread::spawn(move || {
            loop {
                touch(&alive);
                thread::sleep(Duration::from_secs(5));
            }
        });
        show_everyone();
    }
    watcher.recover();
    loop {
        if !once && !watcher.is_working() && program.has_changed() {
            program.start_again(&[]);
        }
        watcher.look();
        if once && !watcher.is_working() && !has_pending_work() {
            return Ok(());
        }
        thread::sleep(if once { Duration::from_millis(100) } else { POLL });
    }
}

/// On a new desktop nobody has a card yet, and then there's nobody to pick on the board.
fn show_everyone() {
    for agent in agents::all() {
        if desk().card(&agent.name).get("state").is_empty() {
            let _ = desk().report(&agent.name, "IDLE", &News { note: "Nothing yet. Press Enter to write a message.", ..News::default() });
        }
    }
}

fn touch(file: &Path) {
    let _ = replace(file, format!("{}\n", clock::now()));
}

/// This program's own file and its settings. When either changes, the watcher or board starts again.
pub struct Program {
    path: PathBuf,
    was: [State; 2],
}

/// When a file was changed and how long it is, if it's there.
type State = Option<(SystemTime, u64)>;

impl Program {
    pub fn find() -> Self {
        let path = std::env::current_exe().unwrap_or_default();
        Program { was: Self::state(&path), path }
    }

    fn state(path: &Path) -> [State; 2] {
        [path.into(), places().root.join("settings.json")].map(|p: PathBuf| {
            let about = p.metadata().ok()?;
            Some((about.modified().ok()?, about.len()))
        })
    }

    /// Only once the new program is all there and runs, and the settings can be read, so a bad one can't take it down.
    pub fn has_changed(&self) -> bool {
        let now = Self::state(&self.path);
        // A new program can know settings that this one doesn't.
        let unreadable = || now[0] == self.was[0] && Settings::read(&places().root).is_err();
        if now[0].is_none() || now == self.was || unreadable() {
            return false;
        }
        thread::sleep(Duration::from_secs(2));
        let quiet =
            |c: &mut Command| c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success());
        Self::state(&self.path) == now && quiet(Command::new(&self.path).arg("--version"))
    }

    pub fn start_again(&self, envs: &[(&str, &str)]) {
        let mut cmd = Command::new(&self.path);
        cmd.args(std::env::args_os().skip(1));
        for (k, v) in envs {
            cmd.env(k, v);
        }
        let error = cmd.exec();
        eprintln!("the new version didn't start: {error}");
    }
}

impl Watcher {
    fn is_busy(&self, lane: &str) -> bool {
        lock(&self.lanes).get(lane).is_some_and(|l| !l.is_finished())
    }

    fn is_working(&self) -> bool {
        lock(&self.lanes).values().any(|l| !l.is_finished()) || !lock(&self.owed).is_empty()
    }

    /// Start whatever is due.
    fn look(self: &Arc<Self>) {
        let Some(lead) = lead() else {
            return;
        };
        if desk().counts("group").1 > 0 && !self.is_busy("group") {
            self.start("group", |w| w.group());
        }
        if !self.is_busy(&lead.name) && (chat_is_due(lead) || !lock(&self.owed).is_empty()) {
            self.start(&lead.name, |w| w.lead());
        }
        for agent in helpers() {
            if !self.is_busy(&agent.name) && chat_is_due(agent) {
                self.start(&agent.name, move |w| w.own_chat(agent));
            }
        }
        if !self.is_busy("notes") && notes_are_due() {
            self.start("notes", |_| tidy_notes());
        }
    }

    /// One bad message must not stop the watcher.
    fn start(self: &Arc<Self>, lane: &str, work: impl FnOnce(&Watcher) -> Done + Send + 'static) {
        let (watcher, name) = (self.clone(), lane.to_string());
        let handle = thread::spawn(move || {
            let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(&watcher)));
            let Err(error) = done.unwrap_or_else(|_| Err("something went wrong in the watcher".into())) else { return };
            eprintln!("{name}: {error}");
            match agents::named(&name) {
                Some(agent) if agent.is_lead() => {
                    // Only what this lane was doing. The group's can still be working.
                    watcher.set_all_pending(&[(name.as_str(), None), ("group_now", None)]);
                    show(agent, "ERROR", Some(""), &format!("Watcher error: {error}"));
                }
                Some(agent) => {
                    let _ = say(&name, agent, &format!("(couldn't answer: {error})"));
                    watcher.set_pending(&name, None);
                }
                None if name == "notes" => drop(replace(&notes_stamp(), format!("tidy failed: {error}"))),
                None if name == "group" => {
                    let _ = desk().say("group", "Watcher", &format!("(couldn't ask everyone: {error})"));
                    watcher.set_pending("group_asking", None);
                }
                None => {}
            }
        });
        lock(&self.lanes).insert(lane.into(), handle);
    }

    // ---- what's being answered, kept on disk until the answer is posted, so a restart doesn't lose it ----

    fn pending_file() -> PathBuf {
        desk().chat_folder().join(".pending.json")
    }

    fn pending() -> Map<String, Value> {
        serde_json::from_str(&read(&Self::pending_file())).unwrap_or_default()
    }

    fn set_pending(&self, key: &str, value: Option<Value>) {
        self.set_all_pending(&[(key, value)]);
    }

    /// Several in one step, so that a message is never in none of them.
    fn set_all_pending(&self, changes: &[(&str, Option<Value>)]) {
        let _lock = lock(&self.pending);
        let mut all = Self::pending();
        for (key, value) in changes {
            match value {
                Some(value) => drop(all.insert((*key).into(), value.clone())),
                None => drop(all.remove(*key)),
            }
        }
        let _ = replace(&Self::pending_file(), Value::Object(all).to_string());
    }

    /// Pick up whatever the last run was in the middle of.
    fn recover(self: &Arc<Self>) {
        for agent in agents::all() {
            let card = desk().card(&agent.name);
            if card.get("state") == "RUNNING" && card.get("job") == CHAT {
                show(agent, "IDLE", Some(""), "Waiting for you");
            }
        }
        let left = Self::pending();
        let mut owed = Owed::read(left.get("group").unwrap_or(&Value::Null));
        owed.messages.extend(strings(left.get("group_asking").unwrap_or(&Value::Null)));
        if !owed.messages.is_empty() {
            // The others' answers may be missing. The lead still answers.
            self.set_all_pending(&[("group", Some(owed.json(0))), ("group_asking", None)]);
            lock(&self.owed).push_back(owed);
        }
        for agent in agents::all() {
            let keys = if agent.is_lead() { vec![agent.name.as_str(), "group_now"] } else { vec![agent.name.as_str()] };
            if keys.iter().any(|k| left.contains_key(*k)) {
                let left = left.clone();
                self.start(&agent.name, move |w| {
                    for key in keys {
                        w.finish_interrupted(agent, key, left.get(key))?;
                    }
                    if agent.is_lead() { w.lead() } else { w.own_chat(agent) }
                });
            }
        }
    }

    fn finish_interrupted(&self, agent: &'static Agent, key: &str, was: Option<&Value>) -> Done {
        let Some(was) = was else { return Ok(()) };
        let _turn = lock(&self.turns[agent.name.as_str()]);
        let chat = if key == "group_now" { "group" } else { &agent.name };
        let (owed, tries) = (Owed::read(was), was["tries"].as_u64().unwrap_or(1));
        if owed.messages.is_empty() {
            // Nothing to go by.
        } else if tries >= MAX_TRIES {
            let about = shorten(owed.messages.last().map_or("", String::as_str), 120);
            let said = "I was interrupted twice while working on this, so I stopped trying";
            say(chat, agent, &format!("{said}: \"{about}\". Send it again if you still need it."))?;
        } else {
            // The card as it was before it started on this. What's on it now is what that run wrote.
            match Card::from_json(&was["card"]) {
                Some(before) => desk().restore(&agent.name, &before).map_err(|e| e.to_string())?,
                None => show(agent, "IDLE", Some(""), "Waiting for you"),
            }
            self.set_pending(key, Some(with_card(agent, owed.json(tries + 1))));
            if chat == "group" { self.answer_group(&owed, true)? } else { self.answer(agent, owed.messages, true)? }
        }
        self.set_pending(key, None);
        Ok(())
    }

    // ---- an agent's own chat ----

    /// The lead's own chat first, then the group answers it owes.
    fn lead(&self) -> Done {
        let Some(agent) = lead() else { return Ok(()) };
        loop {
            if chat_is_due(agent) {
                self.take_and_answer(agent)?;
                continue;
            }
            let owed = {
                let mut all = lock(&self.owed);
                let Some(owed) = all.pop_front() else { return Ok(()) };
                self.set_all_pending(&[("group", None), ("group_now", Some(with_card(agent, owed.json(1))))]);
                owed
            };
            self.answer_group(&owed, false)?;
            self.set_pending("group_now", None);
        }
    }

    fn own_chat(&self, agent: &'static Agent) -> Done {
        loop {
            // First, so that a `/stop` for its answer to the group isn't taken here.
            let _turn = lock(&self.turns[agent.name.as_str()]);
            if !chat_is_due(agent) {
                return Ok(());
            }
            self.take_and_answer(agent)?;
        }
    }

    fn take_and_answer(&self, agent: &'static Agent) -> Done {
        let keep = |new: &[String]| {
            let owed = Owed { messages: new.to_vec(), ..Owed::default() };
            self.set_pending(&agent.name, Some(with_card(agent, owed.json(1))));
        };
        let messages = desk().take_after(&agent.name, keep).map_err(|e| e.to_string())?;
        if !messages.is_empty() {
            self.answer(agent, messages, false)?;
            self.set_pending(&agent.name, None);
        }
        Ok(())
    }

    fn answer(&self, agent: &'static Agent, mut messages: Vec<String>, interrupted: bool) -> Done {
        let chat = &agent.name;
        if let Some((off, after)) = at_stop(&messages) {
            say(chat, agent, &if off.is_empty() { "Nothing of mine is running now.".into() } else { called_off(&off) })?;
            messages = after;
        }
        let is_new = |m: &String| m.trim().eq_ignore_ascii_case("/new");
        if messages.iter().any(is_new) {
            replace(&desk().session_file(chat), "").map_err(|e| e.to_string())?;
            messages.retain(|m| !is_new(m));
            if messages.is_empty() {
                return say(chat, agent, "OK, your next message starts a fresh conversation.");
            }
        }
        if messages.is_empty() {
            return Ok(());
        }
        let mut about = String::new();
        if let Some(job) = jobs::paused(agent) {
            desk().keep_for_job(&agent.name, &messages).map_err(|e| e.to_string())?;
            let log = desk().log_file(&agent.name, &desk().card(&agent.name));
            about = format!(
                "\n\n(Your job {job} is paused, and gets this message too when it goes on. This conversation is another one. The job's \
                 log: {})",
                log.display()
            );
        }
        let start = if interrupted { INTERRUPTED } else { "" };
        let owner = &places().settings.owner;
        let prompt = format!("{start}Message from {owner}, sent to you from the bobs board:\n\n{}{about}", messages.join("\n\n"));
        let note = format!("Working on your message: {}", messages.last().map_or("", String::as_str));
        self.talk(agent, &prompt, &note, chat)
    }

    // ---- the group ----

    /// Everyone but the lead answers right away. The lead's answer waits for its own lane.
    fn group(&self) -> Done {
        let keep = |new: &[String]| self.set_pending("group_asking", Some(json!(new)));
        let mut messages = desk().take_after("group", keep).map_err(|e| e.to_string())?;
        if let Some((_, after)) = at_stop(&messages) {
            // To everyone: whoever is working on something stops, and what was asked before doesn't need an answer any more.
            for agent in agents::all().iter().filter(|a| jobs::is_working(a) || desk().card(&a.name).get("state") == "RUNNING") {
                desk().send(&agent.name, "/stop").map_err(|e| e.to_string())?;
            }
            lock(&self.owed).clear();
            self.set_all_pending(&[("group", None), ("group_asking", Some(json!(after)))]);
            desk().say("group", "Watcher", "Told everyone who's working to stop.").map_err(|e| e.to_string())?;
            messages = after;
            // What you wrote after that shouldn't be stopped as well.
            let start = Instant::now();
            let still = || agents::all().iter().any(|a| desk().stop_asked(&a.name));
            while !messages.is_empty() && still() && start.elapsed() < Duration::from_secs(60) {
                thread::sleep(Duration::from_millis(200));
            }
        }
        if messages.is_empty() {
            self.set_pending("group_asking", None);
            return Ok(());
        }
        let one = |agent: &'static Agent| {
            let reply = self.group_reply(agent).unwrap_or_else(|e| format!("({} didn't answer: {})", agent.title(), shorten(&e, 200)));
            if desk().stop_asked("group") || is_pass(&reply) {
                return (agent.title(), "(nothing to report, stayed quiet)".to_string());
            }
            let _ = say("group", agent, &reply);
            (agent.title(), reply)
        };
        let replies: BTreeMap<String, String> = thread::scope(|s| {
            let asked: Vec<_> = helpers().map(|a| s.spawn(move || one(a))).collect();
            asked.into_iter().filter_map(|a| a.join().ok()).collect()
        });
        if desk().stop_asked("group") {
            self.set_pending("group_asking", None);
            return Ok(()); // the next round tells everyone
        }
        let mut all = lock(&self.owed);
        let mut owed = Owed { messages, replies };
        // Several group messages while the lead is busy get one answer.
        if let Some(before) = all.pop_back() {
            owed = join(before, owed);
        }
        self.set_all_pending(&[("group", Some(owed.json(0))), ("group_asking", None)]);
        all.push_back(owed);
        Ok(())
    }

    /// What an agent has to say to the group. It has a conversation of its own for that, and only gets what's new in the chat.
    fn group_reply(&self, agent: &'static Agent) -> Result<String, String> {
        let _turn = lock(&self.turns[agent.name.as_str()]);
        let (session, seen) = (desk().session_file(&format!("{}_group", agent.name)), desk().seen_file(&agent.name));
        let chat = read(&desk().chat_file("group"));
        let from = read(&seen).trim().parse().ok().filter(|n| *n <= chat.len()).unwrap_or(0);
        let new = chat.get(from..).unwrap_or(&chat).trim();
        let owner = &places().settings.owner;
        let lead_title = lead().map_or_else(|| "the lead".into(), Agent::title);
        let prompt = format!(
            "New in the group chat of the board:\n\n{new}\n\nYour card right now: {}\n\n\
             Team rule: speak only when you have something to report (a result, a blocker, or something new worth knowing) or when {owner} \
             asks you a question directly, either by name or by addressing everyone ('everyone', 'all', 'sound off', 'team'). Otherwise reply \
             with exactly PASS and nothing else. No greetings, no 'all good, idle', no repeating others.\n\n\
             If you do speak, answer {owner}'s latest message as {}, in plain text and as short as it allows. Don't start any work: for real \
             work say what you'd do, and {} sets it up.",
            status_line(&agent.name),
            agent.title(),
            lead_title
        );
        let said = converse(agent, &session, &prompt, "group", &mut Chat { agent, note: None, shown: Instant::now(), held: Vec::new() })?;
        replace(&seen, chat.len().to_string()).map_err(|e| e.to_string())?;
        Ok(said)
    }

    fn answer_group(&self, owed: &Owed, interrupted: bool) -> Done {
        let Some(lead) = lead() else { return Ok(()) };
        let (start, owner) = (if interrupted { INTERRUPTED } else { "" }, &places().settings.owner);
        let said = |who: &str| owed.replies.get(who).map_or("(no answer: the watcher restarted)", String::as_str);
        let replies: Vec<String> = helpers().map(|a| format!("{} replied: {}", a.title(), said(&a.title()))).collect();
        let others = if replies.is_empty() { String::new() } else { format!("{}\n\n", replies.join("\n")) };
        let prompt = format!(
            "{start}Message from {owner} in the bobs board's group chat:\n\n{}\n\n{others}\
             Reply to the group in a few sentences without repeating what they said. If {owner} asked for work, do it (hand parts to the \
             others the way the notes say) and say what you did. Team rule: if {owner} asked a question or for work, answer it. If not, and \
             you have nothing to report, reply with exactly PASS and it won't be posted.",
            owed.messages.join("\n\n"),
        );
        self.talk(lead, &prompt, &format!("Answering the group chat: {}", owed.messages.last().map_or("", String::as_str)), "group")
    }

    /// Give an agent a prompt in its ongoing conversation, and post its reply in that chat and nowhere else.
    /// The card says what it's doing, never what it said.
    fn talk(&self, agent: &'static Agent, prompt: &str, note: &str, chat: &str) -> Done {
        let before = other_job(agent);
        show(agent, "RUNNING", if before.is_some() { None } else { Some(CHAT) }, note);
        let mine = desk().card(&agent.name);
        let mut ear = Chat { agent, note: Some(note), shown: Instant::now(), held: Vec::new() };
        let reply = converse(agent, &desk().session_file(&agent.name), prompt, chat, &mut ear);
        let (ok, mut text) = match reply {
            Ok(text) if text.is_empty() => (true, "(no reply)".into()),
            Ok(text) => (true, text),
            Err(text) => (text.starts_with(STOPPED), text), // that's what you wanted, so it isn't an error
        };
        // What you wrote while it waited for a yes or no is a message like any other.
        let mut waiting = std::mem::take(&mut ear.held);
        if ok && text.starts_with(STOPPED) {
            // Everything that came before that is called off too.
            let held = waiting.len();
            waiting.extend(desk().take(&agent.name).map_err(|e| e.to_string())?);
            let (off, after) = at_stop(&waiting).unwrap_or_else(|| (waiting[..held].to_vec(), waiting[held..].to_vec()));
            if !off.is_empty() {
                text += &format!(" {}", called_off(&off));
            }
            waiting = after;
        }
        for text in waiting {
            desk().put_back(&agent.name, &text).map_err(|e| e.to_string())?;
        }
        if !ok || chat != "group" || !is_pass(&text) {
            say(chat, agent, &text)?;
        }
        match before {
            // It got a job meanwhile, and that has the card now.
            ref before if jobs::on_card(agent).is_some_and(|job| before.as_ref().is_none_or(|b| b.get("job") != job)) => {}
            // The other job goes back on the card as it was, or as it was updated since.
            Some(before) => {
                let now = desk().card(&agent.name);
                let updated = now.get("job") == before.get("job") && now.get("note") != mine.get("note");
                if !updated {
                    desk().restore(&agent.name, &before).map_err(|e| e.to_string())?;
                }
            }
            None if ok => show(agent, "IDLE", Some(""), "Waiting for you"),
            None => show(agent, "ERROR", Some(""), &format!("Couldn't answer: {}", first(&one_line(&text), 120))),
        }
        Ok(())
    }
}

/// One prompt in an ongoing conversation. What it says at the end is the answer.
fn converse(agent: &'static Agent, file: &Path, prompt: &str, label: &str, ear: &mut Chat) -> Result<String, String> {
    let (standing, folder) = (standing(agent), chat_folder(agent));
    std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
    let cleared = read(&desk().cleared_file());
    let mut session = read(file).trim().to_string();
    let (turn, session) = loop {
        let stream = Stream::start(desk(), &agent.name, label);
        let mut hears = Remembers { ear: &mut *ear, session: String::new(), stream };
        let around = if places().workspace == places().root { Vec::new() } else { vec![places().workspace.clone()] };
        let ask = Ask { agent, folder: &folder, around: &around, session: &session, standing: &standing, prompt };
        match harness::turn(&ask, &mut hears) {
            Ok(turn) => break (turn, hears.session),
            // Nothing was done yet: start a new one. Any other failure may have come after some of the work, so it's never run again.
            Err(e) if e.starts_with(GONE) && !session.is_empty() => session.clear(),
            Err(e) => {
                let more = "Some of the work may already be done, so I didn't run it again. Ask me to check and carry on (or send /new \
                            first if this keeps happening).";
                return Err(format!("I couldn't finish: {}. {more}", shorten(&e, 300)));
            }
        }
    };
    // Cleared meanwhile: stay on a fresh conversation.
    if read(&desk().cleared_file()) == cleared {
        replace(file, &session).map_err(|e| e.to_string())?;
    }
    match turn.end {
        End::Done | End::Told(_) => Ok(turn.said),
        End::Stopped => Err(format!("{STOPPED} Some of the work may be done. Ask me to check and carry on if you want it finished.")),
        End::Stuck(why) => Err(format!("I was stopped: {why}. Ask me to check what's done and carry on.")),
    }
}

/// Where an agent works when it answers a message. The lead looks after all of bobs' folder.
fn chat_folder(agent: &Agent) -> PathBuf {
    if agent.is_lead() { places().root.clone() } else { places().root.join(&agent.name).join("chat") }
}

/// Keeps which conversation it is.
struct Remembers<'a, 'b> {
    ear: &'a mut Chat<'b>,
    session: String,
    stream: Stream,
}

impl Ear for Remembers<'_, '_> {
    fn hear(&mut self, what: Heard) {
        match what {
            Heard::Session(id) => self.session = id.into(),
            Heard::Model(model) => drop(desk().set_model(&self.ear.agent.name, &self.ear.agent.runs_on(model))),
            _ => {}
        }
        self.stream.hear(&what);
    }

    fn wish(&mut self) -> Option<Wish> {
        self.ear.wish()
    }

    fn may(&mut self, what: &str) -> Permit {
        self.ear.may(what)
    }
}

/// An agent that answers a message.
struct Chat<'a> {
    agent: &'static Agent,
    /// What's on its card meanwhile. Without one the card isn't touched, and nothing is asked.
    note: Option<&'a str>,
    shown: Instant,
    held: Vec<String>,
}

impl Chat<'_> {
    fn wish(&mut self) -> Option<Wish> {
        if self.note.is_some() && self.shown.elapsed() >= EVERY {
            self.shown = Instant::now();
            // Whatever is on it by now, so the board sees that it's alive.
            let now = desk().card(&self.agent.name);
            if now.get("state") == "RUNNING" {
                let _ = desk().report(&self.agent.name, "RUNNING", &News { note: now.get("note"), ..News::default() });
            }
        }
        (desk().stop_asked(&self.agent.name) || desk().stop_asked("group")).then_some(Wish::Stop)
    }

    fn may(&mut self, what: &str) -> Permit {
        let Some(note) = self.note else { return Permit::No };
        let show = |text: &str| show(self.agent, "RUNNING", None, text);
        let permit = jobs::ask_you(self.agent, what, &mut self.held, &show);
        show(note);
        permit
    }
}

fn join(mut before: Owed, after: Owed) -> Owed {
    before.messages.extend(after.messages);
    for (who, reply) in after.replies {
        before.replies.entry(who).and_modify(|r| *r = format!("{r} / {reply}")).or_insert(reply);
    }
    before
}

fn say(chat: &str, agent: &Agent, text: &str) -> Done {
    desk().say(chat, &agent.title(), text).map_err(|e| e.to_string())
}

fn is_pass(text: &str) -> bool {
    text.trim().trim_matches(|c| ".*`\"'".contains(c)).eq_ignore_ascii_case(QUIET)
}

fn shorten(text: &str, most: usize) -> String {
    let text = one_line(text);
    if text.chars().count() <= most { text } else { format!("{}…", first(&text, most - 1)) }
}

fn status_line(agent: &str) -> String {
    let card = desk().card(agent);
    let with = |before: &str, key: &str| if card.get(key).is_empty() { String::new() } else { format!("{before}{}", card.get(key)) };
    let state = if card.get("state").is_empty() { "IDLE" } else { card.get("state") };
    format!("{state}{}{}", with(", job ", "job"), with(": ", "note"))
}

fn has_pending_work() -> bool {
    let Some(lead) = lead() else { return false };
    desk().counts("group").1 > 0 || chat_is_due(lead) || helpers().any(chat_is_due)
}

/// While it's in the middle of a job, the job gets the message.
fn chat_is_due(agent: &Agent) -> bool {
    desk().counts(&agent.name).1 > 0 && !jobs::is_working(agent)
}

fn called_off(messages: &[String]) -> String {
    format!("I didn't start on this: {}", messages.join(" / "))
}

// ---- cards ----

/// What a card has as its job while the agent answers a message.
const CHAT: &str = "chat";

fn show(agent: &Agent, state: &str, job: Option<&str>, note: &str) {
    let log = desk().chat_file(&agent.name);
    let news = News { job, note, log: job.map(|_| log.as_path()), ..News::default() };
    let _ = desk().report(&agent.name, state, &news);
}

/// An agent's card, if there's a job on it. A message must not wipe that.
fn other_job(agent: &Agent) -> Option<Card> {
    let card = desk().card(&agent.name);
    let has_job = !matches!(card.get("job"), "" | CHAT);
    (has_job && matches!(card.get("state"), "RUNNING" | "WAITING" | "BLOCKED")).then_some(card)
}

/// What an agent is answering, with the job that was on its card.
fn with_card(agent: &Agent, mut pending: Value) -> Value {
    pending["card"] = other_job(agent).map_or(Value::Null, |c| c.json());
    pending
}

// ---- what an agent always knows here ----

fn standing(agent: &Agent) -> String {
    let (here, settings) = (places(), &places().settings);
    let owner = &settings.owner;
    let mut all = if agent.is_lead() {
        read(&here.root.join("watcher_prompt.md")).trim_end().to_string()
    } else {
        let lead_name = lead().map_or("the lead".into(), Agent::title);
        format!(
            "{owner} is talking to you from the bobs board, in their terminal.\n\n\
             - Your final message is shown there. Keep it short and plain: a few sentences, no tables or headings.\n\
             - They can't answer you while you work. If you need a decision, ask in your reply and stop; the answer is your next message here.\n\
             - Small things you can do right away. For something bigger, say what you'd do: {lead_name} sets it up as a job.\n\
             - Your working folder is {}. Outside of it, only change what you're asked to. Don't delete files, send anything to other people \
             or spend money without being asked to.\n\
             - Earlier messages are in {} and in the archive folder next to it.",
            chat_folder(agent).display(),
            desk().chat_file(&agent.name).display()
        )
    };
    let about = if agent.about.is_empty() { String::new() } else { format!(" {}", agent.about.trim()) };
    all += &format!("\n\nHere:\n- You are {}, {}.{about}\n", agent.title(), settings.whose_helper());
    if !settings.work.trim().is_empty() {
        all += &format!("- The team mostly works on {}.\n", settings.work.trim());
    }
    all += &format!("- bobs' folder is {}.\n", here.root.display());
    if here.workspace != here.root {
        all += &format!("- The work folder of the team is {}.\n", here.workspace.display());
    }
    let rules: Vec<String> = settings.rules.iter().map(|r| here.named(r).display().to_string()).collect();
    all += &format!("- The standing rules are in {}.\n", rules.join(", "));
    all += &format!("\nThe team:\n{}\n", agents::team());
    let private = here.private(&agent.name);
    if private.is_empty() { all } else { format!("{all}\nWhat {owner} wrote for you:\n\n{private}\n") }
}

// ---- team lessons ----

/// When the notes were last tidied, and the result.
fn notes_stamp() -> PathBuf {
    desk().chat_folder().join(".notes_tidied")
}

fn notes_are_due() -> bool {
    let changed = notes_stamp().metadata().and_then(|m| m.modified()).ok();
    let since = changed.and_then(|t| t.elapsed().ok()).map_or(i64::MAX, |d| d.as_secs() as i64);
    if since < NOTES_RETRY && read(&notes_stamp()).starts_with("tidy failed") {
        return false;
    }
    match Notes::at(&places().root).waiting() {
        (0, _) => since > NOTES_DAILY,
        (3.., _) => true,
        (_, first) => first.is_none_or(|t| clock::seconds() - t >= NOTES_WAIT),
    }
}

fn tidy_notes() -> Done {
    let done = Notes::at(&places().root).tidy(&ask_reviewer).map_err(|e| e.to_string())?;
    replace(&notes_stamp(), format!("{} {done}", clock::iso_now())).map_err(|e| e.to_string())
}

/// One question for the reviewer, in a conversation of its own.
pub fn ask_reviewer(standing: &str, question: &str) -> Result<String, String> {
    let agent = agents::reviewer().ok_or("there's no reviewer in the settings")?;
    let folder = chat_folder(agent);
    std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
    let mut ear = Chat { agent, note: None, shown: Instant::now(), held: Vec::new() };
    let stream = Stream::start(desk(), &agent.name, "notes");
    let mut hears = Remembers { ear: &mut ear, session: String::new(), stream };
    let ask = Ask { agent, folder: &folder, around: &[], session: "", standing, prompt: question };
    harness::turn(&ask, &mut hears).map(|turn| turn.said)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_bare_pass_is_quiet() {
        assert!(is_pass(" **PASS**. ") && is_pass("pass"));
        assert!(!is_pass("PASS, but the map is done") && !is_pass(""));
    }

    #[test]
    fn group_messages_that_wait_become_one() {
        let owed = |m: &str, reply: &str| Owed { messages: vec![m.into()], replies: BTreeMap::from([("Qwen".into(), reply.into())]) };
        let both = join(owed("a", "1"), owed("b", "2"));
        assert_eq!((both.messages.join("+"), both.replies["Qwen"].as_str()), ("a+b".into(), "1 / 2"));
        assert_eq!(Owed::read(&both.json(1)), both);
        assert_eq!(Owed::read(&Value::Null), Owed::default());
    }

    #[test]
    fn long_text_is_shortened() {
        assert_eq!((shorten("a  b", 5).as_str(), shorten("abcdef", 4).as_str()), ("a b", "abc…"));
    }
}
