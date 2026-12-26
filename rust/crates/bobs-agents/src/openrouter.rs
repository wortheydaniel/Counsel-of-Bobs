//! A model at OpenRouter, paid from the owner's credits. It only gives answers: what it wants done is done by
//! [`crate::NativeLoop`], in our sandbox, as for a model on the owner's own hardware.
//!
//! OpenRouter needs `https://`, so `curl` does the talking. It reads the key from the owner's file by itself. So the key
//! is never in its arguments, where every program on this computer could see it, and never in this program either.

use crate::program::find;
use bobs_models::{Answer, Ask, Error, Model, Piece, read_answer, refusal};
use bobs_proto::json::{self, Value, json};
use bobs_proto::{Hook, ModelOffer, Stop};
use std::collections::HashSet;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};

const API: &str = "https://openrouter.ai/api/v1";
/// Seconds. While a model thinks, OpenRouter sends a sign of life every now and then, so after this long it's gone.
const SILENCE: &str = "120";
/// Seconds, for a question that has a short answer.
const QUICK: &str = "20";
const MAX_REPLY: u64 = 8 << 20;
/// What runs at providers that OpenRouter counts as keeping nothing. Some of them do keep what breaks their rules on safety.
/// Whether those get work is a setting in the owner's account, which bobs can't see.
const KEEP_NOTHING: &str = "endpoints/zdr";
const MAX_LINE: u64 = 64 << 10;

pub struct OpenRouter<'a> {
    settings: &'a bobs_proto::OpenRouter,
    /// The file with the key.
    key: &'a Path,
    curl: PathBuf,
}

impl<'a> OpenRouter<'a> {
    /// `key` is a file with what [`key_file`] made.
    pub fn new(settings: &'a bobs_proto::OpenRouter, key: &'a Path) -> Result<Self, String> {
        if !is_model(&settings.model) {
            return Err("say which model, by its name at OpenRouter, such as qwen/qwen3.5-122b".into());
        }
        if !key.is_file() {
            return Err("there's no OpenRouter key yet. Save yours with `bobs key openrouter`".into());
        }
        Ok(OpenRouter { settings, key, curl: find("curl", settings.program.as_deref())? })
    }

    /// The same settings, with what the owner left open filled in with what OpenRouter says about the model.
    pub fn complete(&self) -> Result<bobs_proto::OpenRouter, String> {
        let about = self.get(&format!("models/{}/endpoints", self.settings.model))?;
        let keep_nothing = self.get(KEEP_NOTHING)?;
        let mut done = self.settings.clone();
        let allowed = |tag: &str| {
            let is = |p: &String| tag.strip_prefix(p.as_str()).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'));
            done.providers.is_empty() || done.providers.iter().any(is)
        };
        let mut ours: Vec<_> = keep_nothing.as_array().into_iter().flatten().filter(|e| e["model_id"] == done.model.as_str()).collect();
        if ours.is_empty() {
            return Err(format!("no provider runs {} without keeping what it's sent, so bobs doesn't use it", done.model));
        }
        ours.retain(|e| allowed(e["tag"].as_str().unwrap_or_default()));
        if ours.is_empty() {
            return Err(format!("none of the providers you allow runs {} without keeping what it's sent", done.model));
        }
        ours.retain(|e| calls_tools(e));
        if ours.is_empty() {
            return Err(format!("{} can't call tools there, and agents work with those", done.model));
        }
        if done.context == 0 {
            // Any of them may get the next question, so what the smallest one can take is what counts.
            let smallest = ours.iter().filter_map(|e| e["context_length"].as_u64()).filter(|n| *n > 0).min();
            done.context = smallest.ok_or("OpenRouter doesn't say how much context it has, so you have to")?;
            // The owner couldn't know what a limit had to fit, or set it for another model.
            done.max_tokens = done.max_tokens.map(|most| most.min(done.context / 2));
        }
        done.vision |= about["architecture"]["input_modalities"].as_array().is_some_and(|all| all.iter().any(|m| m == "image"));
        Ok(done)
    }

    /// The models that can work as an agent, from providers that keep nothing.
    pub fn models(&self) -> Result<Vec<ModelOffer>, String> {
        let (all, keep_nothing) = (self.get("models")?, self.get(KEEP_NOTHING)?);
        let list = |of: &Value| of.as_array().cloned().unwrap_or_default();
        let ours: HashSet<_> =
            list(&keep_nothing).iter().filter(|e| calls_tools(e)).filter_map(|e| Some(e["model_id"].as_str()?.to_string())).collect();
        let offer = |m: &Value| {
            let id = m["id"].as_str().filter(|id| ours.contains(*id) && is_model(id))?;
            let size = m["context_length"].as_u64().map(|n| format!("{n} tokens of context"));
            let about: Vec<_> = [size, price(&m["pricing"])].into_iter().flatten().collect();
            // The context isn't offered as such: what counts is what's found out for the card.
            Some(ModelOffer {
                model: Some(id.into()),
                name: m["name"].as_str().unwrap_or(id).into(),
                about: about.join(", "),
                ..ModelOffer::default()
            })
        };
        let offers: Vec<_> = list(&all).iter().filter_map(offer).collect();
        if offers.is_empty() { Err("OpenRouter didn't say which models it has".into()) } else { Ok(offers) }
    }

    /// Whether OpenRouter takes the key. Also says what's left of the key's limit, if it has one.
    pub fn check(&self) -> Result<String, String> {
        let key = self.get("key")?;
        Ok(key["limit_remaining"].as_f64().map_or("ok".into(), |left| format!("ok, ${left:.2} left of your key's limit")))
    }

    /// Ask for something small. Returns its `data`.
    fn get(&self, what: &str) -> Result<Value, String> {
        let mut command = self.command(what);
        command.args(["--max-time", QUICK]);
        let mut reply = Reply::to(command, Vec::new(), &Stop::new()).map_err(|e| e.to_string())?;
        let body = reply.rest();
        match reply.status {
            200 => {}
            404 if what.starts_with("models/") => return Err(format!("OpenRouter has no model called {}", self.settings.model)),
            status => return Err(refused(status, &body).to_string()),
        }
        let mut reply: Value = json::from_slice(&body).map_err(|_| "OpenRouter gave an answer that isn't JSON")?;
        Ok(reply["data"].take())
    }

    fn command(&self, what: &str) -> Command {
        let mut command = Command::new(&self.curl);
        // This has to come first. It keeps the settings that the owner has for curl out of this.
        command.args(["-q", "--config"]).arg(self.key);
        command.args(["--silent", "--show-error", "--no-buffer", "--include", "--suppress-connect-headers"]);
        command.args(["--proto", "=https", "--connect-timeout", "10"]).arg(format!("{API}/{what}"));
        command
    }

    fn body(&self, ask: &Ask) -> Value {
        // Whatever the owner chooses: only providers that don't learn from it, and that OpenRouter counts as keeping nothing.
        let mut provider = json!({"data_collection": "deny", "zdr": true});
        if !self.settings.providers.is_empty() {
            provider["only"] = json!(self.settings.providers);
        }
        let mut body = json!({
            "model": self.settings.model, "messages": ask.messages,
            "stream": true, "usage": {"include": true}, "provider": provider,
        });
        if let Some(most) = ask.max_tokens {
            body["max_tokens"] = most.into();
        }
        if ask.tools.as_array().is_some_and(|t| !t.is_empty()) {
            body["tools"] = ask.tools.clone();
        }
        if let Some(effort) = &self.settings.effort {
            body["reasoning"] = json!({"effort": effort});
        }
        body
    }
}

impl Model for OpenRouter<'_> {
    fn answer(&self, ask: &Ask, stop: &Stop, piece: &mut dyn FnMut(Piece)) -> Result<Answer, Error> {
        let mut command = self.command("chat/completions");
        command.args(["--speed-limit", "1", "--speed-time", SILENCE]);
        command.args(["--header", "Content-Type: application/json", "--header", "Expect:", "--data-binary", "@-"]);
        let done = Reply::to(command, self.body(ask).to_string().into_bytes(), stop).and_then(|mut reply| match reply.status {
            200 => read_answer(&mut reply.from, piece),
            status => Err(refused(status, &reply.rest())),
        });
        // Stopping ends curl, which looks like any other failure from in there.
        if stop.is_stopped() { Err(Error::Stopped) } else { done }
    }
}

/// What the file with the key has in it, from what the owner pasted.
pub fn key_file(pasted: &str) -> Result<String, String> {
    let key = pasted.trim().trim_matches(['"', '\'']);
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_');
    if !key.starts_with("sk-or-") || key.len() < 20 || !key.chars().all(plain) {
        return Err("that isn't an OpenRouter key. They start with sk-or-".into());
    }
    Ok(format!("header = \"Authorization: Bearer {key}\"\n"))
}

/// It becomes part of an address, so only what a model's name can have.
fn is_model(name: &str) -> bool {
    let part =
        |p: &str| p.starts_with(|c: char| c.is_ascii_alphanumeric()) && p.chars().all(|c| c.is_ascii_alphanumeric() || "-_.:".contains(c));
    name.split_once('/').is_some_and(|(who, model)| part(who) && part(model))
}

fn calls_tools(endpoint: &Value) -> bool {
    endpoint["supported_parameters"].as_array().is_some_and(|all| all.iter().any(|p| p == "tools"))
}

/// What a model costs. OpenRouter gives dollars for one token, as text.
fn price(pricing: &Value) -> Option<String> {
    let million = |what: &str| pricing[what].as_str()?.parse::<f64>().ok().filter(|p| *p >= 0.0).map(|p| p * 1e6);
    Some(format!("${:.2} in and ${:.2} out for a million tokens", million("prompt")?, million("completion")?))
}

fn about_a_limit(body: &[u8]) -> bool {
    json::from_slice::<Value>(body).is_ok_and(|b| b["error"]["metadata"]["limit_source"].is_string())
}

fn refused(status: u16, body: &[u8]) -> Error {
    match (status, refusal(status, body)) {
        (401, _) => Error::Refused("OpenRouter doesn't accept your key. `bobs key openrouter` saves another one".into()),
        // A limit that the owner set there, on the key for example. Other reasons for a 403 have nothing to do with money.
        (403, Error::Refused(why)) if about_a_limit(body) => Error::Quota(why),
        // Too many questions at once, for the key or for the provider. That passes, other than having no credits left.
        (429, Error::Quota(why)) => Error::Busy(why),
        (408 | 500..=599, Error::Refused(why)) => Error::Off(why),
        (_, other) => other,
    }
}

/// What `curl` gets back: the status first, and then the rest as it comes.
struct Reply {
    status: u16,
    from: BufReader<ChildStdout>,
    /// Ends it when the owner stops the agent, for as long as the answer is still coming.
    _hook: Hook,
    _curl: Curl,
}

impl Reply {
    fn to(mut command: Command, body: Vec<u8>, stop: &Stop) -> Result<Self, Error> {
        let off = |e: std::io::Error| Error::Off(format!("curl couldn't start: {e}"));
        let mut child = command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(off)?;
        let (stdin, stdout, stderr) = (child.stdin.take(), child.stdout.take(), child.stderr.take());
        let curl = Curl(Arc::new(Mutex::new(child)));
        thread::spawn(move || stdin.map(|mut to| to.write_all(&body)));
        let errors = thread::spawn(move || {
            let mut said = String::new();
            stderr.map(|from| from.take(MAX_LINE).read_to_string(&mut said));
            said
        });
        let ends = curl.0.clone();
        let hook = stop.on_stop(move || end(&ends));
        let mut from = BufReader::new(stdout.ok_or(Error::Off("curl has no output".into()))?);
        match status(&mut from) {
            Some(status) => Ok(Reply { status, from, _hook: hook, _curl: curl }),
            None => Err(Error::Off(why(curl, errors))),
        }
    }

    fn rest(&mut self) -> Vec<u8> {
        let mut body = Vec::new();
        let _ = self.from.by_ref().take(MAX_REPLY).read_to_end(&mut body);
        body
    }
}

/// Read up to where the body begins. None if there was no answer at all.
fn status(from: &mut impl BufRead) -> Option<u16> {
    let mut line = || {
        let mut line = Vec::new();
        let n = from.by_ref().take(MAX_LINE).read_until(b'\n', &mut line).ok().filter(|n| *n > 0)?;
        Some(String::from_utf8_lossy(&line[..n]).trim_end().to_string())
    };
    loop {
        let status = line()?.strip_prefix("HTTP/")?.split(' ').nth(1)?.parse().ok()?;
        while !line()?.is_empty() {}
        if status >= 200 {
            return Some(status); // the ones below that only announce the real one
        }
    }
}

/// A running `curl`. It ends when this is dropped, and with it whatever OpenRouter was still doing for us.
struct Curl(Arc<Mutex<Child>>);

fn end(curl: &Mutex<Child>) {
    let mut curl = curl.lock().unwrap_or_else(PoisonError::into_inner);
    let _ = curl.kill();
    let _ = curl.wait();
}

impl Drop for Curl {
    fn drop(&mut self) {
        end(&self.0);
    }
}

/// What `curl` says about why it failed.
fn why(curl: Curl, errors: JoinHandle<String>) -> String {
    drop(curl);
    let said = errors.join().unwrap_or_default();
    let said = said.lines().last().unwrap_or_default().trim();
    if said.is_empty() { "curl ended without an answer".into() } else { said.trim_start_matches("curl: ").into() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_models_name_gets_into_the_address() {
        for good in ["qwen/qwen3.5-122b", "deepseek/deepseek-v4.1-flash-1214", "a/b:free"] {
            assert!(is_model(good), "{good}");
        }
        for bad in ["", "qwen", "a/b/c", "a/../key", "a/b?x=1", "a/b#c", "a/b c", "/b", "a/"] {
            assert!(!is_model(bad), "{bad}");
        }
    }

    #[test]
    fn a_key_is_checked_before_it_is_kept() {
        let key = format!("sk-or-v1-{}", "0a".repeat(32));
        assert_eq!(key_file(&format!(" \"{key}\"\n")).unwrap(), format!("header = \"Authorization: Bearer {key}\"\n"));
        for bad in ["", "sk-or-", "hello", "sk-or-v1-0123456789\"\nurl = \"http://x", "sk-or-v1-0123456789 0123456789"] {
            assert!(key_file(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_status_comes_after_what_only_announces_it() {
        let read = |mut text: &[u8]| (status(&mut text), String::from_utf8_lossy(text).into_owned());
        assert_eq!(read(b"HTTP/2 200 \r\na: b\r\n\r\nbody"), (Some(200), "body".into()));
        assert_eq!(read(b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 429 Too Many\r\n\r\n{}"), (Some(429), "{}".into()));
        for broken in [&b""[..], b"HTTP/2 200 \r\na: b\r\n", b"hello\n\n", b"HTTP/2\n\n"] {
            assert_eq!(read(broken).0, None);
        }
    }

    #[test]
    fn a_price_is_for_a_million_tokens() {
        assert_eq!(price(&json!({"prompt": "0.0000003", "completion": "0"})).unwrap(), "$0.30 in and $0.00 out for a million tokens");
        // The first is how OpenRouter says that it depends.
        for unknown in [json!({"prompt": "-1", "completion": "-1"}), json!({"prompt": "0.1"}), json!(null)] {
            assert_eq!(price(&unknown), None);
        }
    }

    #[test]
    fn failures_keep_their_meaning() {
        let body = br#"{"error":{"message":"why","code":0}}"#;
        assert_eq!(refused(402, body), Error::Quota("why".into()));
        assert_eq!(refused(429, body), Error::Busy("why".into()));
        assert_eq!(refused(500, body), Error::Off("why".into()));
        assert_eq!(refused(502, body), Error::Off("why".into()));
        assert_eq!(refused(404, body), Error::Refused("why".into()));
        assert_eq!(refused(403, body), Error::Refused("why".into()));
        let limit = br#"{"error":{"message":"why","code":403,"metadata":{"limit_source":"key","limit_usd":10}}}"#;
        assert_eq!(refused(403, limit), Error::Quota("why".into()));
        assert!(refused(401, body).to_string().contains("bobs key openrouter"));
    }
}
