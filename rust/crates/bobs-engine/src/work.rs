use crate::board::{Home, Member};
use crate::guide::Guide;
use crate::hand;
use crate::jobs::Part;
use crate::place::Place;
use bobs_agents::{Acp, Antigravity, Claude, Codex, End, Host, NativeLoop, OpenRouter, Settings, Turn};
use bobs_models::{Message, Model, OpenAiServer};
use bobs_proto::{Card, CardKind, EndState, Project, RunId, Stop, What, printable};
use bobs_sandbox::{Rules, Sandbox};
use bobs_store::{make_dir, read_json, write_json};
use std::collections::BTreeSet;
use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const TIME: Duration = Duration::from_secs(120 * 60);
/// How often the lead can hand out work before it has to finish.
const ROUNDS: u32 = 10;
/// How often the guide can correct what it wants to set up.
const CORRECTIONS: u32 = 2;
const MISTAKE: &str = "a mistake in bobs itself; the details are in daemon.log";

/// One run, from the first message to its end.
pub struct Job {
    pub place: Arc<Place>,
    pub project: Project,
    pub card: Card,
    pub run: RunId,
    pub everyone: bool,
    pub turn: Turn,
    pub fresh: bool,
    /// Set if it's a step of a job.
    pub part: Option<Part>,
    /// Set if it's the guide's.
    pub guide: Option<Guide>,
    pub stop: Stop,
    pub home: Arc<Home>,
    /// Skills it can use that only this project has.
    pub skills: Vec<PathBuf>,
    /// Who it can hand work to. Only the lead has any.
    pub helpers: Vec<Member>,
    /// Who has changed things for the lead in this run, so someone else reviews it if possible.
    pub worked: Mutex<BTreeSet<String>>,
}

impl Job {
    pub fn run(mut self) {
        let (mut rounds, mut kept) = (0, None);
        self.prepare_skills();
        loop {
            // Whatever goes wrong, the run must end, or the project would stay busy for ever.
            let mut end = catch_unwind(AssertUnwindSafe(|| self.once()))
                .unwrap_or_else(|_| Err(MISTAKE.into()))
                .unwrap_or_else(|why| End { state: EndState::Error, text: why });
            // The report is what it said before it had to correct a skill.
            let again = kept.is_some();
            if let Some(text) = kept.take().filter(|_| end.state == EndState::Done) {
                end.text = text;
            }
            let bad = catch_unwind(AssertUnwindSafe(|| self.take_skills(again))).unwrap_or_default();
            if !bad.is_empty() && !again && end.state == EndState::Done && !self.stop.is_stopped() {
                self.turn.ask = format!("{bad}Correct that in the same place, and then just say what you corrected.");
                self.fresh = false;
                kept = Some(end.text);
                continue;
            }
            let answered = matches!(end.state, EndState::Done | EndState::Blocked);
            if let Some(guide) = self.guide.as_ref().filter(|_| answered && !self.stop.is_stopped()) {
                if let Err(why) = guide.follow(&self, &mut end.text) {
                    rounds += 1;
                    if rounds <= CORRECTIONS {
                        self.event(What::Note { text: format!("That can't be set up: {why}. It tries again.") });
                        self.turn.ask = format!(
                            "(This is from bobs, not your owner.) That couldn't be set up: {why}. Correct it, and write all the setup lines again."
                        );
                        self.fresh = false;
                        continue;
                    }
                    end = End { state: EndState::Error, text: format!("this couldn't be set up: {why}") };
                }
            } else if answered && self.guide.is_none() {
                self.take_notes(&mut end.text);
            }
            let hands = if self.helpers.is_empty() || end.state != EndState::Done { Vec::new() } else { hand::read(&end.text) };
            if !hands.is_empty() && !self.stop.is_stopped() {
                rounds += 1;
                if rounds > ROUNDS {
                    end = End { state: EndState::Error, text: format!("it handed out work {ROUNDS} times without finishing") };
                } else if let Ok(reports) = catch_unwind(AssertUnwindSafe(|| self.hand_out(hands))) {
                    if self.stop.is_stopped() {
                        end = End { state: EndState::Stopped, text: "stopped".into() };
                    } else {
                        self.turn.ask = reports;
                        for text in self.messages() {
                            self.turn.ask += &format!("\n\nMeanwhile, your owner wrote:\n\n{text}");
                        }
                        self.fresh = false;
                        continue;
                    }
                } else {
                    end = End { state: EndState::Error, text: MISTAKE.into() };
                }
            }
            let mut open = self.place.lock();
            // Looking and ending happen under one lock, so a message that just came in is either seen here or refused.
            let waiting = open.active(self.run).map(|a| std::mem::take(&mut a.inbox)).unwrap_or_default();
            if waiting.is_empty() {
                return open.end(self.run, end.state, &end.text);
            }
            if self.stop.is_stopped() || end.state == EndState::Error {
                let note = What::Note { text: "It ended before it read your last message.".into() };
                let _ = open.add(self.run, &self.card.name, self.everyone, note);
                return open.end(self.run, end.state, &end.text);
            }
            drop(open);
            self.turn.ask = waiting.join("\n\n");
            if let Some(guide) = &self.guide {
                self.turn.ask += &guide.unanswered();
            }
            self.fresh = false;
        }
    }

    fn once(&self) -> Result<End, String> {
        let (paths, project, card) = (&self.home.paths, &self.project.name, &self.card.name);
        let file = match &self.part {
            Some(part) => paths.step(project, part.job, &part.step, card),
            None => paths.conversation(project, card, self.everyone),
        };
        let host = Recorder { job: self, file };
        let folder = Path::new(&self.project.folder);
        if !folder.is_dir() {
            return Err(format!("the project's folder {} isn't there", folder.display()));
        }
        let key = paths.openrouter_key();
        let session = || if self.fresh { None } else { read_json::<String>(&host.file).ok().flatten() };
        // The owner may have given it another model since this run began.
        let now = self.home.cards().iter().find(|c| c.name == self.card.name).map(|c| c.kind.clone());
        Ok(match now.as_ref().unwrap_or(&self.card.kind) {
            CardKind::ModelServer(s) => {
                let settings = Settings { context: s.context, max_tokens: s.max_tokens, vision: s.vision, ..Settings::default() };
                return self.native(&OpenAiServer::new(s).map_err(|e| e.to_string())?, settings, &host, folder);
            }
            CardKind::OpenRouter(s) => {
                let settings = Settings { context: s.context, max_tokens: s.max_tokens, vision: s.vision, ..Settings::default() };
                return self.native(&OpenRouter::new(s, &key)?, settings, &host, folder);
            }
            CardKind::ClaudeCode(settings) => {
                Claude { settings, project: folder, time: TIME }.run(&self.turn, session().as_deref(), &host, &self.stop)
            }
            CardKind::Codex(settings) => {
                Codex { settings, project: folder, time: TIME }.run(&self.turn, session().as_deref(), &host, &self.stop)
            }
            CardKind::Antigravity(settings) => {
                Antigravity { settings, project: folder, key: &key, time: TIME }.run(&self.turn, session().as_deref(), &host, &self.stop)
            }
            CardKind::Acp(settings) => {
                Acp { settings, project: folder, time: TIME }.run(&self.turn, session().as_deref(), &host, &self.stop)
            }
        })
    }

    /// Our own loop, for a model that only answers.
    fn native(&self, model: &dyn Model, settings: Settings, host: &Recorder, folder: &Path) -> Result<End, String> {
        let conversation: Vec<Message> =
            if self.fresh { Vec::new() } else { read_json(&host.file).map_err(|e| e.to_string())?.unwrap_or_default() };
        let (paths, project, card) = (&self.home.paths, &self.project.name, &self.card.name);
        let private = if self.part.is_some() { paths.job_home(project, card) } else { paths.sandbox_home(project, card, self.everyone) };
        let rules = Rules { frozen: !self.turn.changes, ..Rules::default() };
        let sandbox = Sandbox::new(folder, &private, rules).map_err(|e| format!("the sandbox can't start: {e}"))?;
        let settings = Settings { run_time: TIME, ..settings };
        let mut sandbox = sandbox.with(&self.home.skills.approved(), false);
        for path in &self.skills {
            sandbox = sandbox.with(path, false);
        }
        if let Some(new) = &self.turn.new_skills {
            sandbox = sandbox.with(new, true);
        }
        let end = NativeLoop { model, sandbox: &sandbox, settings }.run(&self.turn, conversation, host, &self.stop);
        if self.turn.changes {
            match sandbox.new_git_folders() {
                Ok(new) => new.iter().for_each(|p| {
                    let text = format!("It made a new git repo, {}. Look at its hooks and config before you use git there.", p.display());
                    host.event(What::Note { text });
                }),
                Err(e) => host.event(What::Note { text: format!("Couldn't check for new git repos: {e}") }),
            }
        }
        Ok(end)
    }
}

impl Job {
    fn prepare_skills(&self) {
        match self.home.skills.mend() {
            Ok(bad) if bad.is_empty() => {}
            Ok(bad) => self.note(format!("Something had changed the shared skill {}. The approved version is back.", bad.join(", "))),
            Err(e) => self.note(format!("Couldn't check the shared skills: {e}")),
        }
        if let Some(new) = &self.turn.new_skills {
            // What a crash left behind isn't this agent's.
            let _ = bobs_skills::remove(new);
            if let Err(e) = make_dir(new) {
                self.note(format!("It can't make skills now: {e}"));
            }
        }
    }

    /// Have the skills it made wait for the owner. Returns what's wrong with the others, which stay where they are
    /// so it can correct them, unless this is the `last` chance.
    fn take_skills(&self, last: bool) -> String {
        let Some(new) = &self.turn.new_skills else { return String::new() };
        let mut bad = String::new();
        for entry in fs::read_dir(new).into_iter().flatten().flatten().take(20) {
            let (folder, name) = (entry.path(), printable(&entry.file_name().to_string_lossy()));
            // Codex's sandbox makes hidden folders of its own there.
            if name.starts_with('.') || !entry.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            match self.home.skills.propose(&folder, &self.card.name, Some(&self.project.name)) {
                Ok(id) => {
                    if id.is_some() {
                        self.note(format!(
                            "{} made the skill {name}. It works in this project now. Press s to read and share it.",
                            self.card.name
                        ));
                    }
                }
                Err(why) if last => self.note(format!("The skill {name} wasn't kept: {why}.")),
                Err(why) => {
                    bad += &format!("Your new skill in {} can't be used: {why}.\n", folder.display());
                    continue;
                }
            }
            let _ = bobs_skills::remove(&folder);
        }
        bad
    }

    /// An agent whose work can't be recorded shouldn't be working.
    fn give_up(&self, what: &str, why: &std::io::Error) {
        eprintln!("run {} of {} stopped: couldn't store {what}: {why}", self.run, self.project.name);
        self.stop.stop();
    }

    pub fn event(&self, what: What) {
        let added = self.place.lock().add(self.run, &self.card.name, self.everyone, what);
        if let Err(e) = added {
            self.give_up("an event", &e);
        }
    }

    fn messages(&self) -> Vec<String> {
        self.place.lock().active(self.run).map(|a| std::mem::take(&mut a.inbox)).unwrap_or_default()
    }
}

struct Recorder<'a> {
    job: &'a Job,
    /// Where the agent's memory of this chat is kept.
    file: PathBuf,
}

impl Host for Recorder<'_> {
    fn event(&self, what: What) {
        self.job.event(what);
    }

    fn messages(&self) -> Vec<String> {
        self.job.messages()
    }

    fn save(&self, conversation: &[Message]) {
        if let Err(e) = write_json(&self.file, &conversation) {
            self.job.give_up("the conversation", &e);
        }
    }

    fn session(&self, id: &str) {
        if let Err(e) = write_json(&self.file, &id) {
            self.job.give_up("the session", &e);
        }
    }
}
