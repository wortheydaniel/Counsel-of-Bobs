//! Codex on the owner's plan. Its commands run in Codex's own sandbox: it can change the project and nothing else.

use crate::claude::{shorten, text};
use crate::program::{Finish, find, run};
use crate::{End, Host, Turn};
use bobs_proto::json::{self, Value};
use bobs_proto::{EndState, Stop, Subscription, What};
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

pub struct Codex<'a> {
    pub settings: &'a Subscription,
    pub project: &'a Path,
    pub time: Duration,
}

impl Codex<'_> {
    /// Work on a turn. `session` is what [`Host::session`] last got.
    pub fn run(&self, turn: &Turn, session: Option<&str>, host: &dyn Host, stop: &Stop) -> End {
        match self.once(turn, session, host, stop) {
            Err(why) if session.is_some() && (why.contains("no rollout found") || why.contains("session not found")) => {
                host.event(What::Note { text: "Codex no longer has the earlier part of this chat, so it starts over.".into() });
                self.once(turn, None, host, stop)
            }
            other => other,
        }
        .unwrap_or_else(|why| End::new(EndState::Error, why))
    }

    fn once(&self, turn: &Turn, session: Option<&str>, host: &dyn Host, stop: &Stop) -> Result<End, String> {
        let mut command = Command::new(find("codex", self.settings.program.as_deref())?);
        command.arg("exec");
        if session.is_some() {
            command.arg("resume");
        }
        let sandbox = if turn.changes { "workspace-write" } else { "read-only" };
        command.args(["--json", "--skip-git-repo-check", "-c", "approval_policy=\"never\"", "-c", &format!("sandbox_mode=\"{sandbox}\"")]);
        if let Some(folder) = turn.new_skills.as_ref().filter(|_| turn.changes) {
            let quoted = json::to_string(&folder.display().to_string()).map_err(|e| e.to_string())?;
            command.args(["-c", &format!("sandbox_workspace_write.writable_roots=[{quoted}]")]);
        }
        if let Some(model) = &self.settings.model {
            command.args(["-m", model]);
        }
        command.args(session).arg("-");
        let prompt = format!("{}\n\n---\n\n{}", turn.told(), turn.ask);
        let mut reader = Reader { last: String::new(), failed: None, started: Instant::now() };
        let done = run(command, self.project, &turn.mark, &prompt, self.time, stop, &mut |line| reader.line(line, host));
        let done = done.map_err(|e| format!("Codex couldn't start: {e}"))?;
        match done.finish {
            Finish::Stopped => Ok(End::new(EndState::Stopped, "stopped")),
            Finish::TimedOut => Err(format!("stopped at the time limit of {} minutes", self.time.as_secs() / 60)),
            Finish::Exited(status) if status.success() && reader.failed.is_none() && !reader.last.is_empty() => {
                Ok(End::answer(reader.last))
            }
            Finish::Exited(status) => {
                Err(reader.failed.unwrap_or_else(|| format!("Codex ended without an answer ({status}). {}", done.errors.trim())))
            }
        }
    }
}

/// Turns Codex's report into events. It reports whole messages, not single words.
struct Reader {
    last: String,
    failed: Option<String>,
    started: Instant,
}

impl Reader {
    fn line(&mut self, line: &Value, host: &dyn Host) {
        let item = &line["item"];
        match line["type"].as_str().unwrap_or_default() {
            "thread.started" => {
                if let Some(id) = line["thread_id"].as_str() {
                    host.session(id);
                }
            }
            "turn.started" => self.started = Instant::now(),
            "item.started" => {
                if let Some((name, detail)) = tool(item) {
                    host.event(What::ToolStarted { call: text(&item["id"]), name, detail });
                }
            }
            "item.completed" => self.item(item, host),
            "turn.completed" => {
                let count = |name: &str| line["usage"][name].as_u64().unwrap_or(0);
                // The time includes its commands, so it says nothing about the model's speed.
                host.event(What::Usage { prompt: count("input_tokens"), completion: count("output_tokens"), millis: 0 });
            }
            "turn.failed" => self.failed = Some(text(&line["error"]["message"])),
            "error" => host.event(What::Note { text: text(&line["message"]) }),
            _ => {}
        }
    }

    fn item(&mut self, item: &Value, host: &dyn Host) {
        match item["type"].as_str().unwrap_or_default() {
            "agent_message" => {
                let said = text(&item["text"]);
                let gap = if self.last.is_empty() { "" } else { "\n\n" };
                host.event(What::Text { text: format!("{gap}{said}") });
                self.last = said;
            }
            "reasoning" => host.event(What::Thinking { text: text(&item["text"]) + "\n" }),
            kind => {
                let Some((name, detail)) = tool(item) else { return };
                let call = text(&item["id"]);
                if kind == "file_change" {
                    host.event(What::ToolStarted { call: call.clone(), name, detail }); // these only come when they're done
                }
                let output = text(&item["aggregated_output"]);
                if !output.is_empty() {
                    host.event(What::ToolOutput { call: call.clone(), text: shorten(output) });
                }
                host.event(What::ToolEnded { call, ok: item["status"] != "failed" });
            }
        }
    }
}

/// What to call something it does, if it's worth showing.
fn tool(item: &Value) -> Option<(String, String)> {
    Some(match item["type"].as_str()? {
        "command_execution" => {
            let command = item["command"].as_str().unwrap_or_default();
            let inner = command.split_once(" -lc ").map_or(command, |(_, inner)| inner);
            let bare = inner.strip_prefix('\'').and_then(|c| c.strip_suffix('\'')).unwrap_or(inner);
            ("shell".into(), bare.into())
        }
        "file_change" => {
            let files = item["changes"].as_array().into_iter().flatten().filter_map(|c| c["path"].as_str());
            ("edit".into(), files.collect::<Vec<_>>().join(", "))
        }
        "web_search" => ("web search".into(), text(&item["query"])),
        "mcp_tool_call" => (text(&item["tool"]), text(&item["server"])),
        _ => return None,
    })
}
