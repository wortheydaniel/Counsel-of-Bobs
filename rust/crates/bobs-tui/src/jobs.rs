//! The screens for a project's jobs and its memory.

use crate::app::{App, Do, Prompt, Purpose, Scroll, Typing};
use crate::keys::Key;
use bobs_proto::{Job, JobId, JobState, MemoryChange, MemoryEntry, Reply, Request, Step, StepState};

#[derive(Default)]
pub struct Jobs {
    pub row: usize,
    pub open: Option<OpenJob>,
}

pub struct OpenJob {
    pub id: JobId,
    /// None follows whatever happens.
    pub step: Option<usize>,
    pub scroll: Scroll,
}

impl OpenJob {
    fn new(id: JobId) -> Self {
        OpenJob { id, step: None, scroll: Scroll::default() }
    }

    /// The step that shows.
    pub fn shown(&self, job: &Job) -> usize {
        let last = job.steps.len().saturating_sub(1);
        let working = || job.steps.iter().rposition(|s| s.state == StepState::Running);
        let latest = || job.steps.iter().rposition(|s| s.state != StepState::Todo);
        self.step.or_else(working).or_else(latest).unwrap_or(0).min(last)
    }
}

#[derive(Default)]
pub struct Notes {
    pub row: usize,
    /// None until the daemon has answered.
    pub all: Option<Vec<MemoryEntry>>,
    pub retired: bool,
    /// The note that's being changed. None for a new one.
    editing: Option<String>,
}

impl Notes {
    pub fn shown(&self) -> Vec<&MemoryEntry> {
        self.all.iter().flatten().filter(|e| self.retired || e.retired.is_none()).collect()
    }
}

impl App {
    pub fn job_list(&self) -> &[Job] {
        self.state().map_or(&[], |s| &s.jobs)
    }

    pub fn job(&self, id: JobId) -> Option<&Job> {
        self.job_list().iter().find(|j| j.id == id)
    }

    fn type_into(&mut self, what: Typing, text: &str) {
        let text: Vec<char> = text.chars().collect();
        self.prompt = Some(Prompt { what, cursor: text.len(), text });
    }

    fn ask_job(&self, request: impl FnOnce(String) -> Request) -> Vec<Do> {
        vec![Do::Ask(request(self.project.clone().unwrap_or_default()), Purpose::Job)]
    }

    pub fn start_job(&self, text: &str) -> Vec<Do> {
        self.ask_job(|project| Request::StartJob { project, text: text.into() })
    }

    pub fn resume_job(&self, job: JobId, answer: &str) -> Vec<Do> {
        self.ask_job(|project| Request::ResumeJob { project, job, answer: answer.into() })
    }

    pub fn job_answer(&mut self, reply: &Reply) {
        if let (Reply::Job { job }, Some(jobs)) = (reply, &mut self.jobs) {
            (jobs.row, jobs.open) = (0, Some(OpenJob::new(job.id)));
        }
    }

    pub fn jobs_key(&mut self, key: &Key) -> Vec<Do> {
        let count = self.job_list().len();
        let Some(jobs) = &mut self.jobs else { return Vec::new() };
        let id = if let Some(open) = &jobs.open {
            Some(open.id)
        } else {
            jobs.row = match key {
                Key::Up | Key::WheelUp => jobs.row.saturating_sub(1),
                Key::Down | Key::WheelDown => jobs.row + 1,
                Key::Home => 0,
                Key::End => count,
                _ => jobs.row,
            }
            .min(count.saturating_sub(1));
            let row = jobs.row;
            self.job_list().get(row).map(|j| j.id)
        };
        let job = id.and_then(|id| self.job(id)).cloned();
        match key {
            Key::Char('q') => return vec![Do::Quit],
            Key::Char('n') => self.type_into(Typing::Job, ""),
            Key::Char('x') => {
                let Some(job) = job else { return Vec::new() };
                if matches!(job.state, JobState::Stopped | JobState::Done) {
                    self.say("It isn't going on.", false);
                } else {
                    let project = self.project.clone().unwrap_or_default();
                    let done = Purpose::Tell(format!("Stopping job {}. r goes on with it later.", job.id));
                    return vec![Do::Ask(Request::StopJob { project, job: job.id }, done)];
                }
            }
            Key::Char('r') => {
                let Some(job) = job else { return Vec::new() };
                if job.steps.iter().any(|s| s.state == StepState::Waiting) {
                    self.type_into(Typing::Answer(job.id), "");
                } else if !self.overtakes(Typing::Job) {
                    return self.resume_job(job.id, "");
                }
            }
            _ if self.jobs.as_ref().is_some_and(|j| j.open.is_some()) => {
                if let Some(job) = job {
                    self.job_key(key, &job);
                } else if let Some(jobs) = &mut self.jobs {
                    jobs.open = None;
                }
            }
            Key::Esc | Key::Left | Key::Char('j') => self.jobs = None,
            Key::Enter | Key::Right => {
                if let (Some(job), Some(jobs)) = (job, &mut self.jobs) {
                    jobs.open = Some(OpenJob::new(job.id));
                }
            }
            _ => {}
        }
        Vec::new()
    }

    /// Inside a job.
    fn job_key(&mut self, key: &Key, job: &Job) {
        if *key == Key::Enter {
            if matches!(job.state, JobState::NeedsYou | JobState::Stopped) {
                self.type_into(Typing::Answer(job.id), "");
            } else {
                self.say("Nothing to answer now. It asks if it needs something.", true);
            }
            return;
        }
        let Some(jobs) = &mut self.jobs else { return };
        let Some(open) = &mut jobs.open else { return };
        let at = open.shown(job);
        let page = open.scroll.page.saturating_sub(1).max(1) as isize;
        match key {
            Key::Esc | Key::Left => jobs.open = None,
            Key::Up => (open.step, open.scroll) = (Some(at.saturating_sub(1)), Scroll::default()),
            Key::Down => (open.step, open.scroll) = (Some((at + 1).min(job.steps.len() - 1)), Scroll::default()),
            Key::PageUp => open.scroll.by(-page),
            Key::PageDown => open.scroll.by(page),
            Key::WheelUp => open.scroll.by(-3),
            Key::WheelDown => open.scroll.by(3),
            Key::Home => open.scroll.top = Some(0),
            Key::End => (open.scroll.top, open.step) = (None, None),
            _ => {}
        }
    }

    pub fn show_memory(&mut self) -> Vec<Do> {
        self.notes = Some(Notes::default());
        self.change_memory(None)
    }

    fn change_memory(&self, change: Option<MemoryChange>) -> Vec<Do> {
        vec![Do::Ask(Request::Memory { project: self.project.clone().unwrap_or_default(), change }, Purpose::Memory)]
    }

    pub fn memory_answer(&mut self, reply: Reply) {
        if let (Reply::Memory { entries }, Some(notes)) = (reply, &mut self.notes) {
            notes.all = Some(entries);
            notes.row = notes.row.min(notes.shown().len().saturating_sub(1));
        }
    }

    pub fn notes_key(&mut self, key: &Key) -> Vec<Do> {
        let Some(notes) = &mut self.notes else { return Vec::new() };
        let last = notes.shown().len().saturating_sub(1);
        let note = notes.shown().get(notes.row).map(|e| (*e).clone());
        match key {
            Key::Char('q') => return vec![Do::Quit],
            Key::Esc | Key::Left | Key::Char('m') => self.notes = None,
            Key::Up | Key::WheelUp => notes.row = notes.row.saturating_sub(1),
            Key::Down | Key::WheelDown => notes.row = (notes.row + 1).min(last),
            Key::PageUp => notes.row = notes.row.saturating_sub(5),
            Key::PageDown => notes.row = (notes.row + 5).min(last),
            Key::Home => notes.row = 0,
            Key::End => notes.row = last,
            Key::Char('u') => {
                notes.retired = !notes.retired;
                notes.row = 0;
            }
            Key::Char('n') => {
                notes.editing = None;
                self.type_into(Typing::Note, "");
            }
            Key::Enter => {
                if let Some(e) = note {
                    notes.editing = Some(e.name);
                    self.type_into(Typing::Note, &e.text);
                }
            }
            Key::Char('p') => {
                if let Some(e) = note.filter(|e| e.retired.is_none()) {
                    return self.change_memory(Some(MemoryChange::Pin { name: e.name, on: !e.pinned }));
                }
            }
            Key::Char('r') => {
                if let Some(e) = note {
                    let name = e.name;
                    let change = if e.retired.is_some() { MemoryChange::Restore { name } } else { MemoryChange::Retire { name } };
                    return self.change_memory(Some(change));
                }
            }
            _ => {}
        }
        Vec::new()
    }

    pub fn typed_note(&mut self, text: &str) -> Vec<Do> {
        let editing = self.notes.as_mut().and_then(|n| n.editing.take());
        let text = text.to_string();
        // What you write yourself is mostly how you want things done.
        let kind = bobs_proto::MemoryKind::Convention;
        self.change_memory(Some(editing.map_or(MemoryChange::Add { kind, text: text.clone() }, |name| MemoryChange::Edit { name, text })))
    }
}

/// How far a job is, in a few words.
pub fn progress(job: &Job) -> String {
    let done = job.steps.iter().filter(|s| s.state == StepState::Done).count();
    match job.state {
        JobState::Planning => "PLANNING".into(),
        JobState::Working => format!("WORKING: {done} of {} steps done", job.steps.len()),
        JobState::NeedsYou => "NEEDS YOU".into(),
        JobState::Stopped => "STOPPED".into(),
        JobState::Done => "DONE".into(),
    }
}

/// Who does a step and how it stands.
pub fn step_facts(s: &Step) -> String {
    let who = s.card.as_deref().unwrap_or_default();
    let state = match s.state {
        StepState::Todo => format!("to do ({})", s.role.name()),
        StepState::Running => format!("{who} is working"),
        StepState::Waiting => format!("{who} waits for your answer"),
        StepState::Failed => "failed".into(),
        StepState::Done if who.is_empty() => "nobody could".into(),
        StepState::Done => who.into(),
    };
    if s.failed.is_empty() { state } else { format!("{state}  ·  failed: {}", s.failed.join(", ")) }
}
