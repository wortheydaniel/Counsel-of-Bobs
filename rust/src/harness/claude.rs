//! Claude Code, through `claude -p`. Its events come as JSON, one per line.

use super::program::{Line, Program, find};
use super::stuck::{Same, Watch};
use super::{Ask, Ear, End, GONE, Heard, SILENT, Turn, Wish, is_dead};
use crate::text::{find_any_case, first, one_line};
use serde_json::{Value, json};
use std::io::Write;
use std::process::Command;
use std::time::{Duration, Instant};

/// Claude Code's own limits (code.claude.com/docs/en/env-vars), as far off as they go. A week for one command. One that Claude waits for goes
/// on in the background after 5 minutes. The wait for what's in the background has no end, and a command's output has the longest there is.
const NO_LIMITS: [(&str, &str); 5] = [
    ("BASH_DEFAULT_TIMEOUT_MS", "604800000"),
    ("BASH_MAX_TIMEOUT_MS", "604800000"),
    ("CLAUDE_CODE_AUTO_BACKGROUND_TIMEOUT_MS", "300000"),
    ("CLAUDE_CODE_PRINT_BG_WAIT_CEILING_MS", "0"),
    ("BASH_MAX_OUTPUT_LENGTH", "150000"),
];

pub fn turn(ask: &Ask, ear: &mut dyn Ear) -> Result<Turn, String> {
    let agent = ask.agent;
    let mut command = find("claude")?;
    command.args(["-p", "--output-format", "stream-json", "--verbose", "--permission-prompts", "none"]);
    // Newer models leave their thoughts out unless they're asked for.
    command.args(["--thinking-display", "summarized"]);
    command.args(["--permission-mode", if agent.mode.is_empty() { "acceptEdits" } else { &agent.mode }, "--allowedTools", &agent.tools]);
    for (option, value) in [("--append-system-prompt", ask.standing), ("--model", &agent.model), ("--effort", &agent.effort)] {
        if !value.is_empty() {
            command.args([option, value]);
        }
    }
    if !ask.session.is_empty() {
        command.args(["--resume", ask.session]);
    }
    command.current_dir(ask.folder).envs(NO_LIMITS);
    super::program::tag_agent(&mut command, &agent.name);
    let mut program = Program::start(&mut command, true).map_err(|e| format!("Claude Code didn't start: {e}"))?;
    // The prompt goes through a pipe. As an argument, Linux takes 128 KB at most, and one that starts with a dash would be an option.
    // It's written on a thread of its own, so nothing here waits for it. If Claude Code ends before it has read it, it says why itself.
    if let Some(mut input) = program.input.take() {
        let prompt = ask.prompt.to_string();
        std::thread::spawn(move || input.write_all(prompt.as_bytes()));
    }
    let (mut watch, mut same, mut worked, mut said_something) = (Watch::default(), Same::default(), false, false);
    let (mut output, mut result) = (String::new(), None);
    // Steps that aren't finished, and what you wrote meanwhile.
    let (mut open, mut tell) = (Vec::<(Value, String)>::new(), Vec::new());
    let end = loop {
        let event = match program.line() {
            Line::Text(line) => {
                let line = String::from_utf8_lossy(&line).into_owned();
                let event = serde_json::from_str::<Value>(&line).unwrap_or(Value::Null);
                if event.is_null() {
                    output += &line; // a complaint, in plain text
                }
                event
            }
            Line::Quiet => Value::Null,
            Line::End => break End::Done,
        };
        if let Some(session) = event["session_id"].as_str() {
            ear.hear(Heard::Session(session));
        }
        if let Some(model) = init_model(&event) {
            ear.hear(Heard::Model(model));
        }
        let mut stuck = None;
        for part in event["message"]["content"].as_array().into_iter().flatten() {
            said_something = true;
            match part["type"].as_str().unwrap_or("") {
                "thinking" => {
                    ear.hear(Heard::Thinking);
                    if let Some(text) = thought_text(part) {
                        ear.hear(Heard::Thought(text));
                    }
                }
                "text" => {
                    let text = part["text"].as_str().unwrap_or("").trim();
                    ear.hear(Heard::Said(text));
                    stuck = watch.add(text).then(|| "it kept repeating the same words".to_string()).or(stuck);
                }
                "tool_use" => {
                    worked = true;
                    let step = step(part);
                    ear.hear(Heard::Step(&step));
                    open.push((part["id"].clone(), step));
                }
                "tool_result" => {
                    let output = result_text(&part["content"]);
                    ear.hear(Heard::Output(&output));
                    let at = open.iter().position(|(id, _)| *id == part["tool_use_id"]);
                    let step = at.map_or(String::new(), |at| open.remove(at).1);
                    if !output.is_empty() && same.add(format!("{step}\n{output}")) {
                        stuck = Some(format!("it kept doing the same thing: {}", first(&one_line(&step), 80)));
                    }
                }
                _ => {}
            }
        }
        if event["type"] == "result" {
            result = Some(event);
        }
        if let Some(why) = stuck {
            break End::Stuck(why);
        }
        match ear.wish() {
            Some(Wish::Stop) => break End::Stopped,
            Some(Wish::Tell(text)) => tell.push(text),
            None => {}
        }
        if !tell.is_empty() && open.is_empty() && result.is_none() {
            break End::Told(tell.join("\n")); // between two steps, so nothing is cut off in the middle
        }
        if is_dead(agent, program.alive.elapsed()) {
            break End::Stuck(format!("no sign of life for {} minutes", SILENT.as_secs() / 60));
        }
    };
    let end = if tell.is_empty() || end != End::Done { end } else { End::Told(tell.join("\n")) };
    let wrote = |result: &Value| result["usage"]["output_tokens"].as_u64().unwrap_or(0);
    if end != End::Done {
        return Ok(Turn { said: String::new(), worked, wrote: 0, end }); // dropping the program ends it
    }
    output += &program.errors();
    let code = program.finish(Duration::from_secs(5));
    let failed = result.as_ref().is_none_or(|r| r["is_error"] == true);
    let about = result.as_ref().map_or(String::new(), Value::to_string) + "\n" + &output;
    if failed && !ask.session.is_empty() && !said_something && session_is_gone(&about) {
        return Err(GONE.into());
    }
    let Some(result) = result else {
        let why =
            output.trim().lines().last().map_or_else(|| format!("exit code {}", code.unwrap_or(-1)), |l| first(&one_line(l), 300).into());
        return Err(format!("Claude Code stopped before finishing: {why}"));
    };
    let said = result["result"].as_str().unwrap_or("").trim().to_string();
    if failed {
        return Err(if said.is_empty() { "Claude Code stopped with an error".into() } else { said });
    }
    Ok(Turn { said, worked, wrote: wrote(&result), end })
}

/// Only `system/init` events report the active model name.
fn init_model(event: &Value) -> Option<&str> {
    (event["type"] == "system" && event["subtype"] == "init").then(|| event["model"].as_str()).flatten().filter(|m| !m.is_empty())
}

/// `None` when empty so callers don't record blank thought chunks.
fn thought_text(part: &Value) -> Option<&str> {
    part["thinking"].as_str().filter(|t| !t.is_empty())
}

fn step(call: &Value) -> String {
    let (name, given) = (call["name"].as_str().unwrap_or("a step"), &call["input"]);
    if let Some(command) = given["command"].as_str() {
        return format!("$ {command}");
    }
    let on = ["file_path", "path", "pattern", "query", "url", "description"].iter().find_map(|k| given[k].as_str()).unwrap_or("");
    format!("{name} {on}").trim().to_string()
}

fn result_text(content: &Value) -> String {
    let parts = content.as_array().into_iter().flatten().filter_map(|p| p["text"].as_str());
    content.as_str().map_or_else(|| parts.collect::<Vec<_>>().join("\n"), str::to_string)
}

/// The conversation it should go on with doesn't exist. This only counts if it did nothing at all: once it has said or done something, the
/// same words can come from what it read, and running it again would do the work twice.
fn session_is_gone(output: &str) -> bool {
    let gone = |l: &str| {
        let after = find_any_case(l, "session").and_then(|at| l.get(at + "session".len()..));
        let after = after.filter(|s| !s.starts_with(|c: char| c.is_alphanumeric() || c == '_'));
        find_any_case(l, "no conversation found").is_some() || after.is_some_and(|s| find_any_case(s, "not found").is_some_and(|i| i < 60))
    };
    output.lines().any(gone)
}

/// How long asking Claude Code for its models and effort levels may take.
const CHOICES_WAIT: Duration = Duration::from_secs(30);

fn ended(program: &Program, how: &str) -> String {
    let errors = program.errors();
    let last = errors.lines().rfind(|l| !l.trim().is_empty()).unwrap_or(how);
    format!("Claude Code ended: {}", first(&one_line(last), 300))
}

/// Parses Claude Code's `initialize` control response. Drops the `"default"` alias from `models` (keeping its
/// `resolvedModel` in `default_model`) and never falls back to default effort levels when a chosen model lists none.
fn parse_choices(response: &Value, agent: &crate::agents::Agent) -> Result<super::Choices, String> {
    match response["subtype"].as_str() {
        Some("error") => {
            let msg = response["error"].as_str().unwrap_or("no reason given");
            return Err(format!("Claude Code: {}", first(&one_line(msg), 300)));
        }
        Some("success") => {}
        _ => return Err("Claude Code sent an unexpected answer".into()),
    }
    let Some(entries) = response["response"]["models"].as_array() else {
        return Err("Claude Code sent no model list".into());
    };
    let listed: Vec<&Value> = entries.iter().filter(|m| m["value"].as_str().is_some_and(|v| !v.is_empty() && v != "default")).collect();
    let default = entries.iter().find(|m| m["value"] == "default");
    let default_model = default.and_then(|m| m["resolvedModel"].as_str()).filter(|s| !s.is_empty()).map(str::to_string);
    let models = listed
        .iter()
        .filter_map(|m| {
            let value = m["value"].as_str()?.to_string();
            let name = m["displayName"].as_str().filter(|s| !s.is_empty()).unwrap_or(&value).to_string();
            Some(super::Choice { value, name })
        })
        .collect();
    let wanted = agent.model.as_str();
    // Match by alias value first, then by the resolved model id.
    let matched = (!wanted.is_empty())
        .then(|| listed.iter().find(|m| m["value"] == wanted).or_else(|| listed.iter().find(|m| m["resolvedModel"] == wanted)).copied())
        .flatten();
    let current_model = matched.and_then(|m| m["value"].as_str()).map(str::to_string);
    let efforts: Vec<super::Choice> = matched
        .or(default)
        .and_then(|m| m["supportedEffortLevels"].as_array())
        .into_iter()
        .flatten()
        .filter_map(|e| {
            let value = e.as_str().filter(|s| !s.is_empty())?.to_string();
            Some(super::Choice { name: value.clone(), value })
        })
        .collect();
    let current_effort = (!agent.effort.is_empty() && efforts.iter().any(|c| c.value == agent.effort)).then(|| agent.effort.clone());
    Ok(super::Choices { models, efforts, default_model, current_model, current_effort, model_error: None })
}

/// Queries `claude` via the `stream-json` `initialize` control request without sending a prompt, ignoring non-JSON noise.
fn choices_from(command: &mut Command, agent: &crate::agents::Agent, wait: Duration) -> Result<super::Choices, String> {
    command.args(["-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose"]).current_dir(std::env::temp_dir());
    let mut program = Program::start(command, true).map_err(|e| format!("Claude Code didn't start: {e}"))?;
    let ask = json!({"type": "control_request", "request_id": "1", "request": {"subtype": "initialize"}});
    let sent = program
        .input
        .as_mut()
        .ok_or_else(|| "Claude Code isn't listening any more".to_string())
        .and_then(|input| input.write_all(format!("{ask}\n").as_bytes()).and_then(|()| input.flush()).map_err(|e| e.to_string()));
    if let Err(e) = sent {
        return Err(ended(&program, &e));
    }
    let start = Instant::now();
    let response = loop {
        if start.elapsed() >= wait {
            return Err(format!("Claude Code didn't answer within {} seconds", wait.as_secs()));
        }
        let line = match program.line() {
            Line::Text(line) => line,
            Line::Quiet => continue,
            Line::End => return Err(ended(&program, "it closed the connection")),
        };
        let Ok(event) = serde_json::from_slice::<Value>(&line) else { continue };
        if event["type"] == "control_response" && event["response"]["request_id"].as_str().is_none_or(|id| id == "1") {
            break event["response"].clone();
        }
    };
    program.finish(Duration::from_secs(2));
    parse_choices(&response, agent)
}

pub fn choices(agent: &crate::agents::Agent) -> Result<super::Choices, String> {
    choices_from(&mut find("claude")?, agent, CHOICES_WAIT)
}

pub fn check() -> Result<String, String> {
    let done = find("claude")?.arg("--version").output().map_err(|e| format!("Claude Code didn't start: {e}"))?;
    let version = String::from_utf8_lossy(&done.stdout).trim().to_string();
    if done.status.success() { Ok(version) } else { Err("Claude Code doesn't run".into()) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_lost_conversation_is_recognized() {
        assert!(session_is_gone("x\nNo conversation found with session ID: 5"));
        assert!(session_is_gone("Error: Session 123 not found"));
        assert!(!session_is_gone("file not found") && !session_is_gone("rate limit"));
        assert!(!session_is_gone("session_settings.json: file not found"));
    }

    #[test]
    fn steps_have_a_name() {
        assert_eq!(step(&json!({"name": "Bash", "input": {"command": "ls", "description": "List"}})), "$ ls");
        assert_eq!(step(&json!({"name": "Read", "input": {"file_path": "/a/b"}})), "Read /a/b");
        assert_eq!(result_text(&json!([{"type": "text", "text": "a"}, {"type": "image"}])), "a");
    }

    #[test]
    fn thinking_text_is_extracted_when_present() {
        assert_eq!(thought_text(&json!({"type": "thinking", "thinking": "Let me check."})), Some("Let me check."));
        assert_eq!(thought_text(&json!({"type": "thinking", "thinking": ""})), None);
        assert_eq!(thought_text(&json!({"type": "thinking"})), None);
    }

    #[test]
    fn init_model_is_extracted_from_system_init() {
        assert_eq!(init_model(&json!({"type": "system", "subtype": "init", "model": "test-model-1"})), Some("test-model-1"));
        assert_eq!(init_model(&json!({"type": "system", "subtype": "init", "model": ""})), None);
        assert_eq!(init_model(&json!({"type": "system", "subtype": "other", "model": "test-model-1"})), None);
        assert_eq!(init_model(&json!({"type": "result", "model": "test-model-1"})), None);
    }

    fn fake_claude(temp: &crate::desk::Temp, body: &str) -> Command {
        Command::new(temp.program("fake-claude", &format!("#!/bin/sh\n{body}\n")))
    }

    fn claude_agent(model: &str, effort: &str) -> crate::agents::Agent {
        crate::agents::Agent::from(&json!({"name": "claude", "harness": "claude", "model": model, "effort": effort})).unwrap()
    }

    #[test]
    fn choices_asks_claude_and_handles_models_efforts_errors_and_timeouts() {
        let temp = crate::desk::Temp::new();
        let reply = json!({
            "type": "control_response",
            "response": {
                "subtype": "success",
                "request_id": "1",
                "response": {
                    "account": {"email": "private@example.invalid", "token": "secret-tok"},
                    "models": [
                        {"value": "default", "resolvedModel": "demo-big-2", "displayName": "Default (recommended)", "supportedEffortLevels": ["low", "high"]},
                        {"value": "big", "resolvedModel": "demo-big-2", "displayName": "Big 2", "supportedEffortLevels": ["low", "high"]},
                        {"value": "demo-med-1", "resolvedModel": "demo-med-1", "displayName": "Medium 1", "supportedEffortLevels": ["medium", "max"]},
                        {"value": "demo-small-1", "resolvedModel": "demo-small-1", "displayName": "Small 1"}
                    ]
                }
            }
        });
        let script = format!(
            concat!(
                "test \"$*\" = '-p --input-format stream-json --output-format stream-json --verbose' || exit 2\n",
                "IFS= read -r req || exit 3\n",
                "case \"$req\" in *'\"subtype\":\"initialize\"'*) ;; *) exit 4 ;; esac\n",
                "printf 'not json noise\\n'\n",
                "printf '{{\"type\":\"system\",\"subtype\":\"init\"}}\\n'\n",
                "printf '{{}}\\n'\n",
                "printf '%s\\n' '{}'\n",
                "cat >/dev/null\n",
            ),
            reply.to_string().replace('\'', "'\\''")
        );
        let mut cmd = fake_claude(&temp, &script);
        let got = choices_from(&mut cmd, &claude_agent("", "high"), Duration::from_secs(5)).unwrap();
        assert_eq!(got.default_model.as_deref(), Some("demo-big-2"));
        assert_eq!(got.models.iter().map(|c| c.value.as_str()).collect::<Vec<_>>(), ["big", "demo-med-1", "demo-small-1"]);
        assert_eq!(got.models.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["Big 2", "Medium 1", "Small 1"]);
        assert_eq!(got.current_model, None);
        assert_eq!(got.efforts.iter().map(|c| c.value.as_str()).collect::<Vec<_>>(), ["low", "high"]);
        assert_eq!(got.current_effort.as_deref(), Some("high"));
        assert!(!format!("{got:?}").contains("private@example.invalid") && !format!("{got:?}").contains("secret-tok"));

        let mut cmd = fake_claude(&temp, &script);
        let med = choices_from(&mut cmd, &claude_agent("demo-med-1", "max"), Duration::from_secs(5)).unwrap();
        assert_eq!(med.current_model.as_deref(), Some("demo-med-1"));
        assert_eq!(med.efforts.iter().map(|c| c.value.as_str()).collect::<Vec<_>>(), ["medium", "max"]);
        assert_eq!(med.current_effort.as_deref(), Some("max"));

        let mut cmd = fake_claude(&temp, &script);
        let by_res = choices_from(&mut cmd, &claude_agent("demo-big-2", "low"), Duration::from_secs(5)).unwrap();
        assert_eq!(by_res.current_model.as_deref(), Some("big"));
        assert_eq!(by_res.efforts.iter().map(|c| c.value.as_str()).collect::<Vec<_>>(), ["low", "high"]);
        assert_eq!(by_res.current_effort.as_deref(), Some("low"));

        let mut cmd = fake_claude(&temp, &script);
        let small = choices_from(&mut cmd, &claude_agent("demo-small-1", "high"), Duration::from_secs(5)).unwrap();
        assert_eq!(small.current_model.as_deref(), Some("demo-small-1"));
        assert!(small.efforts.is_empty());
        assert_eq!(small.current_effort, None);

        let mut cmd = fake_claude(&temp, &script);
        let gone = choices_from(&mut cmd, &claude_agent("old-model-9", "low"), Duration::from_secs(5)).unwrap();
        assert_eq!(gone.current_model, None);
        assert_eq!(gone.efforts.iter().map(|c| c.value.as_str()).collect::<Vec<_>>(), ["low", "high"]);

        let err_reply = json!({
            "type": "control_response",
            "response": {"subtype": "error", "request_id": "1", "error": "not signed in", "account": "secret-acct"}
        });
        let err_script = format!("IFS= read -r _req\nprintf '%s\\n' '{}'\ncat >/dev/null\n", err_reply.to_string().replace('\'', "'\\''"));
        let mut cmd = fake_claude(&temp, &err_script);
        let err = choices_from(&mut cmd, &claude_agent("", ""), Duration::from_secs(5)).unwrap_err();
        assert_eq!(err, "Claude Code: not signed in");

        let mut cmd = fake_claude(&temp, "IFS= read -r _req\nsleep 60\n");
        let start = Instant::now();
        let err = choices_from(&mut cmd, &claude_agent("", ""), Duration::from_secs(1)).unwrap_err();
        assert!(err.contains("didn't answer"), "unexpected error: {err}");
        assert!(start.elapsed() < Duration::from_secs(4), "timeout took too long: {:?}", start.elapsed());
    }
}
