//! The tools a model gets. Every one of them works through the sandbox, files too, so there's one place that decides
//! what can be reached.

use crate::utf8::Decoder;
use bobs_models::ToolCall;
use bobs_proto::json::{self, Value, json};
use bobs_proto::{Stop, What};
use bobs_sandbox::{Limits, Outcome, Sandbox};
use std::ffi::OsStr;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::time::Duration;

/// How much of a command's output the model gets.
const OUTPUT: usize = 5_000;
const FILE: usize = 24_000;
const EDITABLE: usize = 4 << 20;
const IMAGE: usize = 4 << 20;
/// How much of one command's output is shown live.
const LIVE: usize = 256 << 10;

pub struct Tools<'a> {
    pub sandbox: &'a Sandbox,
    pub stop: &'a Stop,
    pub vision: bool,
    pub time: Duration,
}

pub struct Output {
    pub ok: bool,
    pub text: String,
    /// A `data:` address, for the model to look at.
    pub image: Option<String>,
}

impl Output {
    fn ok(text: impl Into<String>) -> Self {
        Output { ok: true, text: text.into(), image: None }
    }

    fn failed(why: impl Into<String>) -> Self {
        Output { ok: false, text: why.into(), image: None }
    }
}

pub fn list(vision: bool, changes: bool) -> Value {
    let tool = |name: &str, about: &str, fields: Value, needed: &[&str]| {
        json!({"type": "function", "function": {"name": name, "description": about,
               "parameters": {"type": "object", "properties": fields, "required": needed}}})
    };
    let path = json!({"type": "string", "description": "Relative to the project, or absolute"});
    let mut tools = vec![
        tool(
            "run_shell",
            "Run a bash command in the project's folder and get its output.",
            json!({"command": {"type": "string"}}),
            &["command"],
        ),
        tool(
            "read_file",
            "Read a text file. For a long one, give the first line and how many lines.",
            json!({"path": path, "first_line": {"type": "integer"}, "lines": {"type": "integer"}}),
            &["path"],
        ),
        tool(
            "write_file",
            "Write a whole file, replacing it if it exists.",
            json!({"path": path, "content": {"type": "string"}}),
            &["path", "content"],
        ),
        tool(
            "edit_file",
            "Replace one piece of text in a file. old_text must be in the file exactly once, including spaces.",
            json!({"path": path, "old_text": {"type": "string"}, "new_text": {"type": "string"}}),
            &["path", "old_text", "new_text"],
        ),
    ];
    if !changes {
        tools.retain(|t| !matches!(t["function"]["name"].as_str(), Some("write_file" | "edit_file")));
    }
    if vision {
        tools.push(tool("view_image", "Look at a PNG or JPG image.", json!({"path": path}), &["path"]));
    }
    Value::Array(tools)
}

/// None if the model didn't write a whole JSON object, for example because its answer was cut off.
pub fn arguments(call: &ToolCall) -> Option<Value> {
    json::from_str(&call.function.arguments).ok().filter(Value::is_object)
}

impl Tools<'_> {
    /// Do what the model asked. Whatever goes wrong becomes text for the model, so it can try something else.
    pub fn call(&self, id: &str, call: &ToolCall, event: &dyn Fn(What)) -> Output {
        let name = call.function.name.as_str();
        let arguments = arguments(call).unwrap_or_default();
        let text = |field: &str| arguments[field].as_str().unwrap_or_default();
        let detail = match name {
            "run_shell" => text("command"),
            _ => text("path"),
        };
        event(What::ToolStarted { call: id.into(), name: name.into(), detail: detail.into() });
        let done = if arguments.is_null() {
            Output::failed("[the arguments weren't valid JSON; if your answer was cut off, send less at once]")
        } else if detail.trim().is_empty() {
            Output::failed("[no such tool, or its arguments are missing]")
        } else {
            match name {
                "run_shell" => self.shell(id, detail, event),
                "read_file" => self.read(detail, arguments["first_line"].as_u64(), arguments["lines"].as_u64()),
                "write_file" => match arguments["content"].as_str() {
                    Some(content) => {
                        self.write(detail, content.as_bytes()).map(|note| Output::ok(format!("[wrote {} bytes{note}]", content.len())))
                    }
                    None => Ok(Output::failed("[content is missing]")),
                },
                "edit_file" => self.edit(detail, text("old_text"), arguments["new_text"].as_str()),
                "view_image" if self.vision => self.view(detail),
                _ => Ok(Output::failed(format!("[there's no tool called {name}]"))),
            }
            .unwrap_or_else(|e| Output::failed(format!("[{e}]")))
        };
        event(What::ToolEnded { call: id.into(), ok: done.ok });
        done
    }

    fn shell(&self, id: &str, command: &str, event: &dyn Fn(What)) -> io::Result<Output> {
        let (mut decoder, mut shown) = (Decoder::default(), 0);
        let limits = Limits { time: self.time, keep: OUTPUT };
        let done = self.sandbox.run(&["bash", "-c", command], b"", limits, self.stop, &mut |data| {
            if shown < LIVE {
                shown += data.len();
                let text = decoder.add(data);
                event(What::ToolOutput { call: id.into(), text });
                if shown >= LIVE {
                    event(What::ToolOutput { call: id.into(), text: "\n[the rest isn't shown]\n".into() });
                }
            }
        })?;
        let mut text = done.text().trim_end().to_string();
        if done.timed_out {
            text += &format!("\n[stopped: it took longer than {} seconds. Split it up or make it faster]", self.time.as_secs());
        } else if !done.ok() || text.is_empty() {
            text += &done.code.map_or("\n[it was killed]".into(), |c| format!("\n[exit code {c}]"));
        }
        Ok(Output { ok: done.ok(), text: text.trim_start_matches('\n').into(), image: None })
    }

    /// Run a small helper for a file. A failure becomes an error with what the helper said.
    fn file(&self, script: &str, path: &str, input: &[u8], keep: usize) -> io::Result<Outcome> {
        let limits = Limits { time: Duration::from_secs(30), keep };
        let done = self.sandbox.run(&["sh", "-c", script, "sh", path], input, limits, self.stop, &mut |_| ())?;
        if done.ok() { Ok(done) } else { Err(io::Error::other(done.text().trim().replace("sh: line 1: ", ""))) }
    }

    fn whole(&self, path: &str, max: usize) -> io::Result<Vec<u8>> {
        let done = self.file(r#"cat < "$1""#, path, b"", max)?;
        if done.rest.is_some() { Err(io::Error::other(format!("it's over {} MB", max >> 20))) } else { Ok(done.start) }
    }

    fn read(&self, path: &str, first: Option<u64>, lines: Option<u64>) -> io::Result<Output> {
        let data = self.whole(path, EDITABLE)?;
        if data.contains(&0) {
            return Ok(Output::failed("[this isn't a text file]"));
        }
        let text = String::from_utf8_lossy(&data);
        let (skip, take) = (first.unwrap_or(1).max(1) as usize - 1, lines.unwrap_or(u64::MAX) as usize);
        let (mut out, mut next) = (String::new(), skip);
        for line in text.split_inclusive('\n').skip(skip).take(take) {
            if out.len() + line.len() > FILE && !out.is_empty() {
                break;
            }
            out.extend(line.chars().take(FILE)); // one endless line, such as minified code
            next += 1;
        }
        let total = text.lines().count();
        if out.is_empty() {
            return Ok(Output::ok(format!("[nothing there; the file has {total} lines]")));
        }
        if next < total {
            out += &format!("\n[lines {} to {next} of {total}]", skip + 1);
        }
        Ok(Output::ok(out))
    }

    /// Returns what the model should know about where it went.
    fn write(&self, path: &str, content: &[u8]) -> io::Result<&'static str> {
        let script = r#"mkdir -p -- "$(dirname -- "$1")" && cat > "$1" && realpath -z -- "$1""#;
        let done = self.file(script, path, content, 64 << 10)?;
        let real = Path::new(OsStr::from_bytes(done.start.strip_suffix(b"\0").unwrap_or(&done.start)));
        Ok(if real.starts_with(self.sandbox.project()) { "" } else { "; this is outside the project, so your owner won't get it" })
    }

    fn edit(&self, path: &str, old: &str, new: Option<&str>) -> io::Result<Output> {
        let Some(new) = new else { return Ok(Output::failed("[new_text is missing]")) };
        if old.is_empty() {
            return Ok(Output::failed("[old_text is empty; use write_file for a whole file]"));
        }
        let Ok(text) = String::from_utf8(self.whole(path, EDITABLE)?) else {
            return Ok(Output::failed("[this isn't a UTF-8 text file, so editing would damage it]"));
        };
        match text.matches(old).count() {
            0 => Ok(Output::failed("[old_text isn't in the file. Read it again and copy the text exactly]")),
            1 => {
                let note = self.write(path, text.replacen(old, new, 1).as_bytes())?;
                Ok(Output::ok(format!("[changed{note}]")))
            }
            n => Ok(Output::failed(format!("[old_text is in the file {n} times. Include more of the lines around it]"))),
        }
    }

    fn view(&self, path: &str) -> io::Result<Output> {
        let data = self.whole(path, IMAGE)?;
        let kind = match data.as_slice() {
            [0xff, 0xd8, 0xff, ..] => "jpeg",
            [0x89, b'P', b'N', b'G', ..] => "png",
            _ => return Ok(Output::failed("[only PNG and JPG images work]")),
        };
        Ok(Output { ok: true, text: "[the image follows]".into(), image: Some(format!("data:image/{kind};base64,{}", base64(&data))) })
    }
}

fn base64(data: &[u8]) -> String {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for part in data.chunks(3) {
        let bits = part.iter().fold(0u32, |n, b| n << 8 | u32::from(*b)) << (8 * (3 - part.len()));
        for i in 0..4 {
            out.push(if i <= part.len() { LETTERS[(bits >> (18 - 6 * i) & 63) as usize] as char } else { '=' });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::base64;

    #[test]
    fn base64_matches_the_standard() {
        for (from, to) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foob", "Zm9vYg=="), ("foobar", "Zm9vYmFy")] {
            assert_eq!(base64(from.as_bytes()), to);
        }
        assert_eq!(base64(&[0xfb, 0xff, 0xfe]), "+//+");
    }
}
