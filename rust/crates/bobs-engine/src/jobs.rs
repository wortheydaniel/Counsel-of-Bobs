//! Runs jobs: gives each step to a card as soon as one is free, and keeps where it stands on disk.
//! [`crate::plan`] decides what comes next.

use crate::board::{Home, Member, Message, start};
use crate::place::{Open, Place};
use crate::{plan, prompt};
use bobs_proto::{EndState, Job, JobId, JobState, Role, RunId, StepKind, StepState, Stop};
use bobs_store::{make_dir, read_json, write_json};
use std::fs;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// How many jobs a list has.
const LIST: usize = 30;
/// Everything that matters raises the signal, so this is only for what nobody thought of.
const LOOK_AGAIN: Duration = Duration::from_secs(5);

/// The step that a run is for.
#[derive(Clone, Debug, PartialEq)]
pub struct Part {
    pub job: JobId,
    pub step: String,
    pub kind: StepKind,
    pub changes: bool,
}

/// A project's jobs.
pub struct Jobs {
    folder: PathBuf,
    all: Vec<Job>,
    /// The ones that a thread looks after.
    pub driven: Vec<JobId>,
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

impl Jobs {
    pub fn open(folder: PathBuf) -> io::Result<Self> {
        make_dir(&folder)?;
        let mut all = Vec::new();
        for entry in fs::read_dir(&folder)?.flatten() {
            if entry.file_name().to_string_lossy().strip_suffix(".json").is_some_and(|n| n.parse::<JobId>().is_ok()) {
                all.extend(read_json::<Job>(&entry.path())?);
            }
        }
        all.sort_by_key(|j| j.id);
        let mut jobs = Jobs { folder, all, driven: Vec::new() };
        for i in 0..jobs.all.len() {
            let before = jobs.all[i].clone();
            plan::reopen(&mut jobs.all[i]);
            if jobs.all[i] != before {
                jobs.save(before.id)?;
            }
        }
        Ok(jobs)
    }

    pub fn get(&self, id: JobId) -> Result<&Job, String> {
        self.all.iter().find(|j| j.id == id).ok_or_else(|| format!("there's no job {id}"))
    }

    pub fn list(&self) -> Vec<Job> {
        self.all.iter().rev().take(LIST).map(Job::short).collect()
    }

    pub fn active(&self) -> Vec<JobId> {
        self.all.iter().filter(|j| j.is_active()).map(|j| j.id).collect()
    }

    fn save(&self, id: JobId) -> io::Result<()> {
        let Some(job) = self.all.iter().find(|j| j.id == id) else { return Ok(()) };
        write_json(&self.folder.join(format!("{id}.json")), job)
    }

    pub fn add(&mut self, asked: &str) -> Result<JobId, String> {
        let id = self.all.last().map_or(1, |j| j.id + 1);
        self.all.push(plan::new(id, asked, now()));
        self.save(id).map(|()| id).map_err(|e| {
            self.all.pop();
            e.to_string()
        })
    }

    /// Change a job and store it. If it can't be stored, it stops, because a restart would do the same work again.
    pub fn change<T>(&mut self, id: JobId, change: impl FnOnce(&mut Job) -> T) -> Option<T> {
        let job = self.all.iter_mut().find(|j| j.id == id)?;
        let out = change(job);
        if let Err(e) = self.save(id) {
            eprintln!("couldn't store job {id}: {e}");
            if let Some(job) = self.all.iter_mut().find(|j| j.id == id) {
                (job.state, job.note) = (JobState::Stopped, format!("couldn't store it: {e}"));
            }
        }
        Some(out)
    }

    /// A run for a job has ended.
    pub fn ended(&mut self, part: &Part, card: &str, state: EndState, text: &str) {
        self.change(part.job, |job| plan::ended(job, &part.step, card, state, text, now()));
    }

    /// Stop a job, and say why if it wasn't the owner. What runs for it still has to be stopped.
    pub fn halt(&mut self, id: JobId, why: &str) {
        self.change(id, |job| (job.state, job.note) = (JobState::Stopped, why.into()));
    }
}

/// What works for a job now.
pub fn stops(open: &Open, id: Option<JobId>) -> Vec<Stop> {
    let ours = open.running.iter().filter(|a| a.part.as_ref().is_some_and(|p| id.is_none_or(|id| p.job == id)));
    ours.map(|a| a.stop.clone()).collect()
}

/// Look after a job until there's nothing left to do for now. `open` is the place's own lock.
pub fn drive(home: &Arc<Home>, place: &Arc<Place>, open: &mut Open, id: JobId) {
    if open.jobs.driven.contains(&id) {
        return;
    }
    open.jobs.driven.push(id);
    let (home, place) = (home.clone(), place.clone());
    let begun = thread::Builder::new().name("job".into()).spawn(move || {
        loop {
            let seen = home.signal.count();
            let team = home.team(&place);
            let mut open = place.lock();
            if !advance(&home, &place, &mut open, id, &team) {
                open.jobs.driven.retain(|d| *d != id);
                break;
            }
            drop(open);
            home.signal.wait(seen, LOOK_AGAIN);
        }
        home.signal.raise();
    });
    if let Err(e) = begun {
        open.jobs.driven.retain(|d| *d != id);
        open.jobs.halt(id, &format!("it couldn't start: {e}"));
    }
}

/// Start whatever can start now. False once nothing runs and nothing waits for a free card.
fn advance(home: &Arc<Home>, place: &Arc<Place>, open: &mut Open, id: JobId, team: &[Member]) -> bool {
    // The end of one step can make others ready, also when nobody could do it.
    let mut changed = false;
    let waits = loop {
        let (mut again, mut waits) = (false, false);
        let ready = open.jobs.get(id).map(plan::ready).unwrap_or_default();
        for step in ready {
            let Ok(job) = open.jobs.get(id).cloned() else { return false };
            let Some(s) = job.step(&step) else { continue };
            let cards = plan::candidates(&job, s, team);
            if cards.is_empty() {
                open.jobs.change(id, |job| plan::nobody(job, &step, now()));
                (again, changed) = (true, true);
                continue;
            }
            let changes = s.kind == StepKind::Work && s.role == Role::Worker;
            let free = cards.iter().find(|m| !open.running.iter().any(|a| a.card == m.card.name));
            let Some(member) = free.filter(|_| !changes || !open.running.iter().any(|a| a.changes)) else {
                waits = true;
                continue;
            };
            let notes = if s.kind == StepKind::Finish { prompt::notes(&open.project, None, 12_000) } else { String::new() };
            let ask = plan::task(&job, s, &notes);
            let part = Part { job: id, step: step.clone(), kind: s.kind, changes };
            let shown = if s.kind == StepKind::Work { &s.task } else { &s.title };
            let text = if s.say.is_empty() { shown.clone() } else { format!("{shown}\n\n{}", s.say) };
            let message = Message { text: &text, ask, repeat: false, fresh: false, helps: None, part: Some(part.clone()), guide: None };
            let name = member.card.name.clone();
            changed = true;
            // Before it starts, so its end finds the step running.
            open.jobs.change(id, |job| set_running(job, &step, &name));
            match start(home, place, open, member, &[], false, message) {
                Ok(started) => drop(open.jobs.change(id, |job| add_run(job, &step, started.run))),
                Err(why) => {
                    open.jobs.ended(&part, &name, EndState::Error, &why);
                    again = true;
                }
            }
        }
        if !again {
            break waits;
        }
    };
    // Only then, because this also wakes the thread that called it.
    if changed {
        home.signal.raise();
    }
    waits || open.jobs.get(id).is_ok_and(|j| j.steps.iter().any(|s| s.state == StepState::Running))
}

fn set_running(job: &mut Job, step: &str, card: &str) {
    if let Some(s) = job.steps.iter_mut().find(|s| s.id == step) {
        (s.state, s.card) = (StepState::Running, Some(card.into()));
    }
}

fn add_run(job: &mut Job, step: &str, run: RunId) {
    if let Some(s) = job.steps.iter_mut().find(|s| s.id == step) {
        s.runs.push(run);
    }
}
