//! Runs an agent in its harness: gives it a prompt, and passes on what it does until it's done.
//!
//! `acp.rs` is for every harness that speaks the Agent Client Protocol, `claude.rs` for Claude Code. The rest of bobs only knows what's
//! in this file. A harness that speaks neither gets a file of its own here, with a function like the other two.

mod acp;
mod claude;
pub mod program;
mod stuck;

use crate::agents::{Agent, Kind};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How often a card says that something is still going on.
pub const EVERY: Duration = Duration::from_secs(60);
/// A harness that gives no sign of life for this long has died, or waits for something that won't come.
const SILENT: Duration = Duration::from_secs(60 * 60);
/// Whether an agent has given no sign of life for too long, after `quiet`. The lead can be waiting for the others, so they count too.
fn is_dead(agent: &Agent, quiet: Duration) -> bool {
    quiet > SILENT && (!agent.is_lead() || crate::paths::desk().last_news(&agent.name) > SILENT)
}

/// How an error starts when the conversation it should go on with doesn't exist any more. Nothing was done then.
pub const GONE: &str = "that conversation is gone";

/// A prompt for an agent.
pub struct Ask<'a> {
    pub agent: &'static Agent,
    /// Where it works.
    pub folder: &'a Path,
    /// Other folders that it needs, for harnesses that keep an agent in its own.
    pub around: &'a [PathBuf],
    /// The conversation to go on with, or "" for a new one.
    pub session: &'a str,
    /// What it should always know here. It comes before the first prompt, or with every one if the harness doesn't keep it.
    pub standing: &'a str,
    pub prompt: &'a str,
}

/// What an agent does, as it happens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Heard<'a> {
    /// The conversation it's in. This comes first.
    Session(&'a str),
    /// The model the harness says it's running.
    Model(&'a str),
    Thinking,
    /// Thinking text as it arrives, when the harness provides it.
    Thought(&'a str),
    Writing,
    /// Something it wrote, once that's whole.
    Said(&'a str),
    /// It uses a tool: a command with `$ ` before it, or what the harness calls it.
    Step(&'a str),
    /// What came out of that.
    Output(&'a str),
    /// How much of what it can hold is used.
    Context(u64, u64),
}

/// What you want from an agent that's working.
pub enum Wish {
    Stop,
    Tell(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Permit {
    Yes,
    No,
    /// You stopped it instead of answering.
    Stop,
}

/// Whoever started the agent.
pub trait Ear {
    fn hear(&mut self, what: Heard);
    /// Asked about every second.
    fn wish(&mut self) -> Option<Wish>;
    /// The harness asks if this may be done. The agent waits for the answer.
    fn may(&mut self, what: &str) -> Permit;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum End {
    /// It has nothing more to say.
    Done,
    /// You stopped it.
    Stopped,
    /// It was interrupted to be told this, because its harness takes no messages in the middle.
    Told(String),
    /// It went in circles, or gave no sign of life.
    Stuck(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Turn {
    /// The last thing it said, after its last step.
    pub said: String,
    /// It used tools.
    pub worked: bool,
    /// How many tokens it wrote, if the harness says.
    pub wrote: u64,
    pub end: End,
}

/// One prompt, until the agent is done with it.
pub fn turn(ask: &Ask, ear: &mut dyn Ear) -> Result<Turn, String> {
    match ask.agent.kind {
        Kind::Acp => acp::turn(ask, ear),
        Kind::Claude => claude::turn(ask, ear),
    }
}

/// One selectable value and its display label reported by a harness.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    pub value: String,
    pub name: String,
}

/// Model and effort choices offered by a harness.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Choices {
    pub models: Vec<Choice>,
    pub efforts: Vec<Choice>,
    /// Resolved model behind the harness's default entry, if reported.
    pub default_model: Option<String>,
    /// Full value matching `agent.model`, if set and found in `models`.
    pub current_model: Option<String>,
    /// Full value matching `agent.effort`, if set and found in `efforts`.
    pub current_effort: Option<String>,
    /// Set when selecting the configured model failed, so efforts may not match it.
    pub model_error: Option<String>,
}

/// Whether an agent's harness is there and has what the settings ask for. Says what it found.
pub fn check(agent: &'static Agent) -> Result<String, String> {
    match agent.kind {
        Kind::Acp => acp::check(agent),
        Kind::Claude => claude::check(),
    }
}

/// Ask an agent's harness for its selectable models and effort levels without sending a prompt.
pub fn choices(agent: &Agent) -> Result<Choices, String> {
    match agent.kind {
        Kind::Acp => acp::choices_of(agent),
        Kind::Claude => claude::choices(agent),
    }
}
