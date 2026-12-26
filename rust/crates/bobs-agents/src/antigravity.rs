//! Google's Antigravity CLI on the owner's plan. Its commands run in its own sandbox: it can change the project, and
//! temporary files and caches.
//!
//! Google allows other programs to start the unchanged `agy` like this, but not to use its login themselves. So this
//! never touches the login: <https://antigravity.google/docs/faq>

use crate::claude::{shorten, text};
use crate::program::{Finish, end_leftovers, find, run};
use crate::{End, Host, RULES, Turn};
use bobs_proto::json::{Value, json};
use bobs_proto::{EndState, Stop, Subscription, What};
use bobs_sandbox::{CLOSED, Closed, git_folders};
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

/// It ends its turn at the first thing that would need the owner's yes, so it's told that there won't be one.
const NOBODY: &str = "Nobody can approve anything while you work. So never ask to run a command outside your sandbox, and don't write \
outside the project: that would end your turn. Say in your report what you couldn't do. You can look at git here, but not change \
anything in .git: no commits, no staging and no other branch.\n\
Your answers are read in a terminal: write file names as plain text, never as links.";
const GO_ON: &str = "That isn't allowed here, and nobody can approve it. Don't try it again or work around it. Go on without it and finish. \
In your report, say what you couldn't do.";
/// Linux doesn't start a program with an argument that's longer than this.
const MAX_ARGUMENT: usize = 128 << 10;
/// How often it's told to go on in one turn.
const TIMES: u32 = 5;
/// Places in the home folder with keys and logins, which it has no reason to read.
const SECRET: [&str; 14] = [
    ".ssh",
    ".gnupg",
    ".aws",
    ".azure",
    ".kube",
    ".docker",
    ".claude",
    ".codex",
    ".netrc",
    ".git-credentials",
    ".password-store",
    ".local/share/keyrings",
    ".config/gh",
    ".config/gcloud",
];

pub struct Antigravity<'a> {
    pub settings: &'a Subscription,
    pub project: &'a Path,
    /// The owner's key for a paid service. It has no reason to read that either.
    pub key: &'a Path,
    pub time: Duration,
}

impl Antigravity<'_> {
    /// Work on a turn. `session` is what [`Host::session`] last got.
    pub fn run(&self, turn: &Turn, session: Option<&str>, host: &dyn Host, stop: &Stop) -> End {
        let end = Instant::now() + self.time;
        let closed = if turn.changes { CLOSED } else { "" };
        let first = format!("{}\n\n{RULES}\n\n{NOBODY}\n{closed}\n\n---\n\n{}", turn.about, turn.ask);
        let (mut ask, mut session) = (first.clone(), session.map(String::from));
        let mut told = 0;
        loop {
            match self.once(turn, &ask, session.as_deref(), end, host, stop) {
                Ok(Went::Ended(end)) => return end,
                Ok(Went::Refused { what, session: Some(id) }) if told < TIMES => {
                    host.event(What::Note { text: format!("It wasn't allowed to do something ({what}), so it goes on without it.") });
                    told += 1;
                    ask = GO_ON.into();
                    session = Some(id);
                }
                Ok(Went::Refused { what, .. }) => {
                    return End::new(EndState::Error, format!("it kept trying what it isn't allowed to do: {what}"));
                }
                Err(why) if told == 0 && session.is_some() && why.contains("conversation") && why.contains("not found") => {
                    host.event(What::Note { text: "Antigravity no longer has the earlier part of this chat, so it starts over.".into() });
                    session = None;
                }
                Err(why) => return End::new(EndState::Error, why),
            }
        }
    }

    fn once(&self, turn: &Turn, ask: &str, session: Option<&str>, end: Instant, host: &dyn Host, stop: &Stop) -> Result<Went, String> {
        // What's in these reaches other agents, or runs outside its sandbox. They have to be there for as long as it works.
        let closed = if turn.changes { Some(Closed::new(self.project).map_err(|e| e.to_string())?) } else { None };
        let limits = self.limits(turn, closed.as_ref()).map_err(|e| format!("couldn't look through the project: {e}"))?.to_string();
        if limits.len() >= MAX_ARGUMENT {
            return Err("there are too many git repos in this project to protect them all. Give it a smaller folder as its project".into());
        }
        let mut command = Command::new(find("agy", self.settings.program.as_deref())?);
        command.args(["--input-format", "stream-json", "--output-format", "stream-json", "--no-server", "--sandbox"]);
        command.arg("--settings").arg(limits);
        if let Some(model) = &self.settings.model {
            command.args(["--model", model]);
        }
        if let Some(id) = session {
            command.args(["--conversation", id]);
        }
        let input = json!({"event": "user", "message": {"content": ask}}).to_string() + "\n";
        let mut reader = Reader::default();
        let left = end.saturating_duration_since(Instant::now());
        let done = run(command, self.project, &turn.mark, &input, left, stop, &mut |line| reader.line(line, host));
        if !turn.mark.is_empty() {
            // Its commands aren't in its process group, and can outlive it.
            end_leftovers(std::slice::from_ref(&turn.mark));
        }
        let done = done.map_err(|e| format!("Antigravity couldn't start: {e}"))?;
        let status = match done.finish {
            Finish::Stopped => return Ok(Went::Ended(End::new(EndState::Stopped, "stopped"))),
            Finish::TimedOut => return Err(format!("stopped at the time limit of {} minutes", self.time.as_secs() / 60)),
            Finish::Exited(status) => status,
        };
        let result = reader.result.unwrap_or_default();
        let said = result["response"].as_str().unwrap_or_default().trim();
        if result["status"] == "SUCCESS" {
            let refused: Vec<_> = result["denied_actions"].as_array().into_iter().flatten().map(|a| text(&a["action"])).collect();
            if !refused.is_empty() && (reader.cut_off || said.is_empty()) {
                return Ok(Went::Refused { what: refused.join(", "), session: reader.session });
            }
            if !said.is_empty() {
                return Ok(Went::Ended(End::answer(said)));
            }
        }
        Err(match result["error"].as_str().filter(|e| !e.is_empty()) {
            Some(why) => why.into(),
            None => format!("Antigravity ended without an answer ({status}). {}", done.errors.trim()),
        })
    }

    /// Its settings for this turn only. They don't change the owner's own.
    fn limits(&self, turn: &Turn, closed: Option<&Closed>) -> io::Result<Value> {
        let real = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.into());
        let write = |path: &Path| format!("write_file({})", real(path).display());
        let project = real(self.project);
        // A rule that says no wins from one that says yes. What no rule is about would need the owner's yes.
        let mut allow = vec!["read_file(/)".to_string()];
        let mut deny: Vec<_> = ["command(sudo)", "mcp(*)", "read_url(*)", "execute_url(*)"].map(String::from).into();
        let home = std::env::home_dir().unwrap_or_default();
        let secret = SECRET.iter().map(|s| home.join(s)).filter(|s: &PathBuf| !project.starts_with(s));
        deny.extend(secret.map(|s| format!("read_file({})", s.display())));
        // Also when it's behind a link, and when the owner only saves one while this works.
        let folder = self.key.parent().map(real).unwrap_or_default();
        let mut key = vec![self.key.to_path_buf(), real(self.key), folder.join(self.key.file_name().unwrap_or_default())];
        key.sort();
        key.dedup();
        deny.extend(key.iter().map(|k| format!("read_file({})", k.display())));
        deny.extend(turn.skills.as_deref().map(write));
        if turn.changes {
            allow.push(write(&project));
            allow.extend(turn.new_skills.as_deref().map(write));
            // Git runs hooks outside the sandbox too.
            deny.extend(git_folders(&project)?.iter().map(|p| write(p)));
            deny.extend(closed.into_iter().flat_map(Closed::folders).map(|p| write(p)));
        } else {
            deny.push(write(&project));
        }
        Ok(json!({
            "agentMode": "", // "auto" would let it decide by itself to run things outside the sandbox
            "enableTerminalSandbox": true,
            "toolPermission": "proceed-in-sandbox",
            "permissions": {"allow": allow, "deny": deny},
        }))
    }
}

/// How one start of it went.
enum Went {
    Ended(End),
    /// It stopped because it wanted something that it isn't allowed to do.
    Refused {
        what: String,
        session: Option<String>,
    },
}

/// Turns Antigravity's report into events.
#[derive(Default)]
struct Reader {
    session: Option<String>,
    result: Option<Value>,
    /// The step that last said something.
    speaking: Option<u64>,
    /// The last thing it did was use a tool, so what it said before that isn't its answer.
    cut_off: bool,
}

impl Reader {
    fn line(&mut self, line: &Value, host: &dyn Host) {
        match line["event"].as_str().unwrap_or_default() {
            "init" => {
                if let Some(id) = line["conversation_id"].as_str().filter(|id| !id.is_empty()) {
                    host.session(id);
                    self.session = Some(id.into());
                }
            }
            "step_update" => self.step(&line["step_update"], host),
            "result" => self.result = Some(line["result"].clone()),
            _ => {}
        }
    }

    fn step(&mut self, step: &Value, host: &dyn Host) {
        if step["conversation_id"].as_str() != self.session.as_deref() {
            return; // something a helper of its own does
        }
        let (at, ended) = (step["step_index"].as_u64().unwrap_or(0), step["state"] != "ACTIVE");
        match step["step_type"].as_str().unwrap_or_default() {
            "agent_response" => {
                let said = step["text_delta"].as_str().unwrap_or_default();
                let said = if ended { said.trim_end() } else { said };
                if !said.is_empty() {
                    let gap = if self.speaking.is_some_and(|s| s != at) { "\n\n" } else { "" };
                    host.event(What::Text { text: format!("{gap}{said}") });
                    self.speaking = Some(at);
                    self.cut_off = false;
                }
                if step["usage"].is_object() {
                    let count = |name: &str| step["usage"][name].as_u64().unwrap_or(0);
                    let millis = Duration::try_from_secs_f64(step["duration_seconds"].as_f64().unwrap_or(0.0)).unwrap_or_default();
                    host.event(What::Usage {
                        prompt: count("input_tokens") + count("cache_read_tokens"),
                        completion: count("output_tokens"),
                        millis: millis.as_millis() as u64,
                    });
                }
            }
            "tool" => {
                self.cut_off = true;
                let call = at.to_string();
                if ended {
                    self.tool_ended(call, step, host);
                } else {
                    let name = match step["tool_name"].as_str().unwrap_or("tool") {
                        "run_command" => "shell".into(),
                        name => name.replace('_', " "),
                    };
                    host.event(What::ToolStarted { call, name, detail: detail(&step["tool_info"]["parameters"]) });
                }
            }
            _ => {}
        }
    }

    fn tool_ended(&self, call: String, step: &Value, host: &dyn Host) {
        let (info, mut ok) = (&step["tool_info"], step["state"] == "DONE");
        let mut output = info["output"].as_str().or(info["error"]["message"].as_str()).unwrap_or_default().replace("\r\n", "\n");
        if let Some(rest) = output.strip_prefix("Command exited with code ") {
            ok &= rest.starts_with("0.");
            // Before this come hints for the model.
            output = rest.split_once("Command output:\n").map(|(_, o)| o.to_string()).unwrap_or_default();
        }
        if !output.is_empty() {
            host.event(What::ToolOutput { call: call.clone(), text: shorten(output) });
        }
        host.event(What::ToolEnded { call, ok });
    }
}

/// What a tool works on: the part of its input that people want to see.
fn detail(input: &Value) -> String {
    let known = ["CommandLine", "Path", "Query", "query", "Url"].iter().find_map(|f| input[*f].as_str());
    let any = || input.as_object().into_iter().flatten().find_map(|(_, v)| v.as_str());
    known.or_else(any).unwrap_or_default().into()
}
