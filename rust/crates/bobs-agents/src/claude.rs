//! Claude Code on the owner's plan. It works with the owner's own permissions, not in our sandbox.

use crate::program::{Finish, find, run};
use crate::{End, Host, RULES, Turn};
use bobs_proto::json::Value;
use bobs_proto::{EndState, Stop, Subscription, What};
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

const WORK: &str = "Bash,Read,Edit,Write,Glob,Grep";
const LOOK: &str = "Read,Glob,Grep";
/// How much of one command's output is shown.
const SHOWN: usize = 16 << 10;

pub struct Claude<'a> {
    pub settings: &'a Subscription,
    pub project: &'a Path,
    pub time: Duration,
}

impl Claude<'_> {
    /// Work on a turn. `session` is what [`Host::session`] last got.
    pub fn run(&self, turn: &Turn, session: Option<&str>, host: &dyn Host, stop: &Stop) -> End {
        let first = self.once(turn, session, host, stop);
        match first {
            // Claude Code cleans up old sessions. Then the chat starts over, which is better than never working again.
            Err(why) if session.is_some() && why.contains("No conversation found") => {
                host.event(What::Note { text: "Claude Code no longer has the earlier part of this chat, so it starts over.".into() });
                self.once(turn, None, host, stop)
            }
            other => other,
        }
        .unwrap_or_else(|why| End::new(EndState::Error, why))
    }

    fn once(&self, turn: &Turn, session: Option<&str>, host: &dyn Host, stop: &Stop) -> Result<End, String> {
        let mut command = Command::new(find("claude", self.settings.program.as_deref())?);
        command.args(["-p", "--output-format", "stream-json", "--verbose", "--include-partial-messages", "--permission-prompts", "none"]);
        command.arg("--append-system-prompt").arg(format!("{}\n\n{RULES}", turn.about));
        if turn.changes {
            command.args(["--permission-mode", "acceptEdits", "--allowedTools", WORK]);
        } else if turn.talks {
            command.args(["--tools", ""]);
        } else {
            command.args(["--tools", LOOK, "--allowedTools", LOOK]);
        }
        if let Some(skills) = &turn.skills {
            // This goes for all its ways to change files. The two slashes mean that it's a full path.
            command.arg("--disallowedTools").arg(format!("Edit(/{}/**)", skills.display()));
        }
        if let Some(model) = &self.settings.model {
            command.args(["--model", model]);
        }
        if let Some(id) = session {
            command.args(["--resume", id]);
        }
        command.env("BASH_DEFAULT_TIMEOUT_MS", "600000");
        let mut reader = Reader::default();
        let done = run(command, self.project, &turn.mark, &turn.ask, self.time, stop, &mut |line| reader.line(line, host));
        let done = done.map_err(|e| format!("Claude Code couldn't start: {e}"))?;
        match (done.finish, reader.result) {
            (Finish::Stopped, _) => Ok(End::new(EndState::Stopped, "stopped")),
            (Finish::TimedOut, _) => Err(format!("stopped at the time limit of {} minutes", self.time.as_secs() / 60)),
            (_, Some(Ok(text))) => Ok(End::answer(text)),
            (_, Some(Err(why))) => Err(why),
            (Finish::Exited(status), None) => Err(format!("Claude Code ended without an answer ({status}). {}", done.errors.trim())),
        }
    }
}

/// Turns Claude Code's report into events.
#[derive(Default)]
struct Reader {
    result: Option<Result<String, String>>,
    started: Option<Instant>,
}

impl Reader {
    fn line(&mut self, line: &Value, host: &dyn Host) {
        if line["parent_tool_use_id"].is_string() {
            return; // something a helper of its own does
        }
        match line["type"].as_str().unwrap_or_default() {
            "system" if line["subtype"] == "init" => {
                if let Some(id) = line["session_id"].as_str() {
                    host.session(id);
                }
            }
            "stream_event" => self.stream(&line["event"], host),
            "assistant" => {
                for block in blocks(line).filter(|b| b["type"] == "tool_use") {
                    let input = &block["input"];
                    let detail = ["command", "file_path", "pattern", "path", "description"].iter().find_map(|f| input[*f].as_str());
                    host.event(What::ToolStarted {
                        call: text(&block["id"]),
                        name: text(&block["name"]),
                        detail: detail.unwrap_or_default().into(),
                    });
                }
            }
            "user" => {
                for block in blocks(line).filter(|b| b["type"] == "tool_result") {
                    let call = text(&block["tool_use_id"]);
                    let output = match &block["content"] {
                        Value::String(text) => text.clone(),
                        parts => parts.as_array().into_iter().flatten().filter_map(|p| p["text"].as_str()).collect::<Vec<_>>().join("\n"),
                    };
                    if !output.is_empty() {
                        host.event(What::ToolOutput { call: call.clone(), text: shorten(output) });
                    }
                    host.event(What::ToolEnded { call, ok: block["is_error"] != true });
                }
            }
            "result" => {
                let said = text(&line["result"]);
                let failed = line["is_error"] == true || line["subtype"].as_str().is_some_and(|s| s != "success");
                self.result = Some(match (failed, said.is_empty()) {
                    (false, _) => Ok(said),
                    (true, false) => Err(said),
                    (true, true) => Err(line["errors"].as_array().map_or_else(
                        || format!("Claude Code stopped: {}", text(&line["subtype"])),
                        |all| all.iter().filter_map(Value::as_str).collect::<Vec<_>>().join("; "),
                    )),
                });
            }
            _ => {}
        }
    }

    fn stream(&mut self, event: &Value, host: &dyn Host) {
        match event["type"].as_str().unwrap_or_default() {
            "message_start" => self.started = Some(Instant::now()),
            "content_block_delta" => {
                let delta = &event["delta"];
                if let Some(text) = delta["text"].as_str().filter(|t| !t.is_empty()) {
                    host.event(What::Text { text: text.into() });
                } else if let Some(text) = delta["thinking"].as_str().filter(|t| !t.is_empty()) {
                    host.event(What::Thinking { text: text.into() });
                }
            }
            "message_delta" => {
                let usage = &event["usage"];
                let count = |name: &str| usage[name].as_u64().unwrap_or(0);
                let prompt = count("input_tokens") + count("cache_read_input_tokens") + count("cache_creation_input_tokens");
                let millis = self.started.take().map_or(0, |s| s.elapsed().as_millis() as u64);
                host.event(What::Usage { prompt, completion: count("output_tokens"), millis });
            }
            _ => {}
        }
    }
}

fn blocks(line: &Value) -> impl Iterator<Item = &Value> {
    line["message"]["content"].as_array().into_iter().flatten()
}

pub fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_string()
}

/// Output for showing. Long ones lose their middle.
pub fn shorten(text: String) -> String {
    if text.len() <= SHOWN {
        return text;
    }
    let (start, end) = (text.floor_char_boundary(SHOWN / 2), text.ceil_char_boundary(text.len() - SHOWN / 2));
    format!("{}\n...[not all of it is shown]...\n{}", &text[..start], &text[end..])
}
