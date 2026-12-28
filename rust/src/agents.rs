//! The team: who's in it, and the harness that each one runs in. All of it comes from `agents` in the settings.
//!
//! A harness is the program that runs a model: it gives it tools, runs its commands and keeps its conversation. bobs has none of its
//! own. It starts the agent's harness, passes on what you or the lead wrote, and shows what it does.

use crate::paths::places;
use crate::settings::{Settings, texts};
use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Any program that speaks the Agent Client Protocol (agentclientprotocol.com).
    Acp,
    /// Claude Code, through `claude -p`.
    Claude,
}

/// What happens when a harness asks if something may be done.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Approve {
    /// You're asked in the agent's chat.
    Ask,
    Yes,
    No,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Agent {
    /// In small letters. It's also the name of its folder.
    pub name: String,
    pub kind: Kind,
    /// The program that speaks ACP, with what it's given.
    pub command: Vec<String>,
    /// As its harness calls it, or the end of that. Empty: what's set in the harness.
    pub model: String,
    /// How much it thinks. Empty: what's set in the harness.
    pub effort: String,
    /// How freely it works without asking. Each harness has names of its own for this.
    pub mode: String,
    pub approve: Approve,
    /// What Claude Code may use without asking.
    pub tools: String,
    /// What it should know about itself.
    pub about: String,
    /// Files that it gets with every job.
    pub notes: Vec<String>,
    /// Default display name of the harness (not overwritten by `label`).
    pub harness: String,
    /// Fallback card text shown when no model is set.
    pub label: String,
    /// What it's for: on its card, and in the team list that every agent gets.
    pub role: String,
    /// It runs on this computer's own model server.
    pub local: bool,
}

const CLAUDE_TOOLS: &str = "Bash,Read,Edit,Write,Glob,Grep,WebSearch,WebFetch";

impl Agent {
    fn new(name: &str, kind: Kind) -> Self {
        Agent {
            name: name.into(),
            kind,
            command: Vec::new(),
            model: String::new(),
            effort: String::new(),
            mode: String::new(),
            approve: Approve::Ask,
            tools: CLAUDE_TOOLS.into(),
            about: String::new(),
            notes: Vec::new(),
            harness: String::new(),
            label: String::new(),
            role: String::new(),
            local: false,
        }
    }

    /// An entry of `agents`.
    pub fn from(entry: &Value) -> Result<Self, String> {
        let all = entry.as_object().ok_or("an agent has to be { \"name\": ..., \"harness\": ... }")?;
        let text = |key: &str| match all.get(key) {
            None => Ok(String::new()),
            Some(value) => value.as_str().map(str::to_string).ok_or(format!("an agent's {key} has to be text")),
        };
        let name = check_name(&text("name")?)?;
        let wrong = |what: String| format!("{name}: {what}");
        let harness = text("harness")?;
        let profile = text("profile")?;
        let words = |line: &[&str]| line.iter().map(|w| w.to_string()).collect::<Vec<_>>();
        let (kind, command, mode, label) = match harness.as_str() {
            "claude" => (Kind::Claude, Vec::new(), "", "Claude Code"),
            // It decides itself what's dangerous and asks about that, so it needn't ask about every file.
            "hermes" if profile.is_empty() => (Kind::Acp, words(&["hermes", "acp"]), "dont_ask", "Hermes"),
            "hermes" => (Kind::Acp, words(&["hermes", "-p", &profile, "acp"]), "dont_ask", "Hermes"),
            "agy" => (Kind::Acp, words(&["agy", "acp", "--sandbox"]), "auto", "Antigravity"),
            "acp" => (Kind::Acp, Vec::new(), "", "an ACP agent"),
            "" => return Err(wrong("it needs a harness: hermes, agy, claude or acp".into())),
            other => return Err(wrong(format!("there's no harness called {other}. Use hermes, agy, claude, or acp with a command"))),
        };
        let mut agent = Agent { command, mode: mode.into(), harness: label.into(), label: label.into(), ..Agent::new(&name, kind) };
        for (key, value) in all {
            match key.as_str() {
                "name" | "harness" => {}
                "profile" if harness == "hermes" => {}
                "command" if kind == Kind::Acp => agent.command = texts(key, value).map_err(wrong)?,
                "model" => agent.model = text(key)?,
                "effort" => agent.effort = text(key)?,
                "mode" => agent.mode = text(key)?,
                "tools" if kind == Kind::Claude => agent.tools = text(key)?,
                "about" => agent.about = text(key)?,
                "label" => agent.label = text(key)?,
                "role" => agent.role = text(key)?,
                "notes" => agent.notes = texts(key, value).map_err(wrong)?,
                "local" => agent.local = value.as_bool().ok_or_else(|| wrong("local has to be true or false".into()))?,
                "approve" => {
                    agent.approve = match text(key)?.as_str() {
                        "ask" => Approve::Ask,
                        "yes" => Approve::Yes,
                        "no" => Approve::No,
                        _ => return Err(wrong("approve has to be ask, yes or no".into())),
                    }
                }
                other => return Err(wrong(format!("there's no {other} for an agent with the harness {harness}"))),
            }
        }
        if kind == Kind::Acp && agent.command.is_empty() {
            return Err(wrong("the harness acp needs a command, such as [\"my-agent\", \"acp\"]".into()));
        }
        Ok(agent)
    }

    /// Its name as people write it.
    pub fn title(&self) -> String {
        let mut letters = self.name.chars();
        letters.next().map_or(String::new(), |c| c.to_uppercase().chain(letters).collect())
    }

    /// What the card shows for `model` as reported by the harness.
    pub fn runs_on(&self, model: &str) -> String {
        let model = model.strip_prefix("custom:").and_then(|rest| rest.split_once(':')).map_or(model, |(_, m)| m);
        let mut text = format!("{model} in {}", self.harness);
        if !self.effort.is_empty() {
            text += &format!(", effort {}", self.effort);
        }
        if self.local {
            text += ", local";
        }
        text
    }

    /// What the card, `bobs --once`, and `team()` show: live `.model` file, else `runs_on(model)` from settings, else `label`.
    pub fn shown_model(&self, live: Option<&str>) -> String {
        if let Some(model) = live.filter(|m| !m.is_empty()) {
            model.to_string()
        } else if !self.model.is_empty() {
            self.runs_on(&self.model)
        } else {
            self.label.clone()
        }
    }

    pub fn is_lead(&self) -> bool {
        lead().is_some_and(|l| l.name == self.name)
    }
}

/// Validates an agent name using the same rules as `agents` in `settings.json` and `desk::name()`.
pub(crate) fn check_name(text: &str) -> Result<String, String> {
    let name = crate::desk::name(text).map_err(|e| format!("an agent needs a name: {e}"))?;
    if RESERVED.contains(&name.as_str()) {
        return Err(format!("an agent can't be called {name}, because bobs uses that word itself"));
    }
    Ok(name)
}

/// Words that `bobs <word>` or the board already use.
const RESERVED: [&str; 17] = [
    "group", "you", "all", "send", "take", "clear", "stat", "review", "notes", "watch", "doctor", "service", "where", "help", "watcher",
    "bobs", "none",
];

fn settings() -> &'static Settings {
    &places().settings
}

pub fn all() -> &'static [Agent] {
    &settings().agents
}

pub fn named(name: &str) -> Option<&'static Agent> {
    all().iter().find(|a| a.name == name)
}

pub fn lead() -> Option<&'static Agent> {
    let s = settings();
    if s.lead.is_empty() { s.agents.first() } else { named(&s.lead).or_else(|| s.agents.first()) }
}

/// Everyone but the lead.
pub fn helpers() -> impl Iterator<Item = &'static Agent> {
    all().iter().filter(|a| !a.is_lead())
}

pub fn reviewer() -> Option<&'static Agent> {
    named(&settings().reviewer)
}

/// `Alpha, Beta and Gamma`
pub fn names(of: impl Iterator<Item = &'static Agent>) -> String {
    let mut all: Vec<String> = of.map(Agent::title).collect();
    match all.pop() {
        Some(last) if all.is_empty() => last,
        Some(last) => format!("{} and {last}", all.join(", ")),
        None => String::new(),
    }
}

/// Who's in the team and what each one is for, a line each.
pub fn team() -> String {
    let line = |a: &Agent| {
        let lead = if a.is_lead() { " (the lead)" } else { "" };
        let role = if a.role.is_empty() { String::new() } else { format!(": {}", a.role) };
        let model = a.shown_model(crate::paths::desk().model(&a.name).as_deref());
        format!("- {}{lead}{role}. Runs on {model}.", a.title())
    };
    all().iter().map(line).collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_harness_brings_its_command() {
        let qwen = Agent::from(&json!({"name": "Qwen", "harness": "hermes", "profile": "qwen", "model": "m"})).unwrap();
        assert_eq!((qwen.name.as_str(), qwen.title().as_str(), qwen.model.as_str()), ("qwen", "Qwen", "m"));
        assert_eq!((qwen.command.join(" ").as_str(), qwen.mode.as_str()), ("hermes -p qwen acp", "dont_ask"));
        let agy = Agent::from(&json!({"name": "antigravity", "harness": "agy", "effort": "high", "approve": "no"})).unwrap();
        assert_eq!((agy.command.join(" ").as_str(), agy.approve), ("agy acp --sandbox", Approve::No));
        let own = Agent::from(&json!({"name": "kim", "harness": "acp", "command": ["kim-cli", "--acp"]})).unwrap();
        assert_eq!((own.command.join(" ").as_str(), own.approve), ("kim-cli --acp", Approve::Ask));
    }

    #[test]
    fn runs_on_and_shown_model_follow_settings_and_live_order() {
        let local = Agent::from(&json!({
            "name": "qwen",
            "harness": "hermes",
            "label": "Old Label",
            "model": "custom:local-srv:demo-model-a:q4",
            "local": true
        }))
        .unwrap();
        assert_eq!(local.harness, "Hermes");
        assert_eq!(local.runs_on("custom:local-srv:demo-model-a:q4"), "demo-model-a:q4 in Hermes, local");
        assert_eq!(local.runs_on("own:model-x"), "own:model-x in Hermes, local");
        assert_eq!(local.shown_model(Some("live text")), "live text");
        assert_eq!(local.shown_model(None), "demo-model-a:q4 in Hermes, local");

        let with_effort = Agent::from(&json!({"name": "antigravity", "harness": "agy", "effort": "high", "label": "Fallback"})).unwrap();
        assert_eq!(with_effort.runs_on("demo-model-2"), "demo-model-2 in Antigravity, effort high");
        assert_eq!(with_effort.shown_model(None), "Fallback");
        assert_eq!(with_effort.shown_model(Some("")), "Fallback");

        let claude = Agent::from(&json!({"name": "claude", "harness": "claude", "model": "claude-test-1"})).unwrap();
        assert_eq!(claude.runs_on("claude-test-1"), "claude-test-1 in Claude Code");
        let acp = Agent::from(&json!({"name": "kim", "harness": "acp", "command": ["kim-acp"]})).unwrap();
        assert_eq!(acp.runs_on("kim-1"), "kim-1 in an ACP agent");
    }

    #[test]
    fn a_wrong_entry_says_what_is_wrong() {
        for (entry, why) in [
            (json!({"harness": "agy"}), "needs a name"),
            (json!({"name": "x"}), "needs a harness"),
            (json!({"name": "x", "harness": "bash"}), "no harness called bash"),
            (json!({"name": "x", "harness": "acp"}), "needs a command"),
            (json!({"name": "watch", "harness": "agy"}), "bobs uses that word"),
            (json!({"name": "bobs", "harness": "agy"}), "bobs uses that word"),
            (json!({"name": "doctor", "harness": "agy"}), "bobs uses that word"),
            (json!({"name": "service", "harness": "agy"}), "bobs uses that word"),
            (json!({"name": "x", "harness": "agy", "profile": "y"}), "there's no profile"),
            (json!({"name": "x", "harness": "agy", "tools": "y"}), "there's no tools"),
            (json!({"name": "x", "harness": "agy", "approve": "maybe"}), "ask, yes or no"),
            (json!("x"), "has to be {"),
        ] {
            let said = Agent::from(&entry).unwrap_err();
            assert!(said.contains(why), "{said}");
        }
    }
}
