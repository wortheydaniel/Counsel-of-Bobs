//! Which models a command-line agent can use. Each is asked itself, so new ones show up without a change here.
//! Asking doesn't use a model, so it costs nothing.

use crate::Acp;
use crate::program::{Finish, find, run_lines};
use bobs_proto::json::{self, Value};
use bobs_proto::{CardKind, ModelOffer, Stop};
use std::path::Path;
use std::process::Command;
use std::time::Duration;

const TIME: Duration = Duration::from_secs(20);

/// The models that a card's agent offers, its own default first. It runs in `folder`.
pub fn models(kind: &CardKind, folder: &Path) -> Result<Vec<ModelOffer>, String> {
    let (name, settings, arguments, input): (_, _, &[&str], _) = match kind {
        CardKind::Acp(settings) => {
            let offers = Acp { settings, project: folder, time: TIME }.models()?;
            return if offers.is_empty() {
                Err(format!("{} lets nobody choose a model", settings.program()))
            } else {
                Ok(own_first(settings.program(), offers))
            };
        }
        CardKind::ModelServer(_) | CardKind::OpenRouter(_) => return Err("this one is asked in another way".into()),
        CardKind::ClaudeCode(s) => (
            "claude",
            s,
            &["-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose"],
            "{\"type\":\"control_request\",\"request_id\":\"1\",\"request\":{\"subtype\":\"initialize\"}}\n",
        ),
        CardKind::Codex(s) => ("codex", s, &["debug", "models"], ""),
        CardKind::Antigravity(s) => ("agy", s, &["models"], ""),
    };
    let mut command = Command::new(find(name, settings.program.as_deref())?);
    command.args(arguments);
    let mut offers = Vec::new();
    let done = run_lines(command, folder, "", input, TIME, &Stop::new(), &mut |line| match kind {
        CardKind::ClaudeCode(_) => offers.extend(json::from_slice(line).iter().flat_map(claude)),
        CardKind::Codex(_) => offers.extend(json::from_slice(line).iter().flat_map(codex)),
        _ => offers.extend(antigravity(&String::from_utf8_lossy(line))),
    });
    let done = done.map_err(|e| format!("{name} couldn't start: {e}"))?;
    if offers.is_empty() {
        let why = if matches!(done.finish, Finish::TimedOut) { "it took too long" } else { done.errors.trim() };
        return Err(format!("{name} didn't say which models it has. {why}").trim().into());
    }
    Ok(own_first(name, offers))
}

/// With what the agent itself is set to at the start, if it doesn't list that.
fn own_first(name: &str, mut offers: Vec<ModelOffer>) -> Vec<ModelOffer> {
    if !offers.iter().any(|o| o.model.is_none()) {
        let about = format!("what {name} itself is set to");
        offers.insert(0, ModelOffer { name: "Default".into(), about, ..ModelOffer::default() });
    }
    offers
}

fn offer(model: &Value, name: &Value, about: &Value) -> Option<ModelOffer> {
    let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
    let model = text(model);
    let name = Some(text(name)).filter(|n| !n.is_empty()).unwrap_or(model.clone());
    (!model.is_empty()).then(|| ModelOffer { model: Some(model), name, about: text(about), ..ModelOffer::default() })
}

/// The answer that programs built on Claude Code get when they start it.
fn claude(line: &Value) -> Vec<ModelOffer> {
    let all = line["response"]["response"]["models"].as_array().into_iter().flatten();
    let offers = all.filter_map(|m| offer(&m["value"], &m["displayName"], &m["description"]));
    offers.map(|o| if o.model.as_deref() == Some("default") { ModelOffer { model: None, ..o } } else { o }).collect()
}

fn codex(line: &Value) -> Vec<ModelOffer> {
    let all = line["models"].as_array().into_iter().flatten().filter(|m| m["visibility"] != "hide");
    all.filter_map(|m| offer(&m["slug"], &m["display_name"], &m["description"])).collect()
}

/// `gemini-4-neon-high`, a tab, and what it's called.
fn antigravity(line: &str) -> Option<ModelOffer> {
    let (model, name) = line.trim().split_once('\t')?;
    offer(&model.trim().into(), &name.trim().into(), &Value::Null)
}
