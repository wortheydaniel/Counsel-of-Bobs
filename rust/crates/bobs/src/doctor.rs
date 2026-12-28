//! Checks that everything works, and says what to do if it doesn't.

use bobs_agents::{OpenRouter, find, program_at};
use bobs_models::OpenAiServer;
use bobs_proto::{Card, CardKind, ModelServer, Project, Subscription, printable};
use bobs_sandbox::selftest;
use bobs_store::{Paths, read_json};
use std::fs;
use std::os::unix::fs::DirBuilderExt;
use std::path::Path;

/// Prints what it finds. True if all is well.
pub fn run(paths: &Paths) -> Result<bool, String> {
    let mut good = true;
    // Not in our data folder: folders above a project exist in the sandbox, as empty ones, which would look like a leak.
    let top = std::env::temp_dir().join(format!("bobs-selftest-{}", std::process::id()));
    fs::DirBuilder::new().mode(0o700).create(&top).map_err(|e| format!("{}: {e}", top.display()))?;
    let checks = selftest(&top, &[&paths.config, &paths.data, &paths.run]);
    let _ = fs::remove_dir_all(&top);
    match checks {
        Err(e) => {
            good = false;
            println!("sandbox: can't start: {e}");
        }
        Ok(checks) => {
            let wrong: Vec<_> = checks.iter().filter(|c| !c.ok()).collect();
            good &= wrong.is_empty();
            println!("sandbox: {} of {} checks passed", checks.len() - wrong.len(), checks.len());
            for c in wrong {
                println!("  {} it to: {}", if c.allowed { "should allow but doesn't let" } else { "MUST NOT allow but lets" }, c.what);
            }
        }
    }
    let cards: Vec<Card> = read_json(&paths.cards()).map_err(|e| e.to_string())?.unwrap_or_default();
    if cards.is_empty() {
        println!("cards: none yet; add one with `bobs card add`");
    }
    for card in cards {
        let ok = |()| "ok".to_string();
        let program = |name: &str, s: &Subscription| find(name, s.program.as_deref()).map(drop).map(ok);
        let state = match &card.kind {
            CardKind::ClaudeCode(s) => program("claude", s),
            CardKind::Codex(s) => program("codex", s),
            CardKind::Antigravity(s) => program("agy", s),
            CardKind::Acp(s) => program_at(s.command.first().map_or("", String::as_str)).map(drop).map(ok),
            CardKind::OpenRouter(s) => OpenRouter::new(s, &paths.openrouter_key()).and_then(|o| o.check()),
            CardKind::ModelServer(server) => check(server).map(ok),
        };
        good &= state.is_ok();
        println!("{}: {}", card.name, state.unwrap_or_else(|why| why));
    }
    let projects: Vec<Project> = read_json(&paths.projects()).map_err(|e| e.to_string())?.unwrap_or_default();
    for p in projects.iter().filter(|p| !Path::new(&p.folder).is_dir()) {
        good = false;
        println!("project {}: {} is gone. `bobs project remove {}` takes it off the list", p.name, printable(&p.folder), p.name);
    }
    if python_runs() {
        println!("note: the Python version is running too. That's fine, as long as they don't work in the same folder");
    }
    Ok(good)
}

/// Whether the Python version's watcher is there.
fn python_runs() -> bool {
    let all = fs::read_dir("/proc").into_iter().flatten().flatten();
    all.filter_map(|e| fs::read(e.path().join("cmdline")).ok()).any(|line| {
        let words: Vec<_> = line.split(|b| *b == 0).filter(|w| !w.is_empty()).collect();
        words.len() == 3 && words[1].ends_with(b"/agents.py") && words[2] == b"watch"
    })
}

fn check(server: &ModelServer) -> Result<(), String> {
    let models = OpenAiServer::models(&server.url).map_err(|e| e.to_string())?;
    match models.iter().find(|(name, _)| *name == server.model) {
        None => Err(format!("the server doesn't have {}", server.model)),
        Some((_, Some(real))) if *real < server.context => {
            Err(format!("the card says {} tokens of context, but the server only has {real}", server.context))
        }
        Some(_) => Ok(()),
    }
}
