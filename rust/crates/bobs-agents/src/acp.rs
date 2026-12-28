//! Any other agent that speaks the Agent Client Protocol: <https://agentclientprotocol.com>. It works the way the owner set it
//! up, with its own tools, accounts and permissions, not in our sandbox.
//!
//! The program gets and gives a JSON-RPC message per line. It's started for each turn and keeps the chat itself, so the next
//! turn goes on from there.

use crate::claude::{shorten, text};
use crate::program::{Done, find, talk};
use crate::{End, Host, Turn};
use bobs_proto::json::{self, Value, json};
use bobs_proto::{EndState, ModelOffer, Stop, What};
use std::io;
use std::path::Path;
use std::process::Command;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread;
use std::time::{Duration, Instant};

/// Nobody is asked, so whatever would need a yes gets a no.
const NOBODY: &str = "Nobody can approve anything while you work: what needs an approval is refused. Go on without it then, don't work \
around it, and say in your report what you couldn't do.";
/// How long it has to end by itself after it was stopped, or once it's done.
const PATIENCE: Duration = Duration::from_secs(5);

pub struct Acp<'a> {
    pub settings: &'a bobs_proto::Acp,
    pub project: &'a Path,
    pub time: Duration,
}

impl Acp<'_> {
    /// Work on a turn. `session` is what [`Host::session`] last got.
    pub fn run(&self, turn: &Turn, session: Option<&str>, host: &dyn Host, stop: &Stop) -> End {
        let work = |session| self.with(&turn.mark, stop, |link| self.turn(link, turn, session, host));
        let done = match work(session) {
            Err(why) if why.ends_with(GONE) => {
                let text = format!("{} no longer has the earlier part of this chat, so it starts over.", self.settings.program());
                host.event(What::Note { text });
                work(None)
            }
            other => other,
        };
        if stop.is_stopped() {
            return End::new(EndState::Stopped, "stopped");
        }
        done.unwrap_or_else(|why| End::new(EndState::Error, why))
    }

    /// The models that it offers.
    pub fn models(&self) -> Result<Vec<ModelOffer>, String> {
        self.with("", &Stop::new(), |link| {
            let hello = link.hello()?;
            let options = link.open(&hello, self.project, None, None)?.1;
            let offers = option(&options, "model").map(choices).unwrap_or_default().into_iter().filter_map(|c| {
                let model = c["value"].as_str()?.to_string();
                let name = c["name"].as_str().filter(|n| !n.is_empty()).unwrap_or(&model).to_string();
                Some(ModelOffer { model: Some(model), name, about: text(&c["description"]), ..ModelOffer::default() })
            });
            Ok(offers.collect())
        })
    }

    /// Start the program, do something with it, and end it.
    fn with<T>(&self, mark: &str, stop: &Stop, work: impl FnOnce(&mut Link) -> Result<T, String>) -> Result<T, String> {
        let name = self.settings.program();
        let (program, given) = self.settings.command.split_first().ok_or("it has no command to start it with")?;
        let mut command = Command::new(program_at(program)?);
        command.args(given);
        let ((say, says), (tell, heard)) = (channel(), channel::<Vec<u8>>());
        // Ends the program. The owner's stop is for the link, which first asks the agent to stop.
        let kill = Stop::new();
        thread::scope(|scope| {
            let program = scope.spawn(|| {
                let tell = tell; // it has to be gone when this ends
                talk(command, self.project, mark, says, self.time + 2 * PATIENCE, &kill, &mut |line| drop(tell.send(line.to_vec())))
            });
            let mut link = Link { say, heard, stop, start: Instant::now(), time: self.time, next: 0, silent: false };
            let result = work(&mut link);
            // With nothing more to come from us, it should end by itself.
            let Link { say, heard, silent, .. } = link;
            drop(say);
            let end = Instant::now() + if silent { Duration::ZERO } else { PATIENCE };
            while Instant::now() < end && !matches!(heard.recv_timeout(Duration::from_millis(50)), Err(RecvTimeoutError::Disconnected)) {}
            kill.stop();
            let done = program.join().unwrap_or_else(|_| Err(io::Error::other("its output couldn't be read")));
            match (result, done) {
                (_, Err(e)) => Err(format!("{name} couldn't start: {e}")),
                (Err(why), Ok(Done { errors, .. })) if why == ENDED => {
                    let last = errors.lines().rfind(|l| !l.trim().is_empty()).unwrap_or("it didn't say why");
                    Err(format!("{name} ended without an answer: {}", last.trim()))
                }
                (result, _) => result.map_err(|why| format!("{name}: {why}")),
            }
        })
    }

    fn turn(&self, link: &mut Link, turn: &Turn, session: Option<&str>, host: &dyn Host) -> Result<End, String> {
        let hello = link.hello()?;
        let new_skills = turn.new_skills.as_deref().filter(|_| turn.changes);
        let (id, options) = link.open(&hello, self.project, session, new_skills)?;
        host.session(&id);
        let mode = if turn.changes { &self.settings.mode } else { &self.settings.look_mode };
        link.choose(&id, options, &[("model", &self.settings.model), ("mode", mode)])?;
        let prompt = |text: &str| json!({"sessionId": id, "prompt": [{"type": "text", "text": text}]});
        let ask = prompt(&format!("{}\n\n{}\n\n---\n\n{}", turn.told(), if turn.talks { "" } else { NOBODY }, turn.ask));
        let mut reader = Reader::default();
        let done = match link.ask("session/prompt", &ask, Some(&mut |update| reader.update(update, host))) {
            // An agent that lost a turn when it was killed can want to know that this is all right before it goes on.
            Err(why) if !lost(&why).is_empty() => {
                for text in lost(&why) {
                    link.ask("session/prompt", &prompt(&text), None)?;
                }
                link.ask("session/prompt", &ask, Some(&mut |update| reader.update(update, host)))
            }
            done => done,
        };
        if link.is_late() {
            return Err(link.late());
        }
        let done = done?;
        let count = |name: &str| done["usage"][name].as_u64().unwrap_or(0);
        if count("outputTokens") > 0 {
            // The time would include its commands, so it says nothing about the model's speed.
            let prompt = count("inputTokens") + count("cachedReadTokens") + count("cachedWriteTokens");
            host.event(What::Usage { prompt, completion: count("outputTokens"), millis: 0 });
        }
        match (reader.said.trim(), done["stopReason"].as_str().unwrap_or_default()) {
            // Some end the turn when they get a no.
            ("", _) if !reader.refused.is_empty() => {
                Err(format!("it ended without an answer when it wasn't allowed to do something ({})", reader.refused))
            }
            ("", "end_turn" | "") => Err("it ended without an answer".into()),
            ("", why) => Err(format!("it ended without an answer ({})", why.replace('_', " "))),
            (said, _) => Ok(End::answer(said)),
        }
    }
}

/// Where the program is that a command starts with.
pub fn program_at(command: &str) -> Result<std::path::PathBuf, String> {
    let is_path = command.contains('/');
    find(command, is_path.then_some(command))
}

/// What's said when the program is gone. Its error output says why, and that's only whole once it has ended.
const ENDED: &str = "it ended";

/// The two ways that messages go.
struct Link<'a> {
    say: Sender<Vec<u8>>,
    heard: Receiver<Vec<u8>>,
    stop: &'a Stop,
    start: Instant,
    time: Duration,
    next: u64,
    /// It was told to stop, and didn't answer that.
    silent: bool,
}

type Updates<'a> = &'a mut dyn FnMut(&Value);

impl Link<'_> {
    /// If it's gone, there's nothing more to hear from it either, and that's noticed.
    fn send(&self, message: &Value) {
        let _ = self.say.send(format!("{message}\n").into_bytes());
    }

    fn is_late(&self) -> bool {
        self.start.elapsed() >= self.time
    }

    fn late(&self) -> String {
        let minutes = self.time.as_secs() / 60;
        if minutes == 0 { "it took too long".into() } else { format!("stopped at the time limit of {minutes} minutes") }
    }

    /// Ask something and wait for the answer. What the agent does meanwhile goes to `updates`.
    fn ask(&mut self, method: &str, params: &Value, mut updates: Option<Updates>) -> Result<Value, String> {
        self.next += 1;
        let id = self.next;
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        let mut stopping: Option<Instant> = None;
        loop {
            if stopping.is_none() && (self.stop.is_stopped() || self.is_late()) {
                // It may do its work in a program of its own, which goes on unless it's told.
                self.send(&json!({"jsonrpc": "2.0", "method": "session/cancel", "params": {"sessionId": params["sessionId"]}}));
                stopping = Some(Instant::now());
            }
            if stopping.is_some_and(|at| at.elapsed() > PATIENCE || method != "session/prompt") {
                self.silent = true;
                return Err(if self.is_late() { self.late() } else { "stopped".into() });
            }
            let line = match self.heard.recv_timeout(Duration::from_millis(50)) {
                Ok(line) => line,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => return Err(ENDED.into()),
            };
            // Anything that isn't JSON is chatter.
            let Ok(message) = json::from_slice::<Value>(&line) else { continue };
            match message["method"].as_str() {
                None if message["id"] == id => {
                    return if message["error"].is_object() { Err(why(&message["error"])) } else { Ok(message["result"].clone()) };
                }
                None => {}
                Some("session/update") => {
                    if let Some(updates) = &mut updates {
                        updates(&message["params"]["update"]);
                    }
                }
                Some("session/request_permission") => {
                    let (id, params) = (&message["id"], &message["params"]);
                    self.send(&json!({"jsonrpc": "2.0", "id": id, "result": {"outcome": refusal(&params["options"], stopping.is_some())}}));
                    if let Some(updates) = updates.as_mut().filter(|_| stopping.is_none()) {
                        updates(&json!({"sessionUpdate": REFUSED, "toolCall": params["toolCall"]}));
                    }
                }
                // Files and terminals are its own business: it was told that we have none for it.
                Some(_) if !message["id"].is_null() => {
                    let error = json!({"code": -32601, "message": "bobs doesn't do that"});
                    self.send(&json!({"jsonrpc": "2.0", "id": message["id"], "error": error}));
                }
                Some(_) => {}
            }
        }
    }

    /// What it can do.
    fn hello(&mut self) -> Result<Value, String> {
        let about = json!({"name": "bobs", "version": env!("CARGO_PKG_VERSION")});
        let hello = self.ask("initialize", &json!({"protocolVersion": 1, "clientCapabilities": {}, "clientInfo": about}), None)?;
        Ok(hello["agentCapabilities"].clone())
    }

    /// Start a chat or go on with one. Returns its name and what can be chosen for it.
    fn open(&mut self, can: &Value, folder: &Path, old: Option<&str>, also: Option<&Path>) -> Result<(String, Vec<Value>), String> {
        let mut params = json!({"cwd": folder, "mcpServers": []});
        if can["sessionCapabilities"]["additionalDirectories"].is_object() {
            params["additionalDirectories"] = json!(also.into_iter().collect::<Vec<_>>());
        }
        let method = match old {
            None => "session/new",
            Some(id) => {
                params["sessionId"] = id.into();
                if can["sessionCapabilities"]["resume"].is_object() {
                    "session/resume"
                } else if can["loadSession"] == true {
                    "session/load"
                } else {
                    return Err(GONE.into());
                }
            }
        };
        // It may play back all of an old chat first, which is no news.
        let answer = self.ask(method, &params, None).map_err(|why| if old.is_some() && is_gone(&why) { GONE.into() } else { why })?;
        let id = answer["sessionId"].as_str().or(old).ok_or("it didn't start a session")?.to_string();
        let mut options = answer["configOptions"].as_array().cloned().unwrap_or_default();
        // The older way to offer modes.
        let modes = &answer["modes"];
        if option(&options, "mode").is_none()
            && let Some(all) = modes["availableModes"].as_array()
        {
            let all: Vec<_> = all.iter().map(|m| json!({"value": m["id"], "name": m["name"]})).collect();
            options.push(json!({"category": "mode", "options": all, "currentValue": modes["currentModeId"]}));
        }
        Ok((id, options))
    }

    /// Choose what the owner asked for. The model comes first, as another one can have other modes.
    fn choose(&mut self, session: &str, mut options: Vec<Value>, wanted: &[(&str, &Option<String>)]) -> Result<(), String> {
        for (what, wanted) in wanted {
            let Some(wanted) = wanted else { continue };
            let found = option(&options, what).ok_or(format!("it lets nobody choose a {what}, so the card can't have one"))?.clone();
            let all = choices(&found);
            let value = pick(&all, wanted)
                .ok_or_else(|| format!("it has no {what} called {wanted}, or more than one. It has: {}", some(&all, wanted)))?;
            if found["currentValue"] == value {
                continue;
            }
            let answer = if found["id"].is_null() {
                self.ask("session/set_mode", &json!({"sessionId": session, "modeId": value}), None)?
            } else {
                self.ask("session/set_config_option", &json!({"sessionId": session, "configId": found["id"], "value": value}), None)?
            };
            if let Some(new) = answer["configOptions"].as_array() {
                options = new.clone();
            }
        }
        Ok(())
    }
}

/// How [`Link::ask`] passes on that something was refused. Not a word of the protocol.
const REFUSED: &str = "bobs_refused";
/// It doesn't have the chat any more that it should go on with. Nothing was done then.
const GONE: &str = "the chat is gone";

/// There's no word for that in the protocol, so this goes by what agents say when a chat can't be opened.
fn is_gone(why: &str) -> bool {
    let why = why.to_lowercase().replace('_', " ");
    ["not found", "failed to read session", "unknown session", "no such session"].iter().any(|w| why.contains(w))
}

/// Commands that an error asks for before the chat can go on, such as: Send `/discard 5` here.
fn lost(why: &str) -> Vec<String> {
    let all = why.split("`/discard ").skip(1).filter_map(|rest| rest.split_once('`'));
    all.map(|(id, _)| format!("/discard {id}")).collect()
}

fn why(error: &Value) -> String {
    let (said, data) = (error["message"].as_str().unwrap_or("it didn't say why"), &error["data"]);
    let more = data.as_str().or(data["details"].as_str()).or(data["message"].as_str()).filter(|m| *m != said);
    more.map_or(said.into(), |more| format!("{said}: {more}"))
}

/// A no that only counts this once. "Always" would be remembered by the agent.
fn refusal(options: &Value, stopping: bool) -> Value {
    let no = options.as_array().into_iter().flatten().find(|o| o["kind"] == "reject_once");
    match no {
        Some(no) if !stopping => json!({"outcome": "selected", "optionId": no["optionId"]}),
        _ => json!({"outcome": "cancelled"}),
    }
}

fn option<'a>(options: &'a [Value], category: &str) -> Option<&'a Value> {
    options.iter().find(|o| o["category"] == category)
}

/// What can be chosen. It can be in groups.
fn choices(option: &Value) -> Vec<Value> {
    let all = option["options"].as_array().into_iter().flatten();
    all.flat_map(|c| c["options"].as_array().cloned().unwrap_or_else(|| vec![c.clone()])).collect()
}

/// The choice that the owner means: its value or its name, or the end of one value, as in `provider:model` or `provider/model`.
fn pick(choices: &[Value], wanted: &str) -> Option<Value> {
    let exact = choices.iter().find(|c| c["value"] == wanted || c["name"] == wanted);
    // Two providers can have the same model, and the owner may care which one gets the work.
    let ends = |v: &str| v.strip_suffix(wanted).is_some_and(|rest| rest.ends_with([':', '/']));
    let mut ending = choices.iter().filter(|c| c["value"].as_str().is_some_and(ends));
    let found = exact.or_else(|| ending.next().filter(|_| ending.next().is_none()));
    found.map(|c| c["value"].clone())
}

/// What to choose from instead, starting with what looks like it. An agent can have hundreds of models.
fn some(choices: &[Value], wanted: &str) -> String {
    const SHOWN: usize = 12;
    let (wanted, mut names) = (wanted.to_lowercase(), choices.iter().filter_map(|c| c["value"].as_str()).collect::<Vec<_>>());
    names.sort_by_key(|n| !n.to_lowercase().contains(&wanted));
    let more = names.len().saturating_sub(SHOWN);
    names.truncate(SHOWN);
    names.join(", ") + &if more > 0 { format!(", and {more} more") } else { String::new() }
}

/// Turns the agent's report into events.
#[derive(Default)]
struct Reader {
    /// The last thing it said.
    said: String,
    /// It used a tool since, so what it says next is something new.
    moved_on: bool,
    /// Calls that haven't ended.
    open: Vec<String>,
    /// A call that was announced before the agent knew what exactly it'll do.
    vague: Option<Value>,
    /// The last thing that it wasn't allowed to do.
    refused: String,
}

impl Reader {
    fn update(&mut self, update: &Value, host: &dyn Host) {
        if let Some(mut call) = self.vague.take() {
            if update["toolCallId"] == call["toolCallId"]
                && let (Some(call), Some(update)) = (call.as_object_mut(), update.as_object())
            {
                call.extend(
                    update
                        .iter()
                        .filter(|(name, _)| ["title", "kind", "rawInput"].contains(&name.as_str()))
                        .map(|(n, v)| (n.clone(), v.clone())),
                );
            }
            self.started(&call, host);
        }
        match update["sessionUpdate"].as_str().unwrap_or_default() {
            "agent_message_chunk" => {
                let said = update["content"]["text"].as_str().unwrap_or_default();
                if said.is_empty() {
                    return;
                }
                let new = std::mem::take(&mut self.moved_on) && !self.said.is_empty();
                if new {
                    self.said.clear();
                }
                self.said += said;
                host.event(What::Text { text: format!("{}{said}", if new { "\n\n" } else { "" }) });
            }
            "agent_thought_chunk" => {
                if let Some(text) = update["content"]["text"].as_str().filter(|t| !t.is_empty()) {
                    host.event(What::Thinking { text: text.into() });
                }
            }
            "tool_call" => {
                self.moved_on = true;
                if update["status"] == "pending" && is_vague(update) {
                    self.vague = Some(update.clone());
                } else {
                    self.started(update, host);
                    self.ended(update, host);
                }
            }
            "tool_call_update" => self.ended(update, host),
            REFUSED => {
                let (name, detail) = tool(&update["toolCall"]);
                self.refused = format!("{name} {detail}");
                host.event(What::Note {
                    text: format!("It wasn't allowed to do something ({}). Its own settings say what it may do.", self.refused),
                });
            }
            _ => {}
        }
    }

    fn started(&mut self, update: &Value, host: &dyn Host) {
        let (call, (name, detail)) = (text(&update["toolCallId"]), tool(update));
        host.event(What::ToolStarted { call: call.clone(), name, detail });
        self.open.push(call);
    }

    fn ended(&mut self, update: &Value, host: &dyn Host) {
        let ok = match update["status"].as_str() {
            Some("completed") => true,
            Some("failed") => false,
            _ => return,
        };
        let call = text(&update["toolCallId"]);
        let Some(at) = self.open.iter().position(|c| *c == call) else { return };
        self.open.remove(at);
        let shown: Vec<_> = update["content"].as_array().into_iter().flatten().filter_map(|c| c["content"]["text"].as_str()).collect();
        let output = if shown.is_empty() { text(&update["rawOutput"]) } else { shown.join("\n") };
        if !output.is_empty() {
            host.event(What::ToolOutput { call: call.clone(), text: shorten(output) });
        }
        host.event(What::ToolEnded { call, ok });
    }
}

fn command_of(call: &Value) -> Option<&str> {
    ["command", "CommandLine", "cmd"].iter().find_map(|f| call["rawInput"][*f].as_str())
}

/// It doesn't say yet what it's about, only which tool it is.
fn is_vague(call: &Value) -> bool {
    let input = call["rawInput"].as_object();
    input.is_some_and(|i| i.is_empty() || call["kind"] == "execute") && command_of(call).is_none()
}

/// What to call something it does, and what it does it to.
fn tool(call: &Value) -> (String, String) {
    let title = text(&call["title"]);
    match command_of(call) {
        Some(command) => ("shell".into(), command.into()),
        None if call["kind"] == "execute" => ("shell".into(), title),
        None => (call["kind"].as_str().filter(|k| *k != "other").unwrap_or("tool").into(), title),
    }
}
