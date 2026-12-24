//! The owner's keys for paid services. They're kept apart from the cards, in a file that only the owner can read.

use bobs_agents::key_file;
use bobs_store::{Paths, write_whole};
use std::fs;
use std::io::{self, BufRead, ErrorKind, IsTerminal, Read, Write};
use std::process::{Command, Stdio};

/// Far more than any key has.
const LONGEST: u64 = 4_096;

pub fn run(paths: &Paths, arguments: &[String]) -> Result<(), String> {
    let words: Vec<_> = arguments.iter().map(String::as_str).collect();
    let file = paths.openrouter_key();
    match words[..] {
        ["openrouter"] => {
            write_whole(&file, key_file(&paste()?)?.as_bytes()).map_err(|e| format!("{}: {e}", file.display()))?;
            println!("Saved. To use it: bobs card add openrouter --model MODEL");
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

/// The first line of what's typed or piped in. What's typed isn't shown.
fn paste() -> Result<String, String> {
    let input = io::stdin();
    let hidden = input.is_terminal().then(Hidden::new).transpose()?;
    let mut line = String::new();
    input.lock().take(LONGEST).read_line(&mut line).map_err(|e| e.to_string())?;
    drop(hidden);
    Ok(line)
}

/// While this is there, the terminal doesn't show what's typed.
struct Hidden;

impl Hidden {
    fn new() -> Result<Self, String> {
        print!("Paste your OpenRouter key and press Enter. It isn't shown: ");
        io::stdout().flush().map_err(|e| e.to_string())?;
        // From here on, `drop` brings it back, whatever happens.
        let hidden = Hidden;
        if echo(false) { Ok(hidden) } else { Err("couldn't stop the terminal from showing the key, so it wasn't asked for".into()) }
    }
}

impl Drop for Hidden {
    fn drop(&mut self) {
        echo(true);
        println!();
    }
}

fn echo(on: bool) -> bool {
    let done = Command::new("stty").arg(if on { "echo" } else { "-echo" }).stdin(Stdio::inherit()).stderr(Stdio::null()).status();
    done.is_ok_and(|s| s.success())
}
