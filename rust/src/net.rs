//! Looks something up on the network, for the board. It goes through `curl`, so this program needs no library for `https://`.

use serde_json::Value;
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::Duration;

/// A short answer in JSON.
pub fn get(url: &str, headers: &[(&str, String)], patience: Duration) -> Result<Value, String> {
    let mut command = Command::new(crate::paths::find_program("curl", "CURL_BIN").ok_or("curl isn't installed")?);
    // -q has to come first. It keeps the settings that you have for curl out of this.
    command.args(["-q", "--silent", "--show-error", "--proto", "=http,https", "--max-filesize", "8M", "--connect-timeout", "10"]);
    command.args(["--write-out", "\n%{http_code}", "--max-time", &patience.as_secs().max(1).to_string()]);
    // Every program here can see curl's arguments, so the headers (a key) go through a pipe that only curl gets.
    let (secret, mut to) = io::pipe().map_err(|e| e.to_string())?;
    let mut config = String::new();
    for (name, value) in headers {
        if value.chars().any(|c| c.is_control() || matches!(c, '"' | '\\')) {
            return Err(format!("the header {name} has a character in it that can't be sent"));
        }
        config += &format!("header = \"{name}: {value}\"\n");
    }
    if config.len() > 32 << 10 {
        return Err("the headers are too long".into()); // more could fill the pipe, and nobody reads it yet
    }
    to.write_all(config.as_bytes()).map_err(|e| e.to_string())?;
    drop(to);
    let fd = secret.as_raw_fd();
    command.arg("--config").arg(format!("/dev/fd/{fd}")).arg(url);
    // SAFETY: this runs in the new process before curl starts, and only calls fcntl, which is allowed there. `secret` is open until
    // curl has ended, so the number is that pipe's.
    unsafe {
        command.pre_exec(move || if libc::fcntl(fd, libc::F_SETFD, 0) == -1 { Err(io::Error::last_os_error()) } else { Ok(()) });
    }
    let done = command.stdin(Stdio::null()).output().map_err(|e| format!("curl didn't start: {e}"))?;
    drop(secret);
    if !done.status.success() {
        let said = String::from_utf8_lossy(&done.stderr);
        let why = said.lines().next().unwrap_or("").trim_start_matches("curl: ").trim();
        return Err(if why.is_empty() { "curl ended without an answer".into() } else { why.into() });
    }
    let text = String::from_utf8_lossy(&done.stdout);
    let (body, status) = text.rsplit_once('\n').unwrap_or(("", &text));
    if status != "200" {
        return Err(refusal(status, body));
    }
    serde_json::from_str(body).map_err(|_| "the answer isn't JSON".into())
}

/// What a status other than 200 means, with what the server says about it.
fn refusal(status: &str, body: &str) -> String {
    let said = serde_json::from_str::<Value>(body).map_or_else(|_| body.to_string(), |error| message(&error));
    let said = crate::text::one_line(&said);
    format!("HTTP Error {status}: {}", crate::text::first(&said, 300)).trim_end_matches([' ', ':']).to_string()
}

/// The message in an error, whichever way the server wraps it.
fn message(error: &Value) -> String {
    let inner = error.get("error").unwrap_or(error);
    inner.as_str().or_else(|| inner["message"].as_str()).map_or_else(|| inner.to_string(), str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_say_what_the_server_said() {
        assert_eq!(refusal("429", r#"{"error":{"message":"slow  down"}}"#), "HTTP Error 429: slow down");
        assert_eq!(refusal("500", ""), "HTTP Error 500");
        assert_eq!(refusal("502", "bad\ngateway"), "HTTP Error 502: bad gateway");
    }

    #[test]
    fn a_header_cannot_add_settings_to_curl() {
        let headers = [("X", "a\"\nurl = \"https://example.com".to_string())];
        assert!(get("https://localhost/", &headers, Duration::from_secs(1)).is_err());
    }
}
