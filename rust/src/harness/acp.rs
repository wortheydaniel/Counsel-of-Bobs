//! Any harness that speaks the Agent Client Protocol: Hermes (`hermes acp`), Antigravity (`agy acp`) and others.
//!
//! The harness is started for each prompt and reads and writes JSON-RPC, a message per line. It keeps the conversation itself, so the next
//! prompt goes on from there. The protocol: <https://agentclientprotocol.com>.

use super::program::{Line, Program, find};
use super::stuck::{Same, Watch};
use super::{Ask, Ear, End, GONE, Heard, Permit, SILENT, Turn, Wish, is_dead};
use crate::agents::{Agent, Approve};
use crate::text::{first, one_line};
use serde_json::{Value, json};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How long a harness may take to get ready. Hermes starts a service of its own first, and that can take a while.
const READY: Duration = Duration::from_secs(180);
/// How long it may take to stop when it's asked to.
const STOPPING: Duration = Duration::from_secs(30);

/// A harness that's ready to talk.
struct Link {
    program: Program,
    name: String,
    next: u64,
    /// What it can do.
    can: Value,
    /// What can be chosen for this conversation, such as the model.
    options: Vec<Value>,
    /// It takes `/steer`: a message for an agent that's in the middle of something.
    steers: bool,
}

/// What the harness sent.
enum Got {
    /// The answer to a question of ours, by its number.
    Answer(u64, Result<Value, String>),
    /// Something the agent did.
    Update(Value),
    /// It wants to know if something may be done.
    May(Value, Value),
    Nothing,
}

fn why(error: &Value) -> String {
    let said = error["message"].as_str().unwrap_or("no reason given");
    let about = &error["data"];
    let about = about.as_str().or(about["details"].as_str()).or(about["message"].as_str()).unwrap_or("");
    if about.is_empty() || about == said { said.into() } else { format!("{said}: {about}") }
}

impl Link {
    fn open(agent: &Agent, folder: &Path) -> Result<Self, String> {
        let name = agent.command[0].rsplit('/').next().unwrap_or_default().to_string();
        let mut command = find(&agent.command[0])?;
        command.args(&agent.command[1..]).current_dir(folder);
        super::program::tag_agent(&mut command, &agent.name);
        let program = Program::start(&mut command, true).map_err(|e| format!("{name} didn't start: {e}"))?;
        let mut link = Link { program, name, next: 0, can: Value::Null, options: Vec::new(), steers: false };
        let about = json!({"name": "bobs", "version": env!("CARGO_PKG_VERSION")});
        let hello = link.ask("initialize", json!({"protocolVersion": 1, "clientCapabilities": {}, "clientInfo": about}))?;
        link.can = hello;
        Ok(link)
    }

    fn send(&mut self, message: &Value) -> Result<(), String> {
        let input = self.program.input.as_mut().ok_or("it's not listening any more")?;
        input.write_all(format!("{message}\n").as_bytes()).and_then(|()| input.flush()).map_err(|e| self.ended(&e.to_string()))
    }

    /// Why it's gone.
    fn ended(&self, how: &str) -> String {
        let errors = self.program.errors();
        let last = errors.lines().rfind(|l| !l.trim().is_empty()).unwrap_or(how);
        format!("{} ended: {}", self.name, first(&one_line(last), 300))
    }

    /// Ask something. The answer comes later, with this number.
    fn question(&mut self, method: &str, given: Value) -> Result<u64, String> {
        self.next += 1;
        self.send(&json!({"jsonrpc": "2.0", "id": self.next, "method": method, "params": given}))?;
        Ok(self.next)
    }

    fn next(&mut self) -> Result<Got, String> {
        let line = match self.program.line() {
            Line::Text(line) => line,
            Line::Quiet => return Ok(Got::Nothing),
            Line::End => return Err(self.ended("it closed the connection")),
        };
        let Ok(message) = serde_json::from_slice::<Value>(&line) else { return Ok(Got::Nothing) };
        let Some(method) = message["method"].as_str() else {
            let answer = if message["error"].is_object() { Err(why(&message["error"])) } else { Ok(message["result"].clone()) };
            return Ok(message["id"].as_u64().map_or(Got::Nothing, |id| Got::Answer(id, answer)));
        };
        match method {
            "session/update" => {
                let update = &message["params"]["update"];
                if let Some(commands) = update["availableCommands"].as_array() {
                    self.steers = commands.iter().any(|c| c["name"] == "steer");
                }
                Ok(Got::Update(update.clone()))
            }
            "session/request_permission" => Ok(Got::May(message["id"].clone(), message["params"].clone())),
            _ if message.get("id").is_some_and(|id| !id.is_null()) => {
                let error = json!({"code": -32601, "message": "bobs doesn't do that"});
                self.send(&json!({"jsonrpc": "2.0", "id": message["id"], "error": error}))?;
                Ok(Got::Nothing)
            }
            _ => Ok(Got::Nothing),
        }
    }

    /// Ask something while getting ready, and wait for the answer. An old conversation is played back meanwhile, which is no news.
    fn ask(&mut self, method: &str, given: Value) -> Result<Value, String> {
        let (id, start) = (self.question(method, given)?, Instant::now());
        while start.elapsed() < READY {
            match self.next()? {
                Got::Answer(n, answer) if n == id => return answer.map_err(|e| format!("{}: {e}", self.name)),
                Got::May(id, _) => self.permit(&id, None)?,
                _ => {}
            }
        }
        Err(format!("{} didn't answer for {} minutes ({method})", self.name, READY.as_secs() / 60))
    }

    /// Answer whether something may be done, with one of the choices it gave.
    fn permit(&mut self, id: &Value, choice: Option<&Value>) -> Result<(), String> {
        let outcome = choice.map_or(json!({"outcome": "cancelled"}), |c| json!({"outcome": "selected", "optionId": c}));
        self.send(&json!({"jsonrpc": "2.0", "id": id, "result": {"outcome": outcome}}))
    }

    /// Start a conversation, or go on with one.
    fn session(&mut self, folder: &Path, around: &[PathBuf], old: &str) -> Result<String, String> {
        let mut given = json!({"cwd": folder, "mcpServers": []});
        if self.can["agentCapabilities"]["sessionCapabilities"]["additionalDirectories"].is_object() {
            given["additionalDirectories"] = json!(around);
        }
        let started = if old.is_empty() {
            self.ask("session/new", given)?
        } else {
            given["sessionId"] = old.into();
            let can = &self.can["agentCapabilities"];
            let resumes = can["sessionCapabilities"]["resume"].is_object();
            if !resumes && can["loadSession"] != true {
                return Err(format!("{GONE}: {} doesn't keep conversations", self.name));
            }
            let started = self.ask(if resumes { "session/resume" } else { "session/load" }, given)?;
            if started.is_null() {
                return Err(format!("{GONE}: {} doesn't have it", self.name));
            }
            started
        };
        self.options = started["configOptions"].as_array().cloned().unwrap_or_default();
        // The older way of the protocol to choose how freely it works.
        if self.option("mode").is_none()
            && let Some(modes) = started["modes"]["availableModes"].as_array()
        {
            let choices: Vec<Value> = modes.iter().map(|m| json!({"value": m["id"], "name": m["name"]})).collect();
            self.options.push(json!({"category": "mode", "options": choices, "currentValue": started["modes"]["currentModeId"]}));
        }
        Ok(started["sessionId"].as_str().unwrap_or(old).to_string())
    }

    fn option(&self, category: &str) -> Option<&Value> {
        self.options.iter().find(|o| o["category"] == category)
    }

    /// If that's what an error is about, tell Hermes to go on without what was lost.
    fn go_on_without(&mut self, session: &str, error: &str) -> Result<bool, String> {
        let all = lost(error);
        for command in &all {
            self.ask("session/prompt", prompt(session, command))?;
        }
        Ok(!all.is_empty())
    }

    /// Choose what the settings ask for, before the first prompt.
    fn choose(&mut self, session: &str, agent: &Agent) -> Result<(), String> {
        // The model first: another one can have other choices for the rest.
        for (category, what, wanted) in
            [("model", "model", &agent.model), ("thought_level", "effort", &agent.effort), ("mode", "mode", &agent.mode)]
        {
            if wanted.is_empty() {
                continue;
            }
            let Some(option) = self.option(category).cloned() else {
                return Err(format!("{} has no choice of {what}, so take {what} out of the settings", self.name));
            };
            let all = choices(&option);
            let Some(value) = pick(&all, wanted) else {
                let names: Vec<&str> = all.iter().filter_map(|c| c["value"].as_str()).collect();
                return Err(format!("{} has no {what} called {wanted}, or more than one. It has: {}", self.name, names.join(", ")));
            };
            if option["currentValue"] == value {
                continue;
            }
            let answer = match &option["id"] {
                Value::Null => self.ask("session/set_mode", json!({"sessionId": session, "modeId": value}))?,
                id => self.ask("session/set_config_option", json!({"sessionId": session, "configId": id, "value": value}))?,
            };
            if let Some(options) = answer["configOptions"].as_array() {
                self.options = options.clone();
            }
        }
        Ok(())
    }
}

/// When the computer goes down in the middle of a prompt, Hermes doesn't know how that ended, and takes nothing new until it's told that
/// this is all right. Its error says how, once for each lost prompt: `/discard <number>`.
fn lost(error: &str) -> Vec<String> {
    let all = error.split("`/discard ").skip(1).filter_map(|rest| rest.split_once('`'));
    all.map(|(number, _)| format!("/discard {number}")).collect()
}

/// The choices of an option. They can be in groups.
fn choices(option: &Value) -> Vec<Value> {
    let all = option["options"].as_array().into_iter().flatten();
    all.flat_map(|c| c["options"].as_array().cloned().unwrap_or_else(|| vec![c.clone()])).collect()
}

/// The choice that's meant: by its value or its name, or by the end of its value, as in `provider:model`.
fn pick(choices: &[Value], wanted: &str) -> Option<Value> {
    let plain = |t: &str| t.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect::<String>();
    let text = |c: &Value, key: &str| c[key].as_str().unwrap_or("").to_string();
    let exact = choices.iter().find(|c| c["value"] == wanted || c["name"] == wanted);
    let alike = || choices.iter().find(|c| plain(&text(c, "value")) == plain(wanted) || plain(&text(c, "name")) == plain(wanted));
    // Two providers can have the same model, and it can matter which one it is.
    let ending = || {
        let mut all = choices.iter().filter(|c| text(c, "value").ends_with(&format!(":{wanted}")));
        all.next().filter(|_| all.next().is_none())
    };
    exact.or_else(alike).or_else(ending).map(|c| c["value"].clone())
}

/// Hermes says `not_found`, Antigravity `Failed to read session`.
fn says_gone(error: &str) -> bool {
    let error = error.to_lowercase().replace('_', " ");
    ["not found", "failed to read session", "unknown session", "no such session", "does not exist"].iter().any(|w| error.contains(w))
}

fn prompt(session: &str, text: &str) -> Value {
    json!({"sessionId": session, "prompt": [{"type": "text", "text": text}]})
}

/// What a step is: the command, or what the harness calls it.
fn step(call: &Value) -> String {
    let shown = texts(call);
    let given = &call["rawInput"];
    let command = ["command", "CommandLine", "cmd"].iter().find_map(|k| given[k].as_str());
    if let Some(command) = shown.strip_prefix("$ ").or(command) {
        return format!("$ {}", command.trim_end());
    }
    call["title"].as_str().filter(|t| !t.is_empty()).or(call["kind"].as_str()).unwrap_or("a step").to_string()
}

fn texts(call: &Value) -> String {
    let all = call["content"].as_array().into_iter().flatten();
    all.filter_map(|c| c["content"]["text"].as_str()).collect::<Vec<_>>().join("\n")
}

fn output(call: &Value) -> String {
    let (shown, raw) = (texts(call), &call["rawOutput"]);
    match raw {
        _ if !shown.is_empty() => shown,
        Value::Null => String::new(),
        Value::Object(all) if all.is_empty() => String::new(),
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// What the agent has done so far with this prompt.
#[derive(Default)]
struct Seen {
    /// What it's writing right now, and whether that's thinking.
    text: String,
    thinking: bool,
    said: String,
    worked: bool,
    /// Steps that aren't finished: their number, and what they are.
    open: Vec<(String, String)>,
    watch: Watch,
    same: Same,
}

impl Seen {
    /// What it wrote is whole.
    fn whole(&mut self, ear: &mut dyn Ear) {
        let text = std::mem::take(&mut self.text);
        if !text.trim().is_empty() && !self.thinking {
            ear.hear(Heard::Said(text.trim()));
            self.said = [self.said.as_str(), text.trim()].join("\n\n").trim().to_string();
        }
    }

    /// Take in an update. Says why the agent has to be stopped, if it does.
    fn add(&mut self, update: &Value, ear: &mut dyn Ear) -> Option<String> {
        match update["sessionUpdate"].as_str().unwrap_or("") {
            kind @ ("agent_message_chunk" | "agent_thought_chunk") => {
                let piece = update["content"]["text"].as_str().unwrap_or("");
                // Hermes says that a message has arrived in the middle of what the agent writes.
                if piece.is_empty() || piece.starts_with('⏩') {
                    return None;
                }
                let thinking = kind == "agent_thought_chunk";
                if self.text.is_empty() || thinking != self.thinking {
                    self.whole(ear);
                    self.thinking = thinking;
                    ear.hear(if thinking { Heard::Thinking } else { Heard::Writing });
                }
                if thinking {
                    ear.hear(Heard::Thought(piece));
                }
                self.text += piece;
                self.watch.add(piece).then(|| "it kept repeating the same words".into())
            }
            "tool_call" => {
                self.whole(ear);
                self.said.clear(); // what it says after its last step is what counts
                self.worked = true;
                let step = step(update);
                ear.hear(Heard::Step(&step));
                self.open.push((update["toolCallId"].to_string(), step));
                self.done(update, ear)
            }
            "tool_call_update" => self.done(update, ear),
            "usage_update" => {
                if let (Some(used), Some(size)) = (update["used"].as_u64(), update["size"].as_u64()) {
                    ear.hear(Heard::Context(used, size));
                }
                None
            }
            _ => None,
        }
    }

    /// A step that has finished.
    fn done(&mut self, call: &Value, ear: &mut dyn Ear) -> Option<String> {
        if !matches!(call["status"].as_str(), Some("completed" | "failed")) {
            return None;
        }
        let id = call["toolCallId"].to_string();
        let at = self.open.iter().position(|(open, _)| *open == id)?;
        let (_, step) = self.open.remove(at);
        let output = output(call);
        if at < self.open.len() && !output.is_empty() {
            // Others were started since, so it isn't clear what this belongs to.
            ear.hear(Heard::Output(&format!("({})\n{output}", first(&one_line(&step), 80))));
        } else {
            ear.hear(Heard::Output(&output));
        }
        // Without an output there's no telling whether a step was the same one.
        let again = !output.is_empty() && self.same.add(format!("{step}\n{output}"));
        again.then(|| format!("it kept doing the same thing: {}", first(&one_line(&step), 80)))
    }
}

pub fn turn(ask: &Ask, ear: &mut dyn Ear) -> Result<Turn, String> {
    let mut link = Link::open(ask.agent, ask.folder)?;
    let session = link.session(ask.folder, ask.around, ask.session).map_err(|e| {
        // Nothing was done yet, so a new conversation can take its place. After any other error it's still there.
        if !ask.session.is_empty() && says_gone(&e) { format!("{GONE}: {e}") } else { e }
    })?;
    ear.hear(Heard::Session(&session));
    if let Err(e) = link.choose(&session, ask.agent) {
        if !link.go_on_without(&session, &e)? {
            return Err(e);
        }
        link.choose(&session, ask.agent)?;
    }
    if let Some(model) = link.option("model").and_then(|o| o["currentValue"].as_str()).filter(|m| !m.is_empty()) {
        ear.hear(Heard::Model(model));
    }
    // There's no other place for it in this protocol. It stays in the conversation, so once is enough.
    let text = if ask.session.is_empty() && !ask.standing.is_empty() {
        format!("{}\n\n{}", ask.standing, ask.prompt)
    } else {
        ask.prompt.to_string()
    };
    let mut me = link.question("session/prompt", prompt(&session, &text))?;
    let (mut again, mut steered) = (false, Vec::<(u64, String)>::new());

    let (mut seen, mut stopping, mut tell) = (Seen::default(), None::<(End, Instant)>, Vec::new());
    let mut looked = Instant::now();
    let answer = loop {
        let got = link.next()?;
        if let Some((_, asked)) = &stopping
            && asked.elapsed() > STOPPING
        {
            break Value::Null; // it doesn't listen, so it's ended
        }
        let mut end = None;
        match got {
            Got::Answer(id, Err(e)) if id == me && !again && link.go_on_without(&session, &e)? => {
                again = true;
                me = link.question("session/prompt", prompt(&session, &text))?;
            }
            Got::Answer(id, answer) if id == me => break answer.map_err(|e| format!("{}: {e}", link.name))?,
            Got::Update(update) => end = seen.add(&update, ear).map(End::Stuck),
            Got::May(id, about) if stopping.is_some() => {
                let _ = about;
                link.permit(&id, None)?;
            }
            Got::May(id, about) => {
                let what = step(&about["toolCall"]);
                let permit = match ask.agent.approve {
                    Approve::Yes => Permit::Yes,
                    Approve::No => Permit::No,
                    Approve::Ask => ear.may(&what),
                };
                // Only this once: the harness would remember "always". If it has nothing else, it's a no.
                let kind = if permit == Permit::Yes { "allow_once" } else { "reject_once" };
                let choice = about["options"].as_array().into_iter().flatten().find(|c| c["kind"] == kind && permit != Permit::Stop);
                link.permit(&id, choice.map(|c| &c["optionId"]))?;
                link.program.alive = Instant::now();
                if permit == Permit::Stop {
                    end = Some(End::Stopped);
                }
            }
            // It didn't take that message. It gets it the other way, then.
            Got::Answer(id, Err(_)) if steered.iter().any(|(steer, _)| *steer == id) => {
                link.steers = false;
                tell.extend(steered.iter().filter(|(steer, _)| *steer == id).map(|(_, text)| text.clone()));
            }
            Got::Answer(..) | Got::Nothing => {}
        }
        if end.is_none() && stopping.is_none() && looked.elapsed() >= Duration::from_secs(1) {
            looked = Instant::now();
            match ear.wish() {
                Some(Wish::Stop) => end = Some(End::Stopped),
                Some(Wish::Tell(text)) => tell.push(text),
                None => {}
            }
            if !tell.is_empty() && end.is_none() {
                let text = tell.join("\n");
                if link.steers {
                    let id = link.question("session/prompt", prompt(&session, &format!("/steer {text}")))?;
                    steered.push((id, text));
                    tell.clear();
                } else if seen.open.is_empty() {
                    end = Some(End::Told(text)); // between two steps, so nothing is cut off in the middle
                }
            }
            if is_dead(ask.agent, link.program.alive.elapsed()) {
                end = Some(End::Stuck(format!("no sign of life for {} minutes", SILENT.as_secs() / 60)));
            }
        }
        if let Some(end) = end.filter(|_| stopping.is_none()) {
            link.send(&json!({"jsonrpc": "2.0", "method": "session/cancel", "params": {"sessionId": session}}))?;
            stopping = Some((end, Instant::now()));
        }
    };
    seen.whole(ear);
    let end = match (stopping, answer["stopReason"].as_str().unwrap_or("")) {
        (Some((end, _)), _) => end,
        (None, "cancelled") => End::Stopped, // from somewhere else, such as the harness's own window
        (None, _) if !tell.is_empty() => End::Told(tell.join("\n")),
        (None, _) => End::Done,
    };
    let wrote = answer["usage"]["outputTokens"].as_u64().unwrap_or(0);
    link.program.finish(Duration::from_secs(10));
    Ok(Turn { said: seen.said, worked: seen.worked, wrote, end })
}

fn choice_list(option: Option<&Value>) -> Vec<super::Choice> {
    let Some(option) = option else { return Vec::new() };
    choices(option)
        .into_iter()
        .filter_map(|c| {
            let value = c["value"].as_str()?.to_string();
            let name = c["name"].as_str().unwrap_or(&value).to_string();
            Some(super::Choice { value, name })
        })
        .collect()
}

fn matched_value(option: Option<&Value>, wanted: &str) -> Option<String> {
    if wanted.is_empty() {
        return None;
    }
    pick(&choices(option?), wanted)?.as_str().map(str::to_string)
}

/// Opens a temporary session without prompting to read model and effort choices. Keeps the model list even if selecting
/// the configured model fails, so the settings screen can repair it.
pub fn choices_of(agent: &Agent) -> Result<super::Choices, String> {
    let folder = std::env::temp_dir();
    let mut link = Link::open(agent, &folder)?;
    let session = link.session(&folder, &[], "")?;
    let model_opt = link.option("model").cloned();
    let models = choice_list(model_opt.as_ref());
    let current_model = matched_value(model_opt.as_ref(), &agent.model);
    let model_only = Agent { effort: String::new(), mode: String::new(), ..agent.clone() };
    let model_error = link.choose(&session, &model_only).err();
    let effort_opt = (model_error.is_none()).then(|| link.option("thought_level")).flatten();
    let efforts = choice_list(effort_opt);
    let current_effort = matched_value(effort_opt, &agent.effort);
    link.program.finish(Duration::from_secs(10));
    // An empty list paired with an error means the harness couldn't report any models at all.
    if let Some(err) = &model_error
        && models.is_empty()
    {
        return Err(err.clone());
    }
    Ok(super::Choices { models, efforts, default_model: None, current_model, current_effort, model_error })
}

pub fn check(agent: &Agent) -> Result<String, String> {
    let folder = std::env::temp_dir();
    let mut link = Link::open(agent, &folder)?;
    let session = link.session(&folder, &[], "")?;
    link.choose(&session, agent)?;
    let about = &link.can["agentInfo"];
    let mut found =
        format!("{} {}", about["name"].as_str().unwrap_or(&link.name), about["version"].as_str().unwrap_or("")).trim().to_string();
    for (category, what) in [("model", "model"), ("thought_level", "effort"), ("mode", "mode")] {
        if let Some(now) = link.option(category).and_then(|o| o["currentValue"].as_str()) {
            found += &format!(", {what} {now}");
        }
    }
    link.program.finish(Duration::from_secs(10));
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Writes down what it hears.
    #[derive(Default)]
    struct Notes(Vec<String>);

    impl Ear for Notes {
        fn hear(&mut self, what: Heard) {
            self.0.push(format!("{what:?}"));
        }

        fn wish(&mut self) -> Option<Wish> {
            None
        }

        fn may(&mut self, _: &str) -> Permit {
            Permit::No
        }
    }

    #[test]
    fn a_model_is_found_by_the_end_of_its_name() {
        let all = [
            json!({"name": "Don't Ask", "value": "session"}),
            json!({"name": "local", "value": "custom:local-srv:demo-local-1"}),
            json!({"name": "Fast", "value": "demo-fast"}),
        ];
        assert_eq!(pick(&all, "dont_ask"), Some("session".into()));
        assert_eq!(pick(&all, "demo-local-1"), Some("custom:local-srv:demo-local-1".into()));
        assert_eq!(pick(&all, "demo-fast"), Some("demo-fast".into()));
        assert_eq!(pick(&all, "demo-fast-9"), None);
        assert_eq!(pick(&[json!({"value": "a:x"}), json!({"value": "b:c:x"})], "x"), None);
        let grouped = json!({"options": [{"group": "a", "options": [{"value": "x"}]}, {"value": "y"}]});
        assert_eq!(choices(&grouped).len(), 2);
    }

    #[test]
    fn what_counts_is_what_it_says_after_the_last_step() {
        let (mut seen, mut ear) = (Seen::default(), Notes::default());
        let say = |kind: &str, text: &str| json!({"sessionUpdate": kind, "content": {"type": "text", "text": text}});
        let call = json!({"sessionUpdate": "tool_call", "toolCallId": "1", "title": "terminal: ls",
            "content": [{"type": "content", "content": {"type": "text", "text": "$ ls -a"}}]});
        let done = json!({"sessionUpdate": "tool_call_update", "toolCallId": "1", "status": "completed", "rawOutput": "a b"});
        for update in [
            say("agent_thought_chunk", "hm"),
            say("agent_message_chunk", "I'll "),
            say("agent_message_chunk", "look."),
            call,
            done,
            say("agent_message_chunk", "⏩ Steer queued"),
            say("agent_message_chunk", "Two files."),
        ] {
            assert_eq!(seen.add(&update, &mut ear), None);
        }
        seen.whole(&mut ear);
        assert_eq!((seen.said.as_str(), seen.worked, seen.open.len()), ("Two files.", true, 0));
        let want = [
            "Thinking",
            "Thought(\"hm\")",
            "Writing",
            "Said(\"I'll look.\")",
            "Step(\"$ ls -a\")",
            "Output(\"a b\")",
            "Writing",
            "Said(\"Two files.\")",
        ];
        assert_eq!(ear.0, want);
    }

    #[test]
    fn going_in_circles_is_noticed() {
        let (mut seen, mut ear) = (Seen::default(), Notes::default());
        let words = json!({"sessionUpdate": "agent_thought_chunk", "content": {"text": "again and again. ".repeat(600)}});
        assert_eq!(seen.add(&words, &mut ear).as_deref(), Some("it kept repeating the same words"));
        let stuck = (1..).find_map(|n| {
            let call = json!({"sessionUpdate": "tool_call", "toolCallId": n, "rawInput": {"command": "ls"}});
            let done = json!({"sessionUpdate": "tool_call_update", "toolCallId": n, "status": "failed", "rawOutput": "no"});
            assert_eq!(seen.add(&call, &mut ear), None);
            seen.add(&done, &mut ear).map(|why| (n, why))
        });
        assert_eq!(stuck, Some((12, "it kept doing the same thing: $ ls".into())));
    }

    #[test]
    fn an_error_says_why() {
        assert_eq!(why(&json!({"message": "Internal error", "data": {"details": "no model"}})), "Internal error: no model");
        assert_eq!(why(&json!({"message": "Busy"})), "Busy");
        assert_eq!(lost("Send `/discard a-1` and `/discard b:2` here (or `hermes x`)"), ["/discard a-1", "/discard b:2"]);
        assert!(lost("no model").is_empty());
        assert!(says_gone("hermes: Internal error: not_found") && says_gone("agy: Failed to read session 5; retry"));
        assert!(!says_gone("hermes didn't answer for 3 minutes (session/resume)"));
    }

    fn ensure_fake_acp() -> std::path::PathBuf {
        let exe = std::env::current_exe().unwrap();
        if let Some(found) = exe.ancestors().find_map(|p| {
            let cand = p.join("examples/fake_acp");
            cand.is_file().then_some(cand)
        }) {
            return found;
        }
        let target_dir =
            exe.ancestors().find(|p| p.file_name().is_some_and(|n| n == "target")).unwrap_or(Path::new(env!("CARGO_MANIFEST_DIR")));
        let bin = target_dir.join("debug/examples/fake_acp");
        if bin.is_file() {
            return bin;
        }
        let status = std::process::Command::new(env!("CARGO"))
            .args(["build", "--example", "fake_acp", "--offline", "--locked"])
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .status()
            .unwrap();
        assert!(status.success(), "failed to build fake_acp example");
        bin
    }

    #[test]
    fn choices_reads_models_and_efforts_without_prompting() {
        let temp = crate::desk::Temp::new();
        let bin = ensure_fake_acp();
        let wrapper = format!("#!/bin/sh\nHOME='{}' AGENT_FEATURES='effort' exec '{}' \"$@\"\n", temp.0.display(), bin.display());
        let run = temp.program("fake-acp", &wrapper);

        let make = |model: &str, effort: &str| {
            Agent::from(&json!({"name": "qwen", "harness": "acp", "command": [run.to_str().unwrap()], "model": model, "effort": effort}))
                .unwrap()
        };
        // Short tail ("model-a") and case/punctuation mismatch ("HIGH") resolve via pick().
        let ok = choices_of(&make("model-a", "HIGH")).unwrap();
        assert_eq!(ok.model_error, None);
        assert_eq!(ok.current_model.as_deref(), Some("own:model-a"));
        assert_eq!(ok.current_effort.as_deref(), Some("high"));
        assert_eq!(ok.models.iter().map(|c| c.value.as_str()).collect::<Vec<_>>(), ["own:model-a", "own:model-b"]);
        assert_eq!(ok.efforts.iter().map(|c| c.value.as_str()).collect::<Vec<_>>(), ["low", "high"]);
        assert!(!temp.0.join("asked.jsonl").exists(), "no prompt sent");

        // Wrong model still returns the model list so it can be repaired, with current_model None.
        let bad = choices_of(&make("missing-model", "")).unwrap();
        assert!(bad.model_error.as_deref().is_some_and(|e| e.contains("missing-model")));
        assert_eq!(bad.current_model, None);
        assert_eq!(bad.current_effort, None);
        assert_eq!(bad.models.len(), 2);
        assert!(bad.efforts.is_empty());
        assert!(!temp.0.join("asked.jsonl").exists(), "no prompt sent");
    }
}
