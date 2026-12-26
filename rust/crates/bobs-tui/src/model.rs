//! A project's chats and what its agents are doing, worked out from its events.

use crate::screen::Style;
use crate::term::Local;
use crate::text::{Line, layout};
use bobs_proto::{EVERYONE, EndState, Event, JobId, RunId, What, printable, split_setup};
use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::rc::Rc;

/// How many lines of an agent's live output are kept.
const KEEP: usize = 1000;
const LONGEST_LINE: usize = 2000;

#[derive(Default)]
pub struct Model {
    /// It's the guide's chat. What it wants set up is for bobs, so it doesn't show.
    guide: bool,
    chats: BTreeMap<String, Chat>,
    agents: BTreeMap<String, Agent>,
}

#[derive(Default)]
pub struct Chat {
    pub messages: Vec<Message>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum From {
    You,
    Agent,
    /// About a run, not from anyone.
    Note,
    Problem,
}

/// The width it was made for, the length of the text then, and the lines.
type LaidOut = (usize, usize, Rc<Vec<Line>>);

pub struct Message {
    pub from: From,
    pub who: String,
    pub time: u64,
    pub text: String,
    pub run: RunId,
    /// More can still come.
    open: bool,
    /// Only what comes before a setup shows.
    guide: bool,
    laid_out: RefCell<Option<LaidOut>>,
}

#[derive(Default)]
pub struct Agent {
    pub runs: Vec<Live>,
    /// Tokens per second in its last answer.
    pub speed: Option<u64>,
    /// How its last run in its own chat ended.
    pub last: Option<EndState>,
    pub output: VecDeque<(Kind, String)>,
    /// When it last did something.
    time: u64,
}

/// A run that's going on.
pub struct Live {
    pub run: RunId,
    pub everyone: bool,
    pub job: Option<JobId>,
    pub since: u64,
    pub action: Action,
    /// When the action began.
    pub action_since: u64,
    /// Something happened between two pieces of text.
    gap: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Waiting,
    Thinking,
    Writing,
    Tool(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Tool,
    Output,
    Text,
    Thinking,
    Note,
}

impl Agent {
    /// Add to its live output. Pieces of the same kind join up, and a new kind starts a new line.
    fn piece(&mut self, kind: Kind, text: &str) {
        if self.output.back().is_none_or(|(k, _)| *k != kind) {
            self.output.push_back((kind, String::new()));
        }
        for (i, part) in text.split('\n').enumerate() {
            if i > 0 {
                self.output.push_back((kind, String::new()));
            }
            if let Some((_, line)) = self.output.back_mut()
                && line.len() < LONGEST_LINE
            {
                line.push_str(part);
            }
        }
        self.output.drain(..self.output.len().saturating_sub(KEEP));
    }

    fn line(&mut self, kind: Kind, text: &str) {
        self.output.push_back((kind, text.lines().next().unwrap_or_default().into()));
    }
}

impl Message {
    fn new(from: From, event: &Event, text: String) -> Self {
        let who = if from == From::You { "You".into() } else { event.agent.clone() };
        Message { from, who, time: event.time, text, run: event.run, open: from == From::Agent, guide: false, laid_out: RefCell::default() }
    }

    /// An agent that had nothing to add. While it's still writing, this may be the start of that.
    pub fn is_pass(&self) -> bool {
        self.from == From::Agent && if self.open { "PASS".starts_with(self.text.trim()) } else { self.text.trim() == "PASS" }
    }

    /// The message as lines. It's kept, because chats are drawn far more often than they change.
    pub fn lines(&self, width: usize) -> Rc<Vec<Line>> {
        if let Some((w, len, lines)) = &*self.laid_out.borrow()
            && (*w, *len) == (width, self.text.len())
        {
            return lines.clone();
        }
        let lines = Rc::new(self.lay_out(width));
        *self.laid_out.borrow_mut() = Some((width, self.text.len(), lines.clone()));
        lines
    }

    fn lay_out(&self, width: usize) -> Vec<Line> {
        let (who, body) = match self.from {
            From::You => (Style::BRIGHT, Style::BRIGHT),
            From::Agent => (Style::AGENT, Style::TEXT),
            From::Note => (Style::DIM, Style::DIM),
            From::Problem => (Style::BAD, Style::BAD),
        };
        let time = Local::new(self.time);
        let mut head = vec![(Style::DIM, format!("{} {}, {}  ", time.month, time.day, time.clock())), (who, format!("{}: ", self.who))];
        let used: usize = head.iter().map(|(_, t)| crate::screen::text_width(t)).sum();
        let text = if self.guide { split_setup(&self.text).0 } else { &self.text };
        let mut lines = layout(text, width.saturating_sub(2).max(8), body);
        // Short messages fit next to the name.
        if lines.len() == 1 && used + lines[0].iter().map(|(_, t)| crate::screen::text_width(t)).sum::<usize>() <= width {
            head.append(&mut lines[0]);
            return vec![head];
        }
        let mut out = vec![head];
        out.extend(lines.into_iter().map(|mut l| {
            l.insert(0, (body, "  ".into()));
            l
        }));
        out
    }
}

impl Model {
    pub fn new(guide: bool) -> Self {
        Model { guide, ..Model::default() }
    }

    pub fn chat(&self, name: &str) -> &[Message] {
        self.chats.get(name).map_or(&[], |c| &c.messages)
    }

    pub fn agent(&self, name: &str) -> Option<&Agent> {
        self.agents.get(name)
    }

    /// Who did something last.
    pub fn latest(&self) -> Option<&str> {
        self.agents.iter().max_by_key(|(_, a)| a.time).map(|(name, _)| name.as_str())
    }

    /// What's going on in a chat, with who does it. A job's chat is called `#` and its number.
    pub fn live<'a>(&'a self, chat: &'a str) -> impl Iterator<Item = (&'a str, &'a Live)> {
        let all = self.agents.iter().flat_map(|(name, a)| a.runs.iter().map(move |r| (name.as_str(), r)));
        let job = chat.strip_prefix('#').and_then(|n| n.parse::<JobId>().ok());
        all.filter(move |(name, r)| match (job, r.job) {
            (Some(job), here) => here == Some(job),
            (None, Some(_)) => false,
            (None, None) => {
                if chat == EVERYONE {
                    r.everyone
                } else {
                    *name == chat && !r.everyone
                }
            }
        })
    }

    pub fn add(&mut self, event: &Event) {
        let name = event.job.map_or(if event.everyone { EVERYONE.into() } else { event.agent.clone() }, |job| format!("#{job}"));
        let chat = self.chats.entry(name).or_default();
        if event.what == What::Cleared {
            return chat.messages.clear();
        }
        if event.run == 0 {
            if let What::Note { text } = &event.what {
                chat.messages.push(Message::new(From::Note, event, printable(text)));
            }
            return;
        }
        let agent = self.agents.entry(event.agent.clone()).or_default();
        agent.time = event.time;
        let at = agent.runs.iter().position(|r| r.run == event.run).unwrap_or_else(|| {
            agent.runs.push(Live {
                run: event.run,
                everyone: event.everyone,
                job: event.job,
                since: event.time,
                action: Action::Waiting,
                action_since: event.time,
                gap: false,
            });
            agent.runs.len() - 1
        });
        let act = |agent: &mut Agent, action: Action| {
            let live = &mut agent.runs[at];
            if live.action != action {
                live.action = action;
                live.action_since = event.time;
            }
        };
        match &event.what {
            What::Asked { text, by: Some(by), .. } => {
                let text = printable(text);
                agent.line(Kind::Note, &format!("── {by}: {text}"));
                act(agent, Action::Waiting);
                chat.messages.push(Message { who: by.clone(), ..Message::new(From::You, event, text) });
                // Whoever handed this out now waits for it.
                let run = self.agents.get_mut(by).and_then(|a| a.runs.iter_mut().max_by_key(|r| r.action_since));
                if let Some(run) = run {
                    (run.action, run.action_since) = (Action::Tool(format!("waiting for {}", event.agent)), event.time);
                }
            }
            What::Asked { text, repeat, by: None } => {
                let text = printable(text);
                agent.line(Kind::Note, &format!("── you: {text}"));
                if !repeat {
                    chat.messages.push(Message::new(From::You, event, text));
                }
            }
            What::Text { text } => {
                let text = printable(text);
                agent.piece(Kind::Text, &text);
                act(agent, Action::Writing);
                let gap = std::mem::take(&mut agent.runs[at].gap);
                if self.guide {
                    chat.go_on_after_note(event.run);
                }
                let message = chat.answer(event);
                message.guide = self.guide;
                if gap && !message.text.is_empty() {
                    message.text.truncate(message.text.trim_end().len());
                    message.text.push_str("\n\n");
                }
                message.text.push_str(if gap || message.text.is_empty() { text.trim_start() } else { &text });
            }
            What::Thinking { text } => {
                agent.piece(Kind::Thinking, &printable(text));
                act(agent, Action::Thinking);
            }
            What::ToolStarted { name, detail, .. } => {
                let what = printable(&if detail.is_empty() { name.clone() } else { format!("{name}: {detail}") });
                agent.line(Kind::Tool, &format!("* {what}"));
                act(agent, Action::Tool(what.lines().next().unwrap_or_default().into()));
                agent.runs[at].gap = true;
            }
            What::ToolOutput { text, .. } => agent.piece(Kind::Output, &printable(text).replace('\t', "    ")),
            What::ToolEnded { ok, .. } => {
                if !ok {
                    agent.line(Kind::Note, "  (failed)");
                }
                act(agent, Action::Waiting);
            }
            What::Usage { completion, millis, .. } => {
                if *millis > 0 && *completion > 0 {
                    agent.speed = Some(completion * 1000 / millis);
                }
            }
            What::Note { text } => {
                agent.line(Kind::Note, &format!("! {}", printable(text)));
                let mut note = Message::new(From::Note, event, printable(text));
                if self.guide {
                    // What is set up, and whether the owner has to say yes, never comes from an agent.
                    note.who = "bobs".into();
                }
                chat.messages.push(note);
            }
            What::Ended { state, text } => {
                agent.runs.remove(at);
                if !event.everyone && event.job.is_none() {
                    agent.last = Some(*state);
                }
                agent.line(
                    Kind::Note,
                    match state {
                        EndState::Done => "── done",
                        EndState::Blocked => "── needs your answer",
                        EndState::Stopped => "── stopped",
                        EndState::Error => "── failed",
                    },
                );
                chat.end(event, *state, &printable(text));
            }
            What::Opened { .. } | What::Cleared => {}
        }
    }
}

impl Chat {
    /// What the guide writes after it's heard from bobs belongs below that.
    fn go_on_after_note(&mut self, run: RunId) {
        if self.messages.iter().rfind(|m| m.run == run).is_some_and(|m| m.from == From::Note) {
            self.messages.iter_mut().filter(|m| m.run == run).for_each(|m| m.open = false);
        }
    }

    /// The message that this run is writing now. A question in between starts a new one.
    fn answer(&mut self, event: &Event) -> &mut Message {
        let last = self.messages.iter().rposition(|m| m.run == event.run && matches!(m.from, From::You | From::Agent));
        let at = last.filter(|i| self.messages[*i].from == From::Agent && self.messages[*i].open).unwrap_or_else(|| {
            self.messages.push(Message::new(From::Agent, event, String::new()));
            self.messages.len() - 1
        });
        &mut self.messages[at]
    }

    fn end(&mut self, event: &Event, state: EndState, text: &str) {
        let answered = matches!(state, EndState::Done | EndState::Blocked);
        if answered {
            let message = self.answer(event);
            // The whole answer counts when the pieces had thinking mixed in, or there were none.
            if message.guide || message.text.trim().is_empty() || message.text.contains("</think>") {
                message.text = text.into();
            }
        }
        self.messages.iter_mut().filter(|m| m.run == event.run).for_each(|m| m.open = false);
        self.messages.retain(|m| m.run != event.run || !m.is_pass() && !m.text.trim().is_empty());
        if !answered {
            let (from, text) = if state == EndState::Error { (From::Problem, text) } else { (From::Note, "stopped") };
            self.messages.push(Message { open: false, ..Message::new(from, event, text.into()) });
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn event(run: RunId, agent: &str, everyone: bool, what: What) -> Event {
        Event { seq: 1, time: 1_798_130_022_000, run, agent: agent.into(), everyone, job: None, what }
    }

    pub fn text(t: &str) -> What {
        What::Text { text: t.into() }
    }

    pub fn asked(t: &str) -> What {
        What::Asked { text: t.into(), repeat: false, by: None }
    }

    pub fn ended(state: EndState, t: &str) -> What {
        What::Ended { state, text: t.into() }
    }

    pub fn tool(detail: &str) -> What {
        What::ToolStarted { call: "1".into(), name: "run_shell".into(), detail: detail.into() }
    }

    fn model(events: &[(RunId, &str, bool, What)]) -> Model {
        let mut m = Model::default();
        events.iter().for_each(|(run, agent, everyone, what)| m.add(&event(*run, agent, *everyone, what.clone())));
        m
    }

    fn said<'a>(m: &'a Model, chat: &str) -> Vec<(&'a str, &'a str)> {
        m.chat(chat).iter().map(|m| (m.who.as_str(), m.text.as_str())).collect()
    }

    #[test]
    fn an_answer_grows_and_tools_leave_a_gap() {
        let start = [
            (1, "qwen", false, asked("go")),
            (1, "qwen", false, text("I'll ")),
            (1, "qwen", false, text("look.")),
            (1, "qwen", false, tool("ls\nx")),
        ];
        let mut m = model(&start);
        assert_eq!(said(&m, "qwen"), [("You", "go"), ("qwen", "I'll look.")]);
        assert_eq!(m.live("qwen").next().unwrap().1.action, Action::Tool("run_shell: ls".into()));
        m.add(&event(1, "qwen", false, text("Done.")));
        m.add(&event(1, "qwen", false, ended(EndState::Done, "Done.")));
        assert_eq!(said(&m, "qwen")[1].1, "I'll look.\n\nDone.");
        assert_eq!(m.live("qwen").count(), 0);
        m.add(&event(2, "qwen", false, asked("more")));
        m.add(&event(2, "qwen", false, ended(EndState::Error, "no server")));
        assert_eq!(m.chat("qwen").last().unwrap().from, From::Problem);
        m.add(&event(0, "qwen", false, What::Cleared));
        assert_eq!(m.chat("qwen").len(), 0);
    }

    #[test]
    fn what_the_guide_corrects_comes_after_what_was_wrong() {
        let note = |t: &str| What::Note { text: t.into() };
        let mut m = Model::new(true);
        for what in [
            asked("a shop"),
            text("I suggest shop.\nPROJECT shop: ~/shop"),
            note("That can't be set up."),
            text("Then shop2.\n"),
            text("PROJECT shop2: ~/shop2"),
            note("shop2 is ready."),
            ended(EndState::Done, "Then shop2."),
        ] {
            m.add(&event(1, "qwen", true, what));
        }
        let shown: Vec<_> = m.chat(EVERYONE).iter().map(|m| (m.from, m.text.lines().next().unwrap())).collect();
        let (you, agent, note) = (From::You, From::Agent, From::Note);
        assert_eq!(
            shown,
            [
                (you, "a shop"),
                (agent, "I suggest shop."),
                (note, "That can't be set up."),
                (agent, "Then shop2."),
                (note, "shop2 is ready.")
            ]
        );
    }

    #[test]
    fn everyone_shares_one_chat_and_passing_leaves_no_trace() {
        let again = What::Asked { text: "hi".into(), repeat: true, by: None };
        let m = model(&[
            (1, "claude", true, asked("hi")),
            (2, "qwen", true, again),
            (1, "claude", true, text("He")),
            (2, "qwen", true, text("PA")),
            (1, "claude", true, text("llo")),
            (2, "qwen", true, text("SS")),
            (2, "qwen", true, ended(EndState::Done, "PASS")),
        ]);
        assert_eq!(said(&m, EVERYONE), [("You", "hi"), ("claude", "Hello")]);
        assert_eq!(m.live(EVERYONE).count(), 1);
        assert_eq!(m.live("claude").count(), 0);
    }

    #[test]
    fn a_message_in_between_starts_a_new_answer() {
        let m = model(&[
            (1, "qwen", false, asked("a")),
            (1, "qwen", false, text("one")),
            (1, "qwen", false, asked("b")),
            (1, "qwen", false, text("two")),
            (1, "qwen", false, ended(EndState::Done, "two")),
        ]);
        assert_eq!(said(&m, "qwen"), [("You", "a"), ("qwen", "one"), ("You", "b"), ("qwen", "two")]);
    }

    #[test]
    fn control_codes_from_a_model_never_get_in() {
        let m = model(&[(1, "qwen", false, text("a\x1b[2Jb")), (1, "qwen", false, tool("\x1b]0;x\x07ls"))]);
        assert_eq!(said(&m, "qwen")[0].1, "a[2Jb");
        assert!(m.agent("qwen").unwrap().output.iter().all(|(_, l)| !l.contains(char::is_control)));
    }

    #[test]
    fn output_stays_bounded() {
        let mut m = Model::default();
        for _ in 0..50 {
            m.add(&event(1, "qwen", false, What::ToolOutput { call: "1".into(), text: "x\n".repeat(100) }));
            m.add(&event(1, "qwen", false, What::ToolOutput { call: "1".into(), text: "y".repeat(5000) }));
        }
        let output = &m.agent("qwen").unwrap().output;
        assert!(output.len() <= KEEP && output.iter().all(|(_, l)| l.len() <= 5000 + LONGEST_LINE));
    }
}
