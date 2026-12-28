//! Has systemd start `bobs watch` when you log in, and again if it crashes.

use crate::paths::replace;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub const NAME: &str = "bobs-watch.service";

fn config_home() -> Option<PathBuf> {
    let config = env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).filter(|p| p.is_absolute());
    config.or_else(|| Some(PathBuf::from(env::var_os("HOME")?).join(".config")))
}

/// Where the service unit is stored.
pub fn file() -> Option<PathBuf> {
    Some(config_home()?.join("systemd/user").join(NAME))
}

fn program() -> Result<PathBuf, String> {
    let path = env::current_exe().map_err(|e| e.to_string())?;
    // It says this if a new build has replaced the running one. The new one is at the same place.
    Ok(path.to_str().and_then(|p| p.strip_suffix(" (deleted)")).map_or(path.clone(), PathBuf::from))
}

/// A value as systemd reads it inside quotes.
fn quoted(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\"").replace('%', "%%"))
}

fn start_line(program: &Path) -> String {
    // A $ would start a variable in ExecStart=, but not in Environment=.
    format!("ExecStart={} watch", quoted(&program.display().to_string()).replace('$', "$$"))
}

/// Build the systemd user unit contents.
pub fn describe(program: &Path, variables: &[(&str, String)]) -> String {
    let variables: String = variables.iter().map(|(name, value)| format!("Environment={}\n", quoted(&format!("{name}={value}")))).collect();
    format!(
        "# Made by `bobs service on`. `bobs service off` removes it.\n\
         [Unit]\nDescription=bobs, AI agents watcher\nStartLimitIntervalSec=60\nStartLimitBurst=5\n\n\
         [Service]\n{}\n{variables}WorkingDirectory=/\nRestart=on-failure\nRestartSec=1\n\n\
         [Install]\nWantedBy=default.target\n",
        start_line(program),
    )
}

fn systemctl(arguments: &[&str]) -> Result<(), String> {
    let done = Command::new("systemctl").arg("--user").args(arguments).stdin(Stdio::null()).output();
    let done = done.map_err(|e| format!("couldn't run systemctl: {e}"))?;
    if done.status.success() { Ok(()) } else { Err(String::from_utf8_lossy(&done.stderr).trim().to_string()) }
}

/// Whether the service is there and starts this program.
pub fn is_ours() -> bool {
    let text = file().and_then(|f| fs::read_to_string(f).ok()).unwrap_or_default();
    program().is_ok_and(|p| text.lines().any(|l| l == start_line(&p)))
}

fn env_vars() -> Vec<(&'static str, String)> {
    // The agents need the programs that you have, and systemd has a much shorter PATH.
    let keep = ["PATH", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "BOBS_HOME", "CLAUDE_CONFIG_DIR", "CODEX_HOME"];
    keep.into_iter().filter_map(|n| Some((n, env::var(n).ok()?))).filter(|(_, v)| !v.is_empty() && !v.contains('\n')).collect()
}

pub fn on() -> Result<(), String> {
    let file = file().ok_or("couldn't find where to put the systemd user service (is HOME set?)")?;
    if file.exists() && !is_ours() {
        let text = fs::read_to_string(&file).unwrap_or_default();
        let other = text.lines().find_map(|l| l.strip_prefix("ExecStart=")).unwrap_or("something else");
        return Err(format!("{} starts {other}. Remove that first, with that copy's `bobs service off`", file.display()));
    }
    let text = describe(&program()?, &env_vars());
    if let Some(folder) = file.parent() {
        fs::create_dir_all(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    }
    replace(&file, text.as_bytes()).map_err(|e| format!("{}: {e}", file.display()))?;
    if let Err(why) = systemctl(&["daemon-reload"]).and_then(|()| systemctl(&["enable", "--now", NAME])) {
        let _ = fs::remove_file(&file);
        return Err(format!("systemd didn't accept it: {why}"));
    }
    println!("bobs-watch starts when you log in from now on, and again if it crashes.");
    Ok(())
}

pub fn off() -> Result<(), String> {
    let file = file().ok_or("couldn't find where the systemd user service lives (is HOME set?)")?;
    if !file.exists() {
        println!("It wasn't on.");
        return Ok(());
    }
    if !is_ours() {
        return Err(format!("{} belongs to another copy of bobs", file.display()));
    }
    let disabled = systemctl(&["disable", "--now", NAME]);
    fs::remove_file(&file).map_err(|e| e.to_string())?;
    disabled.and_then(|()| systemctl(&["daemon-reload"]))?;
    println!("bobs-watch is off and won't start by itself any more.");
    Ok(())
}

pub fn show() {
    println!("{}", if is_ours() { "on: bobs-watch starts when you log in" } else { "off: run `bobs service on` or `bobs watch`" });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_service_survives_odd_names() {
        let text = describe(Path::new("/a b/100%/$x/bobs"), &[("PATH", "/bin:/a\"b".into()), ("BOBS_HOME", "/my dir/50%/$home".into())]);
        assert!(text.contains("\nExecStart=\"/a b/100%%/$$x/bobs\" watch\n"), "{text}");
        assert!(text.contains("\nEnvironment=\"PATH=/bin:/a\\\"b\"\n"), "{text}");
        assert!(text.contains("\nEnvironment=\"BOBS_HOME=/my dir/50%%/$home\"\n"), "{text}");
        assert!(!text.contains("AGY_CLI_FORCE_FILE_TOKEN_STORAGE"));
        assert!(!text.contains("BASH_DEFAULT_TIMEOUT_MS"));
    }
}
