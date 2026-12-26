//! The owner's keys for paid services. They're kept apart from the cards, in a file that only the owner can read.

use bobs_agents::key_file;
use bobs_store::{Paths, write_whole};
use std::fs;
use std::io::{self, BufRead, ErrorKind, IsTerminal, Read};

/// Far more than any key has.
const LONGEST: u64 = 4_096;

pub fn run(paths: &Paths, arguments: &[String]) -> Result<(), String> {
    let words: Vec<_> = arguments.iter().map(String::as_str).collect();
    let file = paths.openrouter_key();
    match words[..] {
        ["openrouter"] => {
            write_whole(&file, key_file(&paste()?)?.as_bytes()).map_err(|e| format!("{}: {e}", file.display()))?;
            println!("Saved. To use it: bobs card add openrouter --model MODEL");
            println!(
                "Unless you say otherwise for a card, your work only goes to providers that OpenRouter counts as keeping nothing. Some of those may still keep it for a \
                 while, to look for abuse. To rule that out too, choose \"ZDR only\" at https://openrouter.ai/settings/privacy"
            );
        }
        ["openrouter", "--clear"] => match fs::remove_file(&file) {
            Err(e) if e.kind() != ErrorKind::NotFound => return Err(format!("{}: {e}", file.display())),
            _ => println!("ok"),
        },
        // It would stay in the shell's history, and every program could see it while this runs.
        ["openrouter", ..] => return Err("don't put the key in the command. Run `bobs key openrouter` and paste it when it asks".into()),
        _ => return Err("which key? There's only `bobs key openrouter`".into()),
    }
    Ok(())
}

/// The first line of what's piped in, or what's typed. That isn't shown.
fn paste() -> Result<String, String> {
    let input = io::stdin();
    if input.is_terminal() {
        let typed = bobs_tui::ask_hidden("Paste your OpenRouter key and press Enter. It isn't shown: ").map_err(|e| e.to_string())?;
        return typed.ok_or("nothing was saved".into());
    }
    let mut line = String::new();
    input.lock().take(LONGEST).read_line(&mut line).map_err(|e| e.to_string())?;
    Ok(line)
}
