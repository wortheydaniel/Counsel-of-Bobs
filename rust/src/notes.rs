//! Team lessons: short, current notes that every agent learns from, kept small so they cost almost nothing to carry.
//!
//! `notes/LESSONS.md` (active), `inbox.md` (new notes), `archive.md` (retired, with why), `history.md` (every raw note).
//! A lesson is a line: `- L7 [qwen,checker] (seen 3x, last 2026-12-21) the lesson text`

use crate::agents;
use crate::clock::{self, Local};
use crate::paths::{append, places, read, replace};
use crate::text::{one_line, starts_with};
use serde_json::Value;
use std::io;
use std::path::{Path, PathBuf};

/// More than this and the least-seen, oldest ones are archived.
const MAX_ACTIVE: usize = 25;
/// Not seen again in this many days: archived as stale.
const STALE_DAYS: i64 = 45;

const HEAD: &str = "# Team lessons (active)\n\n\
Short, current lessons for the team. Each agent gets the ones tagged for it (or `all`) when a job starts.\n\
New notes land in inbox.md; the watcher has the reviewer merge them here (repeats bump \"seen\", so the most common problems rise).\n\
Retire a lesson when it's fixed (`bobs notes fix L4 \"how\"`) or written into a skill or README (`bobs notes promote L4 \"where\"`).\n\
Lessons not seen for 45 days are archived as stale. How it works: TEAM.md.\n\n";

/// Who the lessons are for comes first, from the settings.
const TIDY_SYSTEM: &str = "Lessons must be short, concrete and reusable: what to do or avoid next time. \
Job-specific facts (one job's numbers) are NOT lessons; drop them.";

const TIDY_RULES: &str = "For each new note decide: it repeats an existing lesson (bump it, optionally sharpen its text), it's a new lesson \
(add it, rewritten in one short sentence), or it's not a lesson (skip). Tag a new lesson with the agent the note came from, \
and add others only when the lesson is about shared work, such as making files or reviewing, not about one agent's own tools or setup. \
Use [\"all\"] only for team-wide rules. \
Merge new notes that say the same thing into one. Answer with JSON only:\n\
{\"bump\": [{\"id\": \"L3\", \"text\": \"sharper text or empty to keep\"}], \"add\": [{\"for\": [\"<agent>\"], \"text\": \"...\"}], \
\"skip\": [\"short reason per skipped note\"]}";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lesson {
    number: u32,
    who: Vec<String>,
    seen: u32,
    last: String,
    text: String,
}

/// A new note, as it waits in the inbox.
struct Note {
    who: String,
    job: String,
    text: String,
}

/// What to do with the new notes: which lessons came up again, with a better text if there is one, and which are new.
struct Plan {
    again: Vec<(String, String)>,
    new: Vec<(Vec<String>, String)>,
}

pub struct Notes {
    folder: PathBuf,
    /// Who a lesson can be for, besides `all`.
    team: Vec<String>,
}

/// Asks a model: what it is, and the question.
pub type Asker<'a> = &'a dyn Fn(&str, &str) -> Result<String, String>;

fn today() -> String {
    Local::at(clock::seconds()).date()
}

fn clean(text: &str) -> String {
    one_line(text)
}

impl Lesson {
    fn parse(line: &str) -> Option<Self> {
        let rest = line.trim().strip_prefix("- L")?;
        let (number, rest) = rest.split_once(" [")?;
        let (who, rest) = rest.split_once("] (seen ")?;
        let (seen, rest) = rest.split_once("x, last ")?;
        let (last, text) = rest.split_once(") ")?;
        let dated = last.len() == 10 && last.bytes().all(|b| b.is_ascii_digit() || b == b'-');
        let lesson = Lesson {
            number: number.parse().ok()?,
            who: who.split(',').map(str::to_string).collect(),
            seen: seen.parse().ok()?,
            last: last.into(),
            text: text.trim().into(),
        };
        (dated && !lesson.text.is_empty()).then_some(lesson)
    }

    fn id(&self) -> String {
        format!("L{}", self.number)
    }

    fn line(&self) -> String {
        format!("- {} [{}] (seen {}x, last {}) {}\n", self.id(), self.who.join(","), self.seen, self.last, self.text)
    }
}

impl Notes {
    pub fn at(root: &Path) -> Self {
        Notes { folder: root.join("notes"), team: agents::all().iter().map(|a| a.name.clone()).collect() }
    }

    fn file(&self, name: &str) -> PathBuf {
        self.folder.join(name)
    }

    fn is_agent(&self, who: &str) -> bool {
        who == "all" || self.team.iter().any(|a| a == who)
    }

    fn lock(&self) -> io::Result<std::fs::File> {
        crate::paths::lock(self.folder.parent().unwrap_or(&self.folder), "team notes")
    }

    fn lessons(&self) -> Vec<Lesson> {
        read(&self.file("LESSONS.md")).lines().filter_map(Lesson::parse).collect()
    }

    fn save(&self, lessons: &[Lesson]) -> io::Result<()> {
        let body: String = lessons.iter().map(Lesson::line).collect();
        replace(&self.file("LESSONS.md"), format!("{HEAD}{}", if body.is_empty() { "(none yet)\n" } else { &body }))
    }

    fn next_number(&self, lessons: &[Lesson]) -> u32 {
        let archived = read(&self.file("archive.md"));
        let archived = archived.lines().filter_map(|l| l.strip_prefix("- L")?.split(' ').next()?.parse().ok());
        lessons.iter().map(|l| l.number).chain(archived).max().unwrap_or(0) + 1
    }

    fn archive(&self, lesson: &Lesson, why: &str) -> io::Result<()> {
        let file = self.file("archive.md");
        let head = "# Retired lessons\n\nFixed, written into a skill or README, or stale. Newest at the bottom.\n\n";
        let head = if read(&file).is_empty() { head } else { "" };
        append(&file, &format!("{head}{}  retired {}: {why}\n", lesson.line(), today()))
    }

    /// Put a note in the inbox. One that's waiting already isn't added again.
    pub fn add(&self, who: &str, text: &str, job: &str) -> io::Result<()> {
        let (who, text) = (who.trim().to_lowercase(), clean(text));
        if text.is_empty() {
            return Ok(());
        }
        let _lock = self.lock()?;
        let rest = format!("{}\t{}\t{text}", if self.is_agent(&who) { &who } else { "all" }, one_line(job));
        if read(&self.file("inbox.md")).lines().any(|l| l.split_once('\t').is_some_and(|(_, r)| r == rest)) {
            return Ok(());
        }
        let time = clock::iso_now();
        let line = format!("{}Z\t{rest}\n", &time[..16]);
        append(&self.file("inbox.md"), &line)?;
        append(&self.file("history.md"), &line)
    }

    /// Add every `LESSON:` or `LESSON(name):` line of a report. Returns how many. A note must never stop a job, so nothing else.
    pub fn harvest(&self, agent: &str, report: &str, job: &str) -> usize {
        let found: Vec<(String, &str)> = report.lines().filter_map(|l| lesson_line(l, agent)).collect();
        for (who, text) in &found {
            let _ = self.add(who, text, job);
        }
        found.len()
    }

    /// The lessons for one agent, the most common first.
    pub fn for_agent(&self, agent: &str) -> String {
        let mut mine = self.lessons();
        mine.retain(|l| l.who.iter().any(|w| w == agent || w == "all"));
        mine.sort_by(|a, b| b.seen.cmp(&a.seen).then_with(|| a.last.cmp(&b.last)));
        let line = |l: &Lesson| format!("- {}{}", l.text, if l.seen > 1 { format!(" (seen {}x)", l.seen) } else { String::new() });
        mine.iter().map(line).collect::<Vec<_>>().join("\n")
    }

    pub fn retire(&self, id: &str, why: &str) -> Result<String, String> {
        let _lock = self.lock().map_err(|e| e.to_string())?;
        let mut lessons = self.lessons();
        let at = lessons.iter().position(|l| l.id().eq_ignore_ascii_case(id)).ok_or(format!("no active lesson {id}"))?;
        let lesson = lessons.remove(at);
        self.archive(&lesson, why).and_then(|()| self.save(&lessons)).map_err(|e| e.to_string())?;
        Ok(lesson.id())
    }

    /// How many lessons are active, and how many notes wait.
    pub fn status(&self) -> (usize, usize) {
        (self.lessons().len(), read(&self.file("inbox.md")).lines().filter(|l| !l.trim().is_empty()).count())
    }

    /// How many notes wait, and when the first one came.
    pub fn waiting(&self) -> (usize, Option<i64>) {
        let inbox = read(&self.file("inbox.md"));
        let mut lines = inbox.lines().filter(|l| !l.trim().is_empty()).peekable();
        let first = lines.peek().and_then(|l| clock::parse_iso(l.split('\t').next()?));
        (lines.count(), first)
    }

    /// Merge the inbox into the lessons. Returns a line about what was done.
    pub fn tidy(&self, ask: Asker) -> io::Result<String> {
        let inbox = read(&self.file("inbox.md"));
        let taken = inbox.lines().count();
        let notes: Vec<Note> = inbox.lines().filter_map(|l| self.parse_note(l)).collect();
        // This can take a minute or two, so nothing is locked meanwhile, and everything after it is read again.
        let plan = if notes.is_empty() { None } else { self.plan(&self.lessons(), &notes, ask) };
        let _lock = self.lock()?;
        let mut lessons = self.lessons();
        let oldest = Local::at(clock::seconds() - STALE_DAYS * 86_400).date();
        for stale in lessons.extract_if(.., |l| l.last < oldest) {
            self.archive(&stale, &format!("stale: not seen since {}", stale.last))?;
        }
        let (mut again, mut added) = (0, 0);
        let plan = plan.unwrap_or_else(|| as_written(&lessons, &notes));
        for (id, text) in plan.again {
            if let Some(lesson) = lessons.iter_mut().find(|l| l.id() == id) {
                lesson.seen += 1;
                lesson.last = today();
                again += 1;
                if !text.is_empty() {
                    lesson.text = text;
                }
            }
        }
        for (mut who, text) in plan.new {
            who.retain(|w| self.is_agent(w));
            if who.is_empty() || who.iter().any(|w| w == "all") || self.team.iter().all(|a| who.contains(a)) {
                who = vec!["all".into()];
            }
            if !text.is_empty() && !lessons.iter().any(|l| l.text.to_lowercase() == text.to_lowercase()) {
                lessons.push(Lesson { number: self.next_number(&lessons), who, seen: 1, last: today(), text });
                added += 1;
            }
        }
        while lessons.len() > MAX_ACTIVE {
            let Some(least) = (0..lessons.len()).min_by_key(|i| (lessons[*i].seen, lessons[*i].last.clone())) else { break };
            self.archive(&lessons.remove(least), &format!("list over {MAX_ACTIVE}: least seen"))?;
        }
        self.save(&lessons)?;
        // Take out only the notes from above. Any that came since stay for the next time.
        let rest: String = read(&self.file("inbox.md")).lines().skip(taken).map(|l| format!("{l}\n")).collect();
        replace(&self.file("inbox.md"), rest)?;
        let active = lessons.len();
        Ok(match notes.len() {
            0 => format!("{active} active"),
            n => format!("{n} new notes: {added} added, {again} repeats; {active} active"),
        })
    }

    /// A line of the inbox. One that somebody typed by hand counts as a note for everyone.
    fn parse_note(&self, line: &str) -> Option<Note> {
        let parts: Vec<&str> = line.splitn(4, '\t').collect();
        let (who, job, text) = if let [_, who, job, text] = parts[..] { (who, job, clean(text)) } else { ("all", "", clean(line)) };
        let who = if self.is_agent(who) { who } else { "all" };
        (!text.is_empty()).then(|| Note { who: who.into(), job: job.into(), text })
    }

    /// The reviewer's plan, or `None` if it can't be reached or its answer can't be used.
    fn plan(&self, lessons: &[Lesson], notes: &[Note], ask: Asker) -> Option<Plan> {
        let list = |lines: Vec<String>| if lines.is_empty() { "(none)".to_string() } else { lines.join("\n") };
        let now = list(lessons.iter().map(|l| format!("{} [{}] {}", l.id(), l.who.join(","), l.text)).collect());
        let job = |n: &Note| if n.job.is_empty() { "-".to_string() } else { n.job.clone() };
        let new = list(notes.iter().map(|n| format!("[{}] job={}: {}", n.who, job(n), n.text)).collect());
        let question = format!("Current lessons (id, who, text):\n{now}\n\nNew notes (who, job, text):\n{new}\n\n{TIDY_RULES}");
        let settings = &places().settings;
        let work = if settings.work.is_empty() { String::new() } else { format!(" with {}", settings.work) };
        let team = self.team.join(", ");
        let who = format!("You keep a short list of team lessons for AI agents ({team}) who help {}{work}. ", settings.owner);
        let answer = ask(&(who + TIDY_SYSTEM), &question).ok()?;
        let json: Value = serde_json::from_str(answer.get(answer.find('{')?..=answer.rfind('}')?)?).ok()?;
        let items = |name: &str| json[name].as_array().cloned().unwrap_or_default();
        // {"id": "L3", "text": "..."} or just "L3"
        let bumps = items("bump");
        let again = bumps.iter().map(|b| {
            let id = b.as_str().or(b["id"].as_str()).unwrap_or("").to_uppercase();
            (id, clean(b["text"].as_str().unwrap_or("")))
        });
        // {"for": ["qwen"], "text": "..."} or just the text
        let new = items("add");
        let new = new.iter().map(|a| {
            let who = match &a["for"] {
                Value::String(one) => vec![one.clone()],
                Value::Array(some) => some.iter().filter_map(|w| w.as_str().map(str::to_string)).collect(),
                _ => vec!["all".into()],
            };
            (who, clean(a.as_str().or(a["text"].as_str()).unwrap_or("")))
        });
        Some(Plan { again: again.collect(), new: new.collect() })
    }
}

/// `LESSON: text` or `- **LESSON(qwen, checker): text`: who it's for, and the text.
fn lesson_line<'a>(line: &'a str, agent: &str) -> Option<(String, &'a str)> {
    let line = line.trim_start_matches(|c: char| c.is_whitespace() || ">*#-".contains(c));
    let rest = if starts_with(line, "LESSON") { &line["LESSON".len()..] } else { return None };
    let (who, rest) = match rest.strip_prefix('(') {
        Some(named) => {
            let (names, rest) = named.split_once(')')?;
            (names.split(',').next().unwrap_or("").trim().to_lowercase(), rest)
        }
        None => (agent.to_string(), rest),
    };
    let text = rest.trim_start().strip_prefix(':')?.trim();
    (!text.is_empty()).then_some((who, text))
}

/// Without a plan, every new note becomes a lesson as it's written. Exact repeats count as seen again.
fn as_written(lessons: &[Lesson], notes: &[Note]) -> Plan {
    let mut plan = Plan { again: Vec::new(), new: Vec::new() };
    for note in notes {
        match lessons.iter().find(|l| l.text.to_lowercase() == note.text.to_lowercase()) {
            Some(same) => plan.again.push((same.id(), String::new())),
            None => plan.new.push((vec![note.who.clone()], note.text.clone())),
        }
    }
    plan
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desk::Temp;

    fn notes(temp: &Temp) -> Notes {
        Notes { team: ["claude", "qwen", "antigravity", "checker"].map(String::from).to_vec(), ..Notes::at(&temp.0) }
    }

    const OFF: Asker = &|_, _| Err("off".into());

    #[test]
    fn lessons_are_collected_from_a_report() {
        let temp = Temp::new();
        let notes = notes(&temp);
        let report = "Done.\nLESSON: use   curl\n - **lesson(antigravity, qwen): no\nLESSONS learned: none\nLESSON:\nLESSON(nobody) : x\nLESSON: use curl";
        assert_eq!(notes.harvest("qwen", report, "job1"), 4);
        let inbox = read(&notes.file("inbox.md"));
        let rest: Vec<&str> = inbox.lines().map(|l| l.split_once('\t').unwrap().1).collect();
        assert_eq!(rest, ["qwen\tjob1\tuse curl", "antigravity\tjob1\tno", "all\tjob1\tx"]);
        assert!(notes.waiting().1.is_some_and(|t| clock::seconds() - t < 120));
        assert_eq!(notes.status(), (0, 3));
    }

    #[test]
    fn notes_become_lessons_with_and_without_a_plan() {
        let temp = Temp::new();
        let notes = notes(&temp);
        notes.add("qwen", "First", "a").unwrap();
        notes.add("checker", "Second", "a").unwrap();
        assert_eq!(notes.tidy(OFF).unwrap(), "2 new notes: 2 added, 0 repeats; 2 active");
        notes.add("claude", "first", "b").unwrap();
        assert_eq!(notes.tidy(OFF).unwrap(), "1 new notes: 0 added, 1 repeats; 2 active");
        assert_eq!(notes.for_agent("qwen"), "- First (seen 2x)");
        notes.add("antigravity", "raw", "c").unwrap();
        let checker: Asker = &|_, question| {
            assert!(question.contains("L1 [qwen] First") && question.contains("[antigravity] job=c: raw"));
            notes.add("qwen", "came meanwhile", "").unwrap();
            Ok("Sure: {\"bump\": [\"l2\", {\"id\": \"L1\", \"text\": \"Sharper\"}, \"L9\"], \
                \"add\": [\"for all\", {\"for\": [\"qwen\", \"claude\", \"checker\", \"antigravity\"], \"text\": \"team\"}, {\"for\": \"x\", \"text\": \"sharper\"}]} ok"
                .into())
        };
        assert_eq!(notes.tidy(checker).unwrap(), "1 new notes: 2 added, 2 repeats; 4 active");
        let lessons = notes.lessons();
        assert_eq!((lessons[0].text.as_str(), lessons[0].seen, lessons[3].who.join(",")), ("Sharper", 3, "all".to_string()));
        assert_eq!(notes.status(), (4, 1), "what came meanwhile waits for the next time");
    }

    #[test]
    fn old_and_extra_lessons_are_archived_and_numbers_never_come_back() {
        let temp = Temp::new();
        let notes = notes(&temp);
        let line = |n: u32, seen: u32, last: &str| format!("- L{n} [all] (seen {seen}x, last {last}) lesson {n}\n");
        let many: String = (1..=27).map(|n| line(n, if n == 5 { 1 } else { 2 }, &today())).collect();
        replace(&notes.file("LESSONS.md"), many + &line(28, 9, "2020-01-01") + "- not a lesson\n").unwrap();
        assert_eq!(notes.tidy(OFF).unwrap(), "25 active");
        let archive = read(&notes.file("archive.md"));
        assert!(archive.contains("L28 ") && archive.contains("stale: not seen since 2020-01-01") && archive.contains("L5 "));
        assert_eq!(notes.next_number(&notes.lessons()), 29);
        assert_eq!(notes.retire("l7", "fixed: so"), Ok("L7".into()));
        assert!(notes.retire("L7", "x").is_err());
        assert_eq!(notes.status().0, 24);
    }
}
