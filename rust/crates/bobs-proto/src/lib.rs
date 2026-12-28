//! Shared types: ids, events and commands. No I/O.
//!
//! Everything an agent does is an [`Event`]. The daemon stores and broadcasts them; chats, the activity window and job
//! status are all views of that stream. Clients talk to the daemon with one [`Request`] per connection, as a line of
//! JSON, and read [`Reply`] lines back.

mod jobs;
mod memory;
mod roles;
mod secret;
mod setup;
mod stop;
mod text;

pub use jobs::{Job, JobId, JobState, Step, StepKind, StepState};
pub use memory::{MemoryChange, MemoryEntry, MemoryKind};
pub use roles::{Role, Seat};
pub use secret::has_secret;
pub use serde;
pub use serde_json as json;
pub use setup::{SetUp, split_setup};
pub use stop::{Hook, Stop};
pub use text::printable;

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Goes up when a client and a daemon can no longer understand each other. `Status` with its `protocol`, `build` and
/// `running`, and `Shutdown`, have to stay as they are, because that's how a new version replaces an old one.
///
/// 10: a card without `max_tokens` has no limit on its answers. Before, that meant 8,000, and an older daemon writes it down.
/// 11: a card can be [`CardKind::OpenRouter`].
/// 12: there's a guide, who has a chat of its own.
/// 13: a card can be [`CardKind::Acp`].
pub const PROTOCOL: u32 = 13;

/// The chat with all cards of a project at once. No card can have this name.
pub const EVERYONE: &str = "everyone";

/// The chat with the guide, who sets projects up with the owner. It's asked for like a project, but isn't one, and no
/// project can have this name.
pub const GUIDE: &str = "@guide";

/// 1-32 lowercase letters, digits, `-` or `_`, starting with a letter. Safe as a file name.
pub fn valid_name(name: &str) -> bool {
    name.len() <= 32
        && name.starts_with(|c: char| c.is_ascii_lowercase())
        && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

/// One run of an agent. Numbers count up within a project.
pub type RunId = u64;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Event {
    /// Counts up within a project, so a client can ask for "everything after this one".
    pub seq: u64,
    /// Milliseconds since 1970.
    pub time: u64,
    pub run: RunId,
    pub agent: String,
    /// It belongs to the Everyone chat instead of the agent's own.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub everyone: bool,
    /// It belongs to a job, and to no chat.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job: Option<JobId>,
    #[serde(flatten)]
    pub what: What,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum What {
    /// What the owner asked. The first one starts a run; later ones arrive while it works.
    Asked {
        text: String,
        /// The same message went to several cards, and this isn't the first of them.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        repeat: bool,
        /// Another agent said this and not the owner: the lead handing out work, or the report on it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<String>,
    },
    /// A piece of the agent's answer.
    Text {
        text: String,
    },
    /// A piece of its thinking. Shown live and never stored.
    Thinking {
        text: String,
    },
    ToolStarted {
        call: String,
        name: String,
        detail: String,
    },
    ToolOutput {
        call: String,
        text: String,
    },
    ToolEnded {
        call: String,
        ok: bool,
    },
    /// One answer from the model is complete.
    Usage {
        prompt: u64,
        completion: u64,
        millis: u64,
    },
    /// Something the owner should know that isn't from the agent, such as a retry.
    Note {
        text: String,
    },
    Ended {
        state: EndState,
        text: String,
    },
    /// The guide has set this project up, so there's something to open.
    Opened {
        project: String,
    },
    /// The owner cleared this chat. It isn't part of a run, and what came before stays in the file.
    Cleared,
}

impl What {
    pub fn is_stored(&self) -> bool {
        !matches!(self, What::Thinking { .. })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EndState {
    Done,
    /// It needs an answer from the owner.
    Blocked,
    Stopped,
    Error,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Project {
    pub name: String,
    pub folder: String,
    /// Cards that are switched off here.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub off: Vec<String>,
    /// What each card does here. [`Project::seat`] knows what holds for a card that isn't listed.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub seats: BTreeMap<String, Seat>,
    /// Skills that agents are told about here: only the ones you chose. [`Project::uses`] also knows about new ones.
    #[serde(default)]
    pub skills: Vec<String>,
    /// Skills that you switched off here. It matters for one that was made here and waits for you, which is on otherwise.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skills_off: Vec<String>,
}

/// One agent on the board.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Card {
    pub name: String,
    /// It leads in projects where nobody was given that role.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub lead: bool,
    #[serde(flatten)]
    pub kind: CardKind,
}

/// What a card runs on. Only [`CardKind::ModelServer`] holds anything that could ever be shared with other people:
/// agents on a subscription get kinds of their own, with nothing to share in them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CardKind {
    /// A model on the owner's own hardware. Its commands always run in the sandbox.
    ModelServer(ModelServer),
    /// Claude Code, on the owner's own plan and with the owner's permissions.
    ClaudeCode(Subscription),
    /// Codex, on the owner's own plan. It works in its own sandbox.
    Codex(Subscription),
    /// Google's Antigravity CLI, on the owner's own plan. It works in its own sandbox.
    Antigravity(Subscription),
    /// A model at OpenRouter, paid from the owner's credits. Its commands always run in the sandbox. Boxed, as it has more settings
    /// than the others.
    OpenRouter(Box<OpenRouter>),
    /// Any other agent that speaks the Agent Client Protocol. It works the way the owner set it up, not in our sandbox.
    Acp(Acp),
}

impl Card {
    /// What it runs on, for people.
    pub fn runs_on(&self) -> String {
        let with = |name: &str, s: &Subscription| s.model.as_ref().map_or(name.into(), |m| format!("{name}, {m}"));
        match &self.kind {
            CardKind::ModelServer(s) => s.model.clone(),
            CardKind::ClaudeCode(s) => with("Claude Code", s),
            CardKind::Codex(s) => with("Codex", s),
            CardKind::Antigravity(s) => with("Antigravity", s),
            // Whoever lets providers keep the work should see that wherever the card shows up.
            CardKind::OpenRouter(s) => format!("OpenRouter, {}{}", s.model, s.data.about()),
            CardKind::Acp(s) => s.model.as_ref().map_or(s.program().into(), |m| format!("{}, {m}", s.program())),
        }
    }
}

impl CardKind {
    /// The same card on another model. Everything else that the owner set stays, as far as it fits.
    pub fn with_model(&self, offer: &ModelOffer) -> Result<Self, String> {
        let own = |s: &Subscription| Subscription { model: offer.model.clone(), program: s.program.clone() };
        Ok(match self {
            CardKind::ClaudeCode(s) => CardKind::ClaudeCode(own(s)),
            CardKind::Codex(s) => CardKind::Codex(own(s)),
            CardKind::Antigravity(s) => CardKind::Antigravity(own(s)),
            CardKind::Acp(s) => CardKind::Acp(Acp { model: offer.model.clone(), ..s.clone() }),
            // What another model can take is filled in again, as for a new card.
            CardKind::OpenRouter(s) => {
                let context = offer.context.unwrap_or(0);
                // As long as the context isn't known, a limit can't be fitted to it.
                let fit = |most: u64| if context == 0 { most } else { most.min(context / 2) };
                CardKind::OpenRouter(Box::new(OpenRouter {
                    model: offer.model.clone().ok_or("say which model")?,
                    context,
                    vision: false,
                    max_tokens: s.max_tokens.map(fit),
                    ..(**s).clone()
                }))
            }
            CardKind::ModelServer(old) => {
                let url = offer.url.as_deref().unwrap_or(&old.url);
                let model = offer.model.clone().ok_or("say which model")?;
                let mut new = ModelServer::choose(url, &[Offered { model, context: offer.context }], None, None)?;
                new.max_tokens = old.max_tokens.map(|most| most.min(new.context / 2));
                // Another model may not be able to look at images.
                new.vision = old.vision && old.model == new.model && old.is_at(url);
                CardKind::ModelServer(new)
            }
        })
    }
}

/// A command-line agent that's signed in to the owner's account.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Subscription {
    /// Without one, the agent's own default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Where the program is, if it isn't in one of the usual places.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub program: Option<String>,
}

/// An agent that's started with a command, and talked to over the Agent Client Protocol.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Acp {
    /// The program and what it's given, such as `["goose", "acp"]`.
    pub command: Vec<String>,
    /// One of those that the agent offers. Without one, what it's set to itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// How freely it works, by the agent's own name for that. Without one, what it's set to itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    /// The same for when it may only look.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub look_mode: Option<String>,
}

impl Acp {
    /// The name of its program, for people.
    pub fn program(&self) -> &str {
        self.command.first().and_then(|c| c.rsplit('/').next()).unwrap_or_default()
    }
}

/// A model at OpenRouter. The key isn't in here: it's the owner's, and it's kept apart from the cards.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct OpenRouter {
    /// Its name there, such as `deepseek/deepseek-v4.1-flash-1214`.
    pub model: String,
    /// Tokens it can take. Without it, what OpenRouter says is filled in when the card is added.
    #[serde(default)]
    pub context: u64,
    #[serde(default)]
    pub vision: bool,
    /// The longest single answer, as for a [`ModelServer`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u64>,
    /// What providers may do with the work.
    #[serde(default, skip_serializing_if = "Data::is_default")]
    pub data: Data,
    /// The only providers that may run it, by OpenRouter's names. Without any, all that `data` allows.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub providers: Vec<String>,
    /// How hard it thinks, such as `high`. Without it, the model's own default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// Where `curl` is, if it isn't in one of the usual places.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub program: Option<String>,
}

/// What a provider at OpenRouter may do with the work it gets. Each one allows what the ones before it do.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Data {
    /// Only providers get it that OpenRouter counts as keeping nothing.
    #[default]
    KeepNothing,
    /// They may keep it, but not train on it.
    MayKeep,
    MayTrain,
}

impl Data {
    /// By the name of its option, without the dashes.
    pub fn parse(option: &str) -> Option<Self> {
        match option {
            "keep-nothing" => Some(Data::KeepNothing),
            "may-keep" => Some(Data::MayKeep),
            "may-train" => Some(Data::MayTrain),
            _ => None,
        }
    }

    /// For people, after the name of the model. The default needs no words.
    pub fn about(self) -> &'static str {
        match self {
            Data::KeepNothing => "",
            Data::MayKeep => " (may keep your work)",
            Data::MayTrain => " (may keep your work and train on it)",
        }
    }

    fn is_default(&self) -> bool {
        *self == Data::default()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ModelServer {
    /// Ends in `/v1`.
    pub url: String,
    pub model: String,
    /// Tokens the server loaded the model with.
    pub context: u64,
    #[serde(default)]
    pub vision: bool,
    /// The longest single answer. Without a limit, bobs watches for answers that only repeat themselves.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u64>,
}

impl ModelServer {
    /// Whether that's the address of this server.
    pub fn is_at(&self, url: &str) -> bool {
        let plain = |url: &str| url.trim_end_matches('/').replace("//localhost", "//127.0.0.1");
        plain(&self.url) == plain(url)
    }

    /// Settings for one of the models a server has. With only one, it doesn't need naming.
    pub fn choose(url: &str, models: &[Offered], model: Option<&str>, context: Option<u64>) -> Result<Self, String> {
        let names = || models.iter().map(|m| m.model.as_str()).collect::<Vec<_>>().join(", ");
        let found = match (model, models) {
            (Some(name), all) => all.iter().find(|m| m.model == name).ok_or(format!("the server only has: {}", names()))?,
            (None, [only]) => only,
            (None, []) => return Err("the server has no model loaded".into()),
            (None, _) => return Err(format!("say which model: {}", names())),
        };
        let context = context.or(found.context).ok_or("the server doesn't say how much context the model has, so you have to")?;
        Ok(ModelServer { url: url.into(), model: found.model.clone(), context, vision: false, max_tokens: None })
    }

    pub fn short_name(&self) -> String {
        short_name(&self.model)
    }
}

/// A name for a model's card: `qwen` for `Qwen/qwen3.5-122b`.
pub fn short_name(model: &str) -> String {
    let last = model.rsplit('/').next().unwrap_or_default().to_lowercase();
    let name: String = last.chars().skip_while(|c| !c.is_ascii_lowercase()).take_while(char::is_ascii_lowercase).take(32).collect();
    if name.is_empty() { "model".into() } else { name }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum Request {
    Status,
    /// Answers with an `Overview`, and another one whenever it changes if `follow`.
    Overview {
        #[serde(default)]
        follow: bool,
    },
    AddProject {
        project: Project,
        /// Make the folder if it isn't there.
        #[serde(default)]
        create: bool,
    },
    /// Forget a project. Its folder and its history stay where they are.
    RemoveProject {
        project: String,
    },
    AddCard {
        card: Card,
    },
    /// Have a card run on something else of the same kind, such as another model. Its chats and roles stay.
    ChangeCard {
        card: String,
        kind: CardKind,
    },
    /// Which models a card could have.
    CardModels {
        card: String,
    },
    RemoveCard {
        card: String,
    },
    /// Say what a card does in one project. A new lead takes that role from the old one.
    SetSeat {
        project: String,
        card: String,
        seat: Seat,
    },
    /// Switch a card on or off in one project.
    SwitchCard {
        project: String,
        card: String,
        on: bool,
    },
    /// Which models a server has.
    Models {
        url: String,
    },
    /// Which agents and models this computer has that a card could run on.
    Discover,
    /// Look at the shared skills folder again. The overview has what's there.
    Skills,
    /// All of a skill: a waiting one by its id, an approved one by its name.
    Skill {
        id: String,
    },
    /// Skills that could be added: the installed ones, or those in a folder or at a git address.
    OfferSkills {
        #[serde(default)]
        place: Option<String>,
    },
    /// Have the skill in a folder wait for approval.
    AddSkill {
        path: String,
    },
    /// Share a waiting skill with all agents. Only the owner can.
    ApproveSkill {
        id: String,
        version: u64,
    },
    RejectSkill {
        id: String,
    },
    RemoveSkill {
        name: String,
    },
    /// Whether agents hear about these skills in this project.
    SwitchSkills {
        project: String,
        names: Vec<String>,
        on: bool,
    },
    /// Where the shared skills folder is, or put it somewhere else.
    SkillFolder {
        #[serde(default)]
        folder: Option<String>,
    },
    /// Send a message to a card, or to all of them with [`EVERYONE`]. Answers `Started`, then the runs' events if `follow`.
    Send {
        project: String,
        card: String,
        text: String,
        #[serde(default)]
        fresh: bool,
        #[serde(default)]
        follow: bool,
    },
    /// Tell the guide what you want to work on, or what should change. Answers like `Send`, in the chat [`GUIDE`].
    Guide {
        text: String,
        /// Where the owner is, if that could become a project.
        #[serde(default)]
        folder: Option<String>,
        #[serde(default)]
        follow: bool,
    },
    /// Whether the board starts with the guide, or with only the list of projects.
    Guided {
        on: bool,
    },
    /// Events after `after`, stored ones first, then live; without it only new ones. `recent` asks for the latest so
    /// many instead. Ends with the run if one is named.
    Watch {
        project: String,
        #[serde(default)]
        run: Option<RunId>,
        #[serde(default)]
        after: Option<u64>,
        #[serde(default)]
        recent: Option<usize>,
    },
    /// Stop one card, with [`EVERYONE`] what works for that chat, or without a card everything in the project.
    Stop {
        project: String,
        #[serde(default)]
        card: Option<String>,
    },
    /// Have the lead plan this, and the cards do it.
    StartJob {
        project: String,
        text: String,
    },
    /// All of a job.
    Job {
        project: String,
        job: JobId,
    },
    /// Go on with a job that stopped, failed or asked something.
    ResumeJob {
        project: String,
        job: JobId,
        #[serde(default)]
        answer: String,
    },
    StopJob {
        project: String,
        job: JobId,
    },
    /// What the project's agents know, after this change if there is one.
    Memory {
        project: String,
        #[serde(default)]
        change: Option<MemoryChange>,
    },
    /// Start a chat over. The old messages stay in the project's event file.
    Clear {
        project: String,
        card: String,
    },
    Shutdown,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "is", rename_all = "snake_case")]
pub enum Reply {
    Ok,
    Error {
        message: String,
    },
    Status {
        protocol: u32,
        version: String,
        /// Changes with every build, so a client can tell that the daemon is an old one.
        build: String,
        running: Vec<Running>,
    },
    Overview(Overview),
    Models {
        models: Vec<Offered>,
    },
    Found {
        found: Vec<Found>,
    },
    CardModels {
        offers: Vec<ModelOffer>,
    },
    Skill {
        skill: SkillInfo,
        files: Vec<SkillFile>,
    },
    SkillOffers {
        offers: Vec<SkillOffer>,
    },
    /// It waits under this id, or None if the same one is shared already.
    SkillAdded {
        id: Option<String>,
    },
    SkillFolder {
        folder: String,
    },
    Started {
        runs: Vec<Started>,
    },
    Job {
        job: Job,
    },
    Memory {
        entries: Vec<MemoryEntry>,
    },
    Event {
        event: Event,
    },
    /// Nothing happened for a while; the connection is fine.
    Alive,
}

/// A model that a card could have.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ModelOffer {
    /// What to ask for. None is a command-line agent's own default.
    pub model: Option<String>,
    /// What people call it.
    pub name: String,
    pub about: String,
    /// The server that has it, and how much context it has there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<u64>,
}

impl Offered {
    /// The same for a card that's there already.
    pub fn at(self, url: &str) -> ModelOffer {
        ModelOffer { name: self.model.clone(), model: Some(self.model), about: String::new(), url: Some(url.into()), context: self.context }
    }
}

/// Something on this computer that a card could run on.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "what", rename_all = "snake_case")]
pub enum Found {
    ClaudeCode,
    Codex,
    Antigravity,
    Model {
        url: String,
        #[serde(flatten)]
        offered: Offered,
    },
}

/// A skill that agents can use, or that waits for the owner's approval.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SkillInfo {
    pub name: String,
    pub description: String,
    pub licence: Option<String>,
    /// Its id while it waits. None once it's approved.
    pub waiting: Option<String>,
    /// Who made it or where it came from, while it waits.
    pub from: String,
    /// Where it was made. It works there already.
    pub project: Option<String>,
    /// There's an approved one with this name, which this would replace.
    pub changes: bool,
    pub files: usize,
    pub scripts: usize,
    pub warnings: Vec<String>,
    /// Tells one content from another.
    pub version: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SkillFile {
    pub path: String,
    pub script: bool,
    /// Each with `+` if it's new, `-` if it goes, or a space.
    pub lines: Vec<(char, String)>,
}

/// A skill that could be added.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SkillOffer {
    pub path: String,
    pub name: String,
    pub description: String,
    pub licence: Option<String>,
    pub scripts: usize,
    /// Its licence seems to forbid passing on copies.
    pub limited: bool,
    /// The very same one is shared already.
    pub have: bool,
    /// Why it can't be added.
    pub problem: Option<String>,
}

/// Everything there is, and what it's doing.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Overview {
    pub projects: Vec<ProjectState>,
    pub cards: Vec<CardState>,
    #[serde(default)]
    pub skills: Vec<SkillInfo>,
    /// The daemon's process. The agents run under it.
    #[serde(default)]
    pub daemon: u32,
    #[serde(default)]
    pub guide: Guide,
}

/// The one who sets projects up with the owner.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Guide {
    /// The board starts with it.
    pub on: bool,
    pub running: Vec<Running>,
    /// What it wants to set up waits for the owner's yes.
    pub asks: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProjectState {
    pub project: Project,
    pub running: Vec<Running>,
    /// Chats where a card waits for the owner's answer.
    pub blocked: Vec<String>,
    /// The latest ones, newest first, without the long texts.
    #[serde(default)]
    pub jobs: Vec<Job>,
    /// When something last happened, in milliseconds since 1970. 0 is never.
    pub last: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CardState {
    pub card: Card,
    /// Whether its model server answers, if it has one and it's been checked.
    pub up: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Running {
    pub project: String,
    pub agent: String,
    pub run: RunId,
    pub everyone: bool,
    #[serde(default)]
    pub job: Option<JobId>,
    /// It may change the project. Only one at a time can.
    pub changes: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Started {
    pub card: String,
    pub run: RunId,
    /// The card was already working, and gets the message as soon as it can.
    pub joined: bool,
}

/// A model that a server has.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Offered {
    pub model: String,
    pub context: Option<u64>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_safe_file_names() {
        for good in ["a", "qwen", "my-app_2"] {
            assert!(valid_name(good), "{good}");
        }
        for bad in ["", "A", "2x", "-x", "a/b", "..", "a.b", "a b", "é", &"a".repeat(33)] {
            assert!(!valid_name(bad), "{bad}");
        }
    }

    #[test]
    fn events_survive_a_round_trip_on_one_line() {
        let all = [
            What::Asked { text: "two\nlines".into(), repeat: false, by: None },
            What::ToolStarted { call: "c1".into(), name: "run_shell".into(), detail: "ls".into() },
            What::Usage { prompt: 1, completion: 2, millis: 3 },
            What::Ended { state: EndState::Blocked, text: "which color?".into() },
        ];
        for what in all {
            let event = Event { seq: 1, time: 2, run: 3, agent: "qwen".into(), everyone: true, job: None, what };
            let line = json::to_string(&event).unwrap();
            assert!(!line.contains('\n'));
            assert_eq!(json::from_str::<Event>(&line).unwrap(), event);
        }
    }

    #[test]
    fn choosing_a_model() {
        let offered = |model: &str, context| Offered { model: model.into(), context };
        let one = [offered("Qwen/Qwen3.5-122b", Some(131_072))];
        let server = ModelServer::choose("http://x/v1", &one, None, None).unwrap();
        assert_eq!((server.context, server.max_tokens, server.short_name().as_str()), (131_072, None, "qwen"));
        assert_eq!(ModelServer::choose("u", &one, None, Some(4000)).unwrap().context, 4000);
        let two = [offered("a", None), offered("b", None)];
        assert!(ModelServer::choose("u", &two, None, None).unwrap_err().contains("a, b"));
        assert!(ModelServer::choose("u", &two, Some("b"), None).unwrap_err().contains("context"));
        assert!(ModelServer::choose("u", &two, Some("c"), None).is_err());
    }

    #[test]
    fn cards_are_readable_json() {
        let text = r#"{"name":"qwen","kind":"model_server","url":"http://127.0.0.1:8001/v1","model":"q","context":131072}"#;
        let card: Card = json::from_str(text).unwrap();
        let CardKind::ModelServer(server) = &card.kind else { panic!("{card:?}") };
        assert_eq!((server.max_tokens, server.vision), (None, false));
        assert_eq!(json::from_str::<Card>(&json::to_string(&card).unwrap()).unwrap(), card);
        let card: Card = json::from_str(r#"{"name":"llama","kind":"open_router","model":"acme/llama-9b"}"#).unwrap();
        assert_eq!(card.runs_on(), "OpenRouter, acme/llama-9b");
        assert_eq!(json::from_str::<Card>(&json::to_string(&card).unwrap()).unwrap(), card);
    }

    #[test]
    fn another_model_for_an_agent_of_your_own_keeps_how_it_works() {
        let text = r#"{"name":"duck","kind":"acp","command":["/opt/goose","acp"],"mode":"auto","look_mode":"plan"}"#;
        let card: Card = json::from_str(text).unwrap();
        assert_eq!((card.runs_on().as_str(), json::from_str::<Card>(&json::to_string(&card).unwrap()).unwrap()), ("goose", card.clone()));
        let kind = card.kind.with_model(&ModelOffer { model: Some("big".into()), ..ModelOffer::default() }).unwrap();
        let CardKind::Acp(new) = &kind else { panic!() };
        assert_eq!((new.command.len(), new.mode.as_deref(), new.look_mode.as_deref()), (2, Some("auto"), Some("plan")));
        assert_eq!(Card { kind, ..card }.runs_on(), "goose, big");
    }

    #[test]
    fn another_model_at_openrouter_keeps_what_the_owner_chose() {
        let providers = vec!["acme/us".to_string()];
        let settings =
            OpenRouter { model: "acme/llama-9b".into(), context: 9_000, vision: true, max_tokens: Some(4_000), ..OpenRouter::default() };
        let old = CardKind::OpenRouter(Box::new(OpenRouter { providers: providers.clone(), effort: Some("high".into()), ..settings }));
        let swap = |context| {
            let offer = ModelOffer { model: Some("acme/tiny".into()), context, ..ModelOffer::default() };
            let CardKind::OpenRouter(new) = old.with_model(&offer).unwrap() else { panic!() };
            new
        };
        let new = swap(None);
        // Who may see the work must never change by itself. What the model can take is open again.
        assert_eq!((new.model.as_str(), new.providers, new.effort.as_deref()), ("acme/tiny", providers, Some("high")));
        assert_eq!((new.context, new.vision, new.max_tokens), (0, false, Some(4_000)));
        let new = swap(Some(6_000));
        assert_eq!((new.context, new.max_tokens), (6_000, Some(3_000)));
        assert!(old.with_model(&ModelOffer::default()).is_err(), "it has no default model");
    }

    #[test]
    fn what_providers_may_do_is_private_unless_the_owner_says_otherwise() {
        let read = |more: &str| {
            let card: Card = json::from_str(&format!(r#"{{"name":"llama","kind":"open_router","model":"acme/llama-9b"{more}}}"#)).unwrap();
            assert_eq!(json::from_str::<Card>(&json::to_string(&card).unwrap()).unwrap(), card);
            card
        };
        assert_eq!(read("").runs_on(), "OpenRouter, acme/llama-9b");
        assert!(!json::to_string(&read("")).unwrap().contains("data"));
        let open = read(r#","data":"may_keep""#);
        assert_eq!(open.runs_on(), "OpenRouter, acme/llama-9b (may keep your work)");
        // Another model doesn't change it, in either direction.
        let offer = ModelOffer { model: Some("acme/tiny".into()), ..ModelOffer::default() };
        for (card, want) in [(open, Data::MayKeep), (read(""), Data::KeepNothing)] {
            assert!(matches!(card.kind.with_model(&offer).unwrap(), CardKind::OpenRouter(s) if s.data == want));
        }
        assert_eq!(["may-train", "may-keep", "keep"].map(Data::parse), [Some(Data::MayTrain), Some(Data::MayKeep), None]);
    }

    #[test]
    fn a_limit_stays_with_its_card_and_none_stays_none() {
        // What the versions before this one wrote.
        let text = r#"{"name":"qwen","kind":"model_server","url":"http://x/v1","model":"q","context":131072,"max_tokens":8000}"#;
        let old: Card = json::from_str(text).unwrap();
        let limit = |kind: &CardKind, context| {
            let offer = ModelOffer { model: Some("other".into()), context: Some(context), ..ModelOffer::default() };
            let CardKind::ModelServer(new) = kind.with_model(&offer).unwrap() else { panic!() };
            new.max_tokens
        };
        assert_eq!((limit(&old.kind, 32_768), limit(&old.kind, 8_192)), (Some(8_000), Some(4_096)));
        let new = ModelServer::choose("http://x/v1", &[Offered { model: "q".into(), context: Some(131_072) }], None, None).unwrap();
        let new = CardKind::ModelServer(new);
        assert_eq!((limit(&new, 32_768), limit(&new, 8_192)), (None, None));
        assert!(!json::to_string(&new).unwrap().contains("max_tokens"));
    }
}
