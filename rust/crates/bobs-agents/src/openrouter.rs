//! A model at OpenRouter, paid from the owner's credits. It only gives answers: what it wants done is done by
//! [`crate::NativeLoop`], in our sandbox, as for a model on the owner's own hardware.
//!
//! OpenRouter needs `https://`, so `curl` does the talking. It reads the key from the owner's file by itself. So the key
//! is never in its arguments, where every program on this computer could see it, and never in this program either.

use crate::program::{ends_with_us, find, wait_a_little};
use bobs_models::{Answer, Ask, Error, Model, Piece, read_answer, refusal};
use bobs_proto::json::{self, Value, json};
use bobs_proto::{Data, Hook, ModelOffer, Stop};
use std::collections::HashMap;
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
/// What runs at providers that OpenRouter counts as keeping nothing. Those with `safety_retention` may keep any of it for a while,
/// to look for abuse. Whether they get work is a setting in the owner's account, which bobs can't see.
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
            return Err("say which model, by its name at OpenRouter, such as deepseek/deepseek-v4.1-flash-1214".into());
        }
        if !key.is_file() {
            return Err("there's no OpenRouter key yet. Save yours with `bobs key openrouter`".into());
        }
        Ok(OpenRouter { settings, key, curl: find("curl", settings.program.as_deref())? })
    }

    /// The same settings, with what the owner left open filled in with what OpenRouter says about the model.
    pub fn complete(&self) -> Result<bobs_proto::OpenRouter, String> {
        let mut done = self.settings.clone();
        let (model, private) = (&done.model, done.data == Data::KeepNothing);
        let about = self.get(&format!("models/{model}/endpoints"))?;
        let list = if private { self.get(KEEP_NOTHING)? } else { Value::Null };
        // Without this, someone could think that nobody runs it. Only if it would help.
        let open = private && items(&about["endpoints"]).any(|e| self.allows(e) && calls_tools(e));
        let anyway = if open { ". If they may keep it, add --may-keep" } else { "" };
        let sent = if private { " without keeping what it's sent" } else { "" };
        // For the others, no list says who does what with the work. OpenRouter goes by the card's choice with each question.
        let mut ours: Vec<_> =
            if private { items(&list).filter(|e| e["model_id"] == model.as_str()).collect() } else { items(&about["endpoints"]).collect() };
        if ours.is_empty() {
            return Err(format!("no provider runs {model}{sent}{anyway}"));
        }
        ours.retain(|e| self.allows(e));
        if ours.is_empty() {
            return Err(format!("none of the providers you allow runs {model}{sent}{anyway}"));
        }
        ours.retain(|e| calls_tools(e));
        if ours.is_empty() {
            return Err(format!("{model} can't call tools there, and agents work with those{anyway}"));
        }
        if done.context == 0 {
            done.context = smallest(ours).ok_or("OpenRouter doesn't say how much context it has, so you have to")?;
            // The owner couldn't know what a limit had to fit, or set it for another model.
            done.max_tokens = done.max_tokens.map(|most| most.min(done.context / 2));
        }
        done.vision |= items(&about["architecture"]["input_modalities"]).any(|m| m == "image");
        Ok(done)
    }

    /// The models that can work as an agent for this card.
    pub fn models(&self) -> Result<Vec<ModelOffer>, String> {
        let (all, private) = (self.get("models")?, self.settings.data == Data::KeepNothing);
        let list = if private { self.get(KEEP_NOTHING)? } else { Value::Null };
        let mut ours: HashMap<&str, Vec<&Value>> = HashMap::new();
        for e in items(&list).filter(|e| self.allows(e) && calls_tools(e)) {
            ours.entry(e["model_id"].as_str().unwrap_or_default()).or_default().push(e);
        }
        let offer = |m: &Value| {
            // Those that end like this are for questions that may take hours.
            let id = m["id"].as_str().filter(|id| is_model(id) && !id.ends_with(":batch"))?;
            let (context, kept) = if private {
                let ours = ours.get(id)?;
                (smallest(ours.iter().copied()), ours.iter().any(|e| e["safety_retention"] == true))
            } else {
                // There's no list that says who runs each of these. It's looked up once one is chosen.
                (calls_tools(m).then(|| m["context_length"].as_u64())?, false)
            };
            let kept = kept.then(|| "may be kept to look for abuse".to_string());
            let about = [context.map(|n| format!("{n} tokens of context")), price(&m["pricing"]), kept];
            // The context isn't offered as such, because the owner didn't choose it.
            Some(ModelOffer {
                model: Some(id.into()),
                name: m["name"].as_str().unwrap_or(id).into(),
                about: about.into_iter().flatten().collect::<Vec<_>>().join(", "),
                ..ModelOffer::default()
            })
        };
        let offers: Vec<_> = items(&all).filter_map(offer).collect();
        if !offers.is_empty() {
            return Ok(offers);
        }
        let known = items(&all).next().is_some();
        Err(if known { "the providers you allow have no model that can work here" } else { "OpenRouter didn't say which models it has" }
            .into())
    }

    /// Whether the owner's choice of providers allows this one. A name also stands for everything below it, as at OpenRouter.
    fn allows(&self, endpoint: &Value) -> bool {
        let (tag, chosen) = (endpoint["tag"].as_str().unwrap_or_default(), &self.settings.providers);
        let is = |p: &String| tag.strip_prefix(p.as_str()).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'));
        chosen.is_empty() || chosen.iter().any(is)
    }

    /// Whether OpenRouter takes the key. Also says what's left of the key's limit, if it has one.
    pub fn check(&self) -> Result<String, String> {
        match self.get("key")?["limit_remaining"].as_f64() {
            None => Ok("ok".into()),
            Some(left) if left > 0.0 => Ok(format!("ok, ${left:.2} left of your key's limit")),
            Some(_) => Err("your key's limit at OpenRouter is used up".into()),
        }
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
        ends_with_us(&mut command);
        command
    }

    fn body(&self, ask: &Ask) -> Value {
        // The owner's account at OpenRouter can be stricter than this, and then that counts.
        let mut provider = match self.settings.data {
            Data::KeepNothing => json!({"data_collection": "deny", "zdr": true}),
            Data::MayKeep => json!({"data_collection": "deny"}),
            Data::MayTrain => json!({"data_collection": "allow"}),
        };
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
            200 => reply.read(piece),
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

fn items(list: &Value) -> impl Iterator<Item = &Value> {
    list.as_array().into_iter().flatten()
}

fn calls_tools(endpoint: &Value) -> bool {
    items(&endpoint["supported_parameters"]).any(|p| p == "tools")
}

/// Any of them may get the next question, so what the smallest one can take is what counts.
fn smallest<'a>(endpoints: impl IntoIterator<Item = &'a Value>) -> Option<u64> {
    endpoints.into_iter().filter_map(|e| e["context_length"].as_u64()).filter(|n| *n > 0).min()
}

/// What a model costs. OpenRouter gives dollars for one token, as text.
fn price(pricing: &Value) -> Option<String> {
    let million = |what: &str| {
        let price = pricing[what].as_str()?.parse::<f64>().ok().filter(|p| p.is_finite() && *p >= 0.0)? * 1e6;
        // Something that costs money must not look free.
        Some(if price > 0.0 && price < 0.01 { "under $0.01".into() } else { format!("${price:.2}") })
    };
    Some(format!("{} in and {} out for a million tokens", million("prompt")?, million("completion")?))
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
    curl: Curl,
    errors: JoinHandle<String>,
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
            Some(status) => Ok(Reply { status, from, _hook: hook, curl, errors }),
            None => Err(Error::Off(why(curl, errors).unwrap_or("curl ended without an answer".into()))),
        }
    }

    /// The answer, as it comes.
    fn read(mut self, piece: &mut dyn FnMut(Piece)) -> Result<Answer, Error> {
        // It can still fail after it said 200. Then this is all there is, instead of a stream.
        if self.from.fill_buf().is_ok_and(|start| start.starts_with(b"{")) {
            let body = self.rest();
            let error = json::from_slice::<Value>(&body).unwrap_or_default();
            let status = error["error"]["code"].as_u64().and_then(|n| u16::try_from(n).ok()).filter(|n| (400..600).contains(n));
            return Err(refused(status.unwrap_or(500), &body));
        }
        match read_answer(&mut self.from, piece) {
            // If it was the connection, curl knows more about it.
            Err(Error::CutOff(cut)) => Err(Error::CutOff(why(self.curl, self.errors).unwrap_or(cut))),
            done => done,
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

/// What `curl` says about why it failed, if it does. After that come only hints about its options.
fn why(curl: Curl, errors: JoinHandle<String>) -> Option<String> {
    drop(curl);
    let said = wait_a_little(errors);
    let said = said.lines().map(str::trim).find(|line| !line.is_empty())?;
    Some(said.trim_start_matches("curl: ").into())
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
        for unknown in [
            json!({"prompt": "-1", "completion": "-1"}),
            json!({"prompt": "0.1"}),
            json!({"prompt": "inf", "completion": "0"}),
            json!(null),
        ] {
            assert_eq!(price(&unknown), None);
        }
        let cheap = price(&json!({"prompt": "0.000000004", "completion": "0.00000001"})).unwrap();
        assert_eq!(cheap, "under $0.01 in and $0.01 out for a million tokens", "it isn't free");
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
