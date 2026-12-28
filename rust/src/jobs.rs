//! Jobs: a task that an agent works on in its harness until it's done.
//!
//! A job is a folder, `<agent>/jobs/<job>/`. `work/` has the agent's files. Next to it are the task, and what bobs keeps: which
//! conversation it is (`<agent>_session.txt`), what happened (`_log.md`), how it's going (`_status.txt`) and the report (`_report.md`).
//! The conversation itself is the harness's, so a job that was stopped goes on where it was.
//!
//! Nothing limits how long it takes. An agent that goes in circles is told so, and after three times the job stops as BLOCKED.

use crate::agents::{self, Agent};
use crate::clock::{Local, minutes, seconds};
use crate::desk::{News, Stream, is_stop};
use crate::harness::{self, Ask, EVERY, Ear, End, GONE, Heard, Permit, Wish};
use crate::notes::Notes;
use crate::paths::{append, desk, overwrite, places, read, replace};
use crate::text::{first, one_line, starts_with};
use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

pub const DONE: u8 = 0;
pub const PAUSED: u8 = 2;
pub const BLOCKED: u8 = 3;

/// Stopped this often for going in circles: the job stops as BLOCKED.
const STUCK: u32 = 3;
/// How long an agent waits for your yes or no. Hermes gives up by itself after five minutes.
const PATIENCE: Duration = Duration::from_secs(4 * 60);

const UNCLEAR: &str = "You stopped without DONE or BLOCKED on the last line. If the job isn't finished, go on with it now. If it is, send the \
final report again, with DONE alone on its last line.";

/// `jobs/<name>` and `<name>` are in the agent's folder. Anything else is where it says.
pub fn folder(agent: &str, named: &str) -> PathBuf {
    let path = Path::new(named);
    let own = places().root.join(agent);
    if path.is_absolute() {
        path.into()
    } else if path.components().count() == 1 {
        own.join("jobs").join(path)
    } else {
        own.join(path)
    }
}

struct Job {
    agent: &'static Agent,
    folder: PathBuf,
    name: String,
    chunk: u64,
}

impl Job {
    fn file(&self, name: &str) -> PathBuf {
        self.folder.join(format!("{}_{name}", self.agent.name))
    }

    fn log(&self, text: &str) {
        let _ = append(&self.file("log.md"), &format!("{text}\n"));
    }

    /// Say how it's going, in the job's folder and on the card.
    fn status(&self, text: &str) {
        let _ = overwrite(&self.file("status.txt"), &format!("{} {text}\n", Local::at(seconds()).stamp()));
        let state = [("DONE", "DONE"), ("BLOCKED", "BLOCKED"), ("PAUSED", "WAITING")];
        let state = state.into_iter().find(|(start, _)| text.starts_with(start)).map_or("RUNNING", |(_, state)| state);
        let log = self.file("log.md");
        let news = News { job: Some(&self.name), chunk: Some(self.chunk.to_string()), note: text, log: Some(&log), ..News::default() };
        let _ = desk().report(&self.agent.name, state, &news);
    }

    fn blocked(&self, report: &str, why: &str) -> u8 {
        let _ = replace(&self.file("report.md"), report);
        self.log(&format!("\n[blocked: {why}]"));
        self.status(&format!("BLOCKED - {why}"));
        println!("BLOCKED\n{report}");
        BLOCKED
    }

    fn paused(&self, why: &str) -> u8 {
        self.log(&format!("\n[paused: {why}]"));
        self.status(&format!("PAUSED ({why})"));
        println!("PAUSED: {why}");
        PAUSED
    }

    fn done(&self, report: &str) -> u8 {
        let _ = replace(&self.file("report.md"), report);
        self.log("\n[done]");
        self.status("DONE");
        Notes::at(&places().root).harvest(&self.agent.name, report, &self.name);
        println!("DONE\n{report}");
        DONE
    }

    /// Your new messages from the board.
    fn messages(&self) -> Vec<String> {
        let mut new = desk().take(&self.agent.name).unwrap_or_default();
        new.retain(|m| !is_stop(m));
        if !new.is_empty() {
            self.log(&format!("\n**{} (board):** {}\n", places().settings.owner, new.join(" / ")));
        }
        new
    }
}

fn message(text: &str) -> String {
    let owner = &places().settings.owner;
    format!("Message from {owner}, sent from the bobs board (it may change the job):\n{text}")
}

/// Shows what the agent does, in the log and on its card.
struct Watching<'a> {
    job: &'a Job,
    stream: Stream,
    doing: String,
    since: Instant,
    shown: Instant,
    /// What you wrote while it waited for a yes or no.
    held: Vec<String>,
    /// What it was told meanwhile.
    told: Vec<String>,
}

impl Watching<'_> {
    fn show(&mut self) {
        self.shown = Instant::now();
        let long = self.since.elapsed();
        let time = if long >= EVERY { format!(" for {}", minutes(long.as_secs())) } else { String::new() };
        self.job.status(&match self.doing.strip_prefix("$ ") {
            Some(command) => format!("running{time}: {}", first(&one_line(command), 90)),
            None => format!("{}{time}", first(&one_line(&self.doing), 100)),
        });
    }

    fn now(&mut self, doing: &str) {
        if self.doing != doing {
            (self.doing, self.since) = (doing.into(), Instant::now());
            self.show();
        }
    }
}

impl Ear for Watching<'_> {
    fn hear(&mut self, what: Heard) {
        self.stream.hear(&what);
        match what {
            Heard::Session(id) => drop(replace(&self.job.file("session.txt"), id)),
            Heard::Model(model) => drop(desk().set_model(&self.job.agent.name, &self.job.agent.runs_on(model))),
            Heard::Thinking => self.now("thinking"),
            Heard::Thought(_) => {}
            Heard::Writing => self.now("writing"),
            Heard::Said(text) => self.job.log(&format!("\n**{}:** {text}\n", self.job.agent.title())),
            Heard::Step(step) => {
                self.job.log(&match step.strip_prefix("$ ") {
                    Some(command) => format!("\n```bash\n{command}\n```"),
                    None => format!("\n[{step}]"),
                });
                self.now(step);
            }
            Heard::Output(output) => {
                if !output.trim().is_empty() {
                    self.job.log(&format!("```\n{}\n```", output.trim_end()));
                }
                self.now("thinking");
            }
            Heard::Context(used, size) => {
                let _ = overwrite(&self.job.file("context.txt"), &format!("{used} tokens used of {size}\n"));
            }
        }
    }

    fn wish(&mut self) -> Option<Wish> {
        if self.shown.elapsed() >= EVERY {
            self.show();
        }
        if desk().stop_asked(&self.job.agent.name) {
            return Some(Wish::Stop);
        }
        let mut new = std::mem::take(&mut self.held);
        if desk().counts(&self.job.agent.name).1 > 0 {
            new.extend(self.job.messages());
        }
        self.told.extend(new.iter().cloned());
        (!new.is_empty()).then(|| Wish::Tell(message(&new.join("\n"))))
    }

    fn may(&mut self, what: &str) -> Permit {
        self.job.log(&format!("\n[asks if it may: {what}]"));
        let status = |text: &str| self.job.status(text);
        let permit = ask_you(self.job.agent, what, &mut self.held, &status);
        self.job.log(&format!("[{}]", if permit == Permit::Yes { "yes" } else { "no" }));
        permit
    }
}

/// How the note on a card starts when the agent waits for your yes or no. The board shows it under NEEDS YOU.
pub const ASKS: &str = "ASKS YOU";

/// Ask you in the agent's chat whether it may do something.
pub fn ask_you(agent: &Agent, what: &str, held: &mut Vec<String>, status: &dyn Fn(&str)) -> Permit {
    let (start, title) = (Instant::now(), agent.title());
    let time = minutes(PATIENCE.as_secs());
    let say = |text: &str| drop(desk().say(&agent.name, &title, text));
    say(&format!("May I do this?\n{what}\nAnswer yes or no here. Without an answer in {time} it's a no."));
    let show = || status(&format!("{ASKS}: may I do this? yes or no: {}", first(&one_line(what), 90)));
    show();
    let mut shown = Instant::now();
    while start.elapsed() < PATIENCE {
        if shown.elapsed() >= EVERY {
            show();
            shown = Instant::now();
        }
        let mut new = desk().take(&agent.name).unwrap_or_default();
        if new.iter().any(|m| is_stop(m)) {
            held.extend(new.into_iter().filter(|m| !is_stop(m)));
            return Permit::Stop;
        }
        match new.iter().rev().find_map(|m| yes_or_no(m)) {
            // Only a plain yes with nothing after it. Who writes more may have a condition.
            Some(true) if new.last().is_some_and(|m| is_plain_yes(m)) => {
                new.pop();
                held.extend(new);
                return Permit::Yes;
            }
            Some(true) => {
                held.extend(new);
                say("That wasn't only a yes, so I didn't do it, and I'll read what you wrote.");
                return Permit::No;
            }
            Some(false) => {
                held.extend(new.into_iter().filter(|m| yes_or_no(m).is_none() || words(m).len() > 1));
                return Permit::No;
            }
            None => held.extend(new),
        }
        thread::sleep(Duration::from_millis(500));
    }
    say("No answer, so I didn't do it. I'll look for another way.");
    Permit::No
}

/// By its first word.
fn yes_or_no(text: &str) -> Option<bool> {
    match words(text).first()?.as_str() {
        "yes" | "y" | "yeah" | "yep" | "ok" | "okay" | "sure" => Some(true),
        "no" | "n" | "nope" => Some(false),
        _ => None,
    }
}

fn is_plain_yes(text: &str) -> bool {
    let more = ["go", "on", "ahead", "do", "it", "please", "thanks"];
    yes_or_no(text) == Some(true) && words(text)[1..].iter().all(|w| more.contains(&w.as_str()) || yes_or_no(w) == Some(true))
}

fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric() && c != '\'').filter(|w| !w.is_empty()).map(str::to_lowercase).collect()
}

/// Start a job with a task, or go on with one (`None`). Returns the program's exit code.
pub fn run(agent: &'static Agent, named: &str, task: Option<&str>) -> Result<u8, String> {
    let folder = folder(&agent.name, named);
    if task.is_none() && !folder.is_dir() {
        return Err(format!("there's no job {}", folder.display()));
    }
    fs::create_dir_all(folder.join("work")).map_err(|e| format!("{}: {e}", folder.display()))?;
    let folder = folder.canonicalize().map_err(|e| e.to_string())?;
    let name = folder.file_name().unwrap_or_default().display().to_string();
    let mut job = Job { agent, folder, name, chunk: 1 };
    // An agent has one card and one inbox, so it does one job at a time.
    let _only = only_one(agent)?;
    let session = read(&job.file("session.txt")).trim().to_string();
    if !session.is_empty() {
        job.chunk = read(&job.file("chunks.txt")).trim().parse::<u64>().unwrap_or(0) + 1;
    }
    if let Some(task) = task {
        job.log(&format!("\n\n# TASK ({})\n\n{task}\n", first(&Local::at(seconds()).stamp(), 5)));
        // Kept for a job whose conversation gets lost.
        let _ = append(&job.file("tasks.md"), &format!("{}\n\n", task.trim()));
    }
    let mut messages = desk().kept_for_job(&agent.name).unwrap_or_default();
    messages.retain(|m| !is_stop(m));
    messages.extend(job.messages());
    let finished = read(&job.file("status.txt"));
    let was = |state: &str| finished.split_once(' ').is_some_and(|(_, s)| s.starts_with(state));
    let mut prompt = match task {
        Some(task) if session.is_empty() => format!("# The job\n\n{}", task.trim()),
        Some(task) => task.trim().to_string(),
        None if messages.is_empty() && was("DONE") => {
            println!("already done");
            return Ok(DONE);
        }
        None if messages.is_empty() && was("BLOCKED") => {
            println!("already blocked. Write the answer to a file and run: bobs {} {} <that file>", agent.name, job.name);
            return Ok(BLOCKED);
        }
        None if session.is_empty() => again(&job),
        None if messages.is_empty() => {
            "You were stopped in the middle of the job. Check what's done already, then go on and finish it.".into()
        }
        None => String::new(),
    };
    if !messages.is_empty() {
        prompt = format!("{prompt}\n\n{}", message(&messages.join("\n"))).trim().to_string();
    }
    let _ = overwrite(&job.file("chunks.txt"), &job.chunk.to_string());
    work(&job, session, prompt)
}

/// Nobody else starts a job for this agent until this is dropped.
fn only_one(agent: &Agent) -> Result<fs::File, String> {
    let start = Instant::now();
    loop {
        match lock_of(agent).map_err(|e| e.to_string())? {
            Some(lock) => return Ok(lock),
            // `is_working` has it for a moment too.
            None if start.elapsed() < Duration::from_secs(1) => thread::sleep(Duration::from_millis(50)),
            None => return Err(format!("{} is already working on {}", agent.title(), desk().card(&agent.name).get("job"))),
        }
    }
}

fn lock_of(agent: &Agent) -> std::io::Result<Option<fs::File>> {
    crate::paths::try_lock(&places().root, &format!("{} works", agent.name))
}

/// Whether an agent is in the middle of a job.
pub fn is_working(agent: &Agent) -> bool {
    matches!(lock_of(agent), Ok(None))
}

/// The job that an agent was stopped in, or that needs something.
pub fn paused(agent: &Agent) -> Option<String> {
    let card = desk().card(&agent.name);
    on_card(agent).filter(|_| matches!(card.get("state"), "WAITING" | "BLOCKED"))
}

/// The job on an agent's card, if it's one from here.
pub fn on_card(agent: &Agent) -> Option<String> {
    let card = desk().card(&agent.name);
    let name = card.get("job");
    let is_ours = !name.is_empty() && folder(&agent.name, name).join(format!("{}_status.txt", agent.name)).is_file();
    is_ours.then(|| name.to_string())
}

/// For a job whose conversation doesn't exist, or not any more.
fn again(job: &Job) -> String {
    let files = [job.file("tasks.md"), job.folder.join("task.txt"), job.folder.join("task.md")];
    let tasks = files.iter().map(|f| read(f)).find(|t| !t.trim().is_empty()).unwrap_or_default();
    format!(
        "# The job\n\n{}\n\nYou may have started on this before, in a conversation that's gone. {} has what was done then. Check your working \
         folder and the end of that file first, then go on from there.",
        tasks.trim(),
        job.file("log.md").display()
    )
}

fn work(job: &Job, mut session: String, mut prompt: String) -> Result<u8, String> {
    let (standing, folder) = (instructions(job), job.folder.join("work"));
    let around =
        if places().workspace == places().root { vec![job.folder.clone()] } else { vec![job.folder.clone(), places().workspace.clone()] };
    let (mut stuck, mut asked, mut wrote) = (0, false, 0);
    loop {
        job.status("starting");
        let now = Instant::now();
        let stream = Stream::start(desk(), &job.agent.name, &format!("job: {}", job.name));
        let mut ear = Watching { job, stream, doing: "starting".into(), since: now, shown: now, held: Vec::new(), told: Vec::new() };
        let ask = Ask { agent: job.agent, folder: &folder, around: &around, session: &session, standing: &standing, prompt: &prompt };
        let turn = harness::turn(&ask, &mut ear);
        // What you wrote while it waited for a yes or no is a message like any other.
        for text in std::mem::take(&mut ear.held) {
            desk().put_back(&job.agent.name, &text).map_err(|e| e.to_string())?;
        }
        if !matches!(&turn, Ok(turn) if turn.end != End::Stopped) {
            // It was cut off, so maybe it never read what you wrote. It gets it again when it goes on.
            desk().keep_for_job(&job.agent.name, &ear.told).map_err(|e| e.to_string())?;
        }
        let turn = match turn {
            Ok(turn) => turn,
            Err(e) if e.starts_with(GONE) && !session.is_empty() => {
                job.log(&format!("[{e}, so it starts a new one]"));
                session.clear();
                prompt = again(job);
                continue;
            }
            Err(e) => return Ok(job.paused(&format!("{}; go on with -", first(&one_line(&e), 160)))),
        };
        session = read(&job.file("session.txt")).trim().to_string();
        wrote += turn.wrote;
        prompt = match turn.end {
            End::Stopped => {
                // What you wrote before that is for when it goes on.
                desk().keep_for_job(&job.agent.name, &job.messages()).map_err(|e| e.to_string())?;
                return Ok(job.paused("you stopped it; go on with -"));
            }
            End::Told(text) => format!("{text}\n\nThen go on with the job."),
            End::Stuck(why) => {
                stuck += 1;
                job.log(&format!("[stopped: {why}]"));
                if stuck >= STUCK {
                    return Ok(job.blocked(&format!("BLOCKED: {why}"), &why));
                }
                format!("You were stopped: {why}. Go on with the job, but do something different, or say what's in the way.")
            }
            End::Done => match verdict(&turn.said) {
                Verdict::Blocked(why) => return Ok(job.blocked(&turn.said, first(&why, 142))),
                Verdict::Done(report) => {
                    if wrote > 0 {
                        job.log(&format!("[{wrote} tokens written]"));
                    }
                    return Ok(job.done(&report));
                }
                // Asked already, and it only talked: that's the report then.
                Verdict::Unclear if asked && !turn.worked && !turn.said.is_empty() => return Ok(job.done(&turn.said)),
                Verdict::Unclear => {
                    if turn.said.is_empty() && !turn.worked {
                        stuck += 1;
                        if stuck >= STUCK {
                            let why = format!("{} keeps sending empty replies", job.agent.title());
                            return Ok(job.blocked(&format!("BLOCKED: {why}"), &why));
                        }
                    }
                    job.log("[it stopped without DONE - asked to go on]");
                    asked = true;
                    UNCLEAR.into()
                }
            },
        };
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Verdict {
    /// The report, without the line that says so.
    Done(String),
    /// What it needs.
    Blocked(String),
    Unclear,
}

/// What the end of an agent's last answer says about the job.
fn verdict(said: &str) -> Verdict {
    let marks = |c: char| c.is_whitespace() || "*#_>-`.".contains(c);
    let lines: Vec<&str> = said.lines().collect();
    let Some(last) = lines.iter().rposition(|l| !l.trim().is_empty()) else { return Verdict::Unclear };
    if let Some(line) = [last, 0].map(|i| lines[i].trim_start_matches(marks)).iter().find(|l| starts_with(l, "BLOCKED")) {
        let why = one_line(line["BLOCKED".len()..].trim_matches(|c| marks(c) || c == ':'));
        return Verdict::Blocked(if why.is_empty() { one_line(first(said, 200)) } else { why });
    }
    // Lessons can come after it.
    let filled = lines.iter().enumerate().filter(|(_, l)| !l.trim().is_empty());
    match filled.rev().take(4).find(|(_, l)| l.trim_matches(marks) == "DONE") {
        Some((at, _)) => Verdict::Done([&lines[..at], &lines[at + 1..]].concat().join("\n").trim().to_string()),
        None => Verdict::Unclear,
    }
}

/// What an agent should know with every job, whatever it runs in.
fn instructions(job: &Job) -> String {
    let (here, agent) = (places(), job.agent);
    let settings = &here.settings;
    let (owner, name) = (&settings.owner, &agent.name);
    let about = if agent.about.is_empty() { String::new() } else { format!(" {}", agent.about.trim()) };
    let work_dir = if here.workspace == here.root {
        String::new()
    } else {
        format!(" The team's work folder is {}: work on files there as the job says.", here.workspace.display())
    };
    let notes: Vec<String> = agent.notes.iter().map(|n| read(&here.named(n)).trim().to_string()).filter(|n| !n.is_empty()).collect();
    let start = format!(
        "You are {}, {}.{about} This is a job from bobs, the board that your team works on:\n{}\n\n\
         HOW TO WORK\n\
         - You get whole jobs. Plan the steps, then do all of them without stopping to ask.\n\
         - Your working folder is {}. Files next to it belong to the job too.{work_dir}\n\
         - Outside of your working folder, only change or delete what the job says. Don't send anything to other people, and don't spend money.\n\
         - Nothing can answer a command that asks something, and a loop that waits for something needs an end. Let a command that takes \
         minutes run in the background and look after it.\n\
         - Never invent facts. Before you finish, check your work against what the job asks for.\n\n\
         HOW TO END\n\
         - When everything is done, send the final report, with DONE alone on its last line.\n\
         - If you truly can't go on without something (a missing file, a decision), make the last line BLOCKED: and what you need.\n\
         - If you hit a snag worth remembering on the next job, put a line that starts with LESSON: before the last line. Short and \
         reusable, not this job's facts. LESSON(name): is for another agent in the team.",
        agent.title(),
        settings.whose_helper(),
        agents::team(),
        job.folder.join("work").display(),
    );
    let parts = [
        ("Your notes:".to_string(), notes.join("\n\n")),
        (format!("What {owner} wants you in particular to know:"), here.private(name)),
        (format!("{owner}'s standing rules. They win over skills, templates and examples:"), here.rules()),
        ("Team lessons from earlier jobs (follow them):".to_string(), Notes::at(&here.root).for_agent(name)),
    ];
    let there = parts.iter().filter(|(_, text)| !text.trim().is_empty());
    [start].into_iter().chain(there.map(|(what, text)| format!("{what}\n\n{text}"))).collect::<Vec<_>>().join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_line_says_how_a_job_ended() {
        let done = |text: &str| Verdict::Done(text.into());
        for (said, want) in [
            ("", Verdict::Unclear),
            ("I will now write the report:", Verdict::Unclear),
            ("All good.\n\nDONE\n", done("All good.")),
            ("All good.\n**DONE**", done("All good.")),
            ("Ok.\nDONE\nLESSON: a\nLESSON: b", done("Ok.\nLESSON: a\nLESSON: b")),
            ("It's not DONE yet", Verdict::Unclear),
            ("DONE\na\nb\nc\nd", Verdict::Unclear),
            ("I looked.\n**BLOCKED:** need  the map**", Verdict::Blocked("need the map".into())),
            ("BLOCKED: which file?\nThere are two.", Verdict::Blocked("which file?".into())),
        ] {
            assert_eq!(verdict(said), want, "{said:?}");
        }
    }

    #[test]
    fn only_a_plain_yes_is_a_yes() {
        for text in ["yes", "Yes, go on", "OK.", "y", "sure, go ahead please"] {
            assert!(is_plain_yes(text), "{text}");
        }
        for text in ["yes, but only the old ones", "ok wait", "yes?? what is that", "not now", "no", "", "do it"] {
            assert!(!is_plain_yes(text), "{text}");
        }
        assert_eq!((yes_or_no(" no."), yes_or_no("not now"), yes_or_no("")), (Some(false), None, None));
    }
}
