//! The agents themselves: [`NativeLoop`] for models that only answer, which are a server or [`OpenRouter`], [`Claude`],
//! [`Codex`] and [`Antigravity`] for the command-line agents that are signed in to the owner's account, and [`Acp`] for any other
//! agent that speaks the Agent Client Protocol.

mod acp;
mod antigravity;
mod claude;
mod codex;
mod history;
mod models;
mod native;
mod openrouter;
mod program;
mod tools;
mod utf8;
mod watch;

pub use acp::{Acp, program_at};
pub use antigravity::Antigravity;
pub use claude::Claude;
pub use codex::Codex;
pub use models::models;
pub use native::{NativeLoop, Settings};
pub use openrouter::{OpenRouter, key_file};
pub use program::{end_leftovers, find};

use bobs_models::Message;
use bobs_proto::{EndState, What};
use std::path::PathBuf;

/// What an agent needs from whoever runs it.
pub trait Host: Sync {
    fn event(&self, what: What);
    /// Messages from the owner that arrived since the last call.
    fn messages(&self) -> Vec<String>;
    /// Keep the conversation, so it can go on later from exactly here.
    fn save(&self, _conversation: &[Message]) {}
    /// Keep the name of a session that the agent itself remembers.
    fn session(&self, _id: &str) {}
}

/// Something for an agent to do.
#[derive(Clone, Debug, Default)]
pub struct Turn {
    /// Who it is and what its place is.
    pub about: String,
    pub ask: String,
    /// What no other run has, to find what's left of this one if the daemon is killed.
    pub mark: String,
    /// It may change the project. Without this it can only look.
    pub changes: bool,
    /// It only has to talk, so it gets no tools, unless that can't be kept from it.
    pub talks: bool,
    /// The skills that everyone shares. No agent may change them.
    pub skills: Option<PathBuf>,
    /// Where it can put a new skill, if it may make one.
    pub new_skills: Option<PathBuf>,
}

/// What each agent is told about working for its owner.
impl Turn {
    /// What it's told about itself. The rules about work would only confuse one that just talks.
    fn told(&self) -> String {
        if self.talks { format!("{CARE}\n\n{}", self.about) } else { format!("{}\n\n{RULES}\n{CARE}", self.about) }
    }
}

const RULES: &str = "Answer questions directly. When there's work to do, do all of it without stopping to ask, and check your own work before you \
finish. When you're done, reply with a short report of what you did and what's still open.\n\
If you truly can't go on without an answer from your owner, end with a reply that starts with BLOCKED: and says exactly what you need.";
const CARE: &str = "Never invent facts, results or sources. Say what you didn't check. Don't send anything to other people, publish anything or spend money.";

/// How a run ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct End {
    pub state: EndState,
    pub text: String,
}

impl End {
    fn new(state: EndState, text: impl Into<String>) -> Self {
        End { state, text: text.into() }
    }

    /// The end that a last answer means.
    fn answer(text: impl Into<String>) -> Self {
        let text = text.into();
        let blocked = text.trim_start_matches(['*', '#', ' ', '\n']).get(..7).is_some_and(|t| t.eq_ignore_ascii_case("blocked"));
        End::new(if blocked { EndState::Blocked } else { EndState::Done }, text)
    }
}
