//! OpenRouter, played by a shell script in the place of `curl` that prints what the real one prints.

use bobs_agents::{OpenRouter, key_file};
use bobs_models::{Answer, Ask, Error, Message, Model, Piece};
use bobs_proto::json::{self, Value, json};
use bobs_proto::{OpenRouter as Settings, Stop};
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

struct Fixture {
    top: PathBuf,
    settings: Settings,
    stop: Stop,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.top);
    }
}

impl Fixture {
    /// The script finds its arguments in `args` and what it was told in `input`.
    fn new(script: &str) -> Self {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let top = std::env::temp_dir().join(format!("bobs-openrouter-{}-{}", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed)));
        fs::create_dir_all(&top).unwrap();
        let (program, here) = (top.join("curl"), top.display());
        // Another program writes it. If we did, one that another test starts right then could keep it open for a moment,
        // and Linux doesn't run a file that's open for writing.
        let mut write =
            Command::new("sh").args(["-c", "cat > \"$0\" && chmod +x \"$0\""]).arg(&program).stdin(Stdio::piped()).spawn().unwrap();
        let script = format!("#!/bin/bash\ncd '{here}'\nprintf '%s\\n' \"$@\" > args\ncat > input\n{script}\n");
        write.stdin.take().unwrap().write_all(script.as_bytes()).unwrap();
        assert!(write.wait().unwrap().success());
        fs::write(top.join("key"), key_file(&key()).unwrap()).unwrap();
        let settings = Settings { model: "acme/llama-9b".into(), program: Some(program.to_str().unwrap().into()), ..Settings::default() };
        Fixture { top, settings, stop: Stop::new() }
    }

    fn with<T>(&self, work: impl FnOnce(OpenRouter) -> T) -> T {
        work(OpenRouter::new(&self.settings, &self.top.join("key")).unwrap())
    }

    /// The answer, and the text as it came.
    fn answer(&self, tools: &Value) -> (Result<Answer, Error>, String) {
        self.answer_within(Some(70), tools)
    }

    fn answer_within(&self, max_tokens: Option<u64>, tools: &Value) -> (Result<Answer, Error>, String) {
        let messages = [Message::system("Be brief."), Message::user("hi")];
        let mut said = String::new();
        let mut piece = |p: Piece| {
            if let Piece::Text(text) = p {
                said += text;
                if text == "stop me" {
                    self.stop.stop();
                }
            }
        };
        let done = self.with(|o| o.answer(&Ask { messages: &messages, tools, max_tokens }, &self.stop, &mut piece));
        (done, said)
    }

    fn file(&self, name: &str) -> String {
        fs::read_to_string(self.top.join(name)).unwrap()
    }
}

/// Put together here, so that this file has nothing in it that looks like a key.
fn key() -> String {
    format!("sk-or-v1-{}", "0a1b".repeat(16))
}

fn http(status: &str, body: &str) -> String {
    format!("printf 'HTTP/2 {status} \\r\\ncontent-type: x\\r\\n\\r\\n'\ncat <<'X'\n{body}\nX")
}

const STREAM: &str = r#": OPENROUTER PROCESSING

data: {"id":"g","provider":"Acme","choices":[{"index":0,"delta":{"role":"assistant","content":""},"finish_reason":null}]}

data: {"choices":[{"index":0,"delta":{"content":"Listing."},"finish_reason":null}]}

data: {"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"t1","type":"function","function":{"name":"run_shell","arguments":"{}"}}]},"finish_reason":"tool_calls"}]}

data: {"choices":[],"usage":{"prompt_tokens":12,"completion_tokens":5,"cost":0.0001}}

data: [DONE]"#;

#[test]
fn a_streamed_answer_with_a_tool_call() {
    let mut f = Fixture::new(&http("200", STREAM));
    f.settings.effort = Some("high".into());
    let tools = json!([{"type": "function", "function": {"name": "run_shell"}}]);
    let (answer, said) = f.answer(&tools);
    let answer = answer.unwrap();
    assert_eq!((said.as_str(), answer.prompt_tokens, answer.completion_tokens), ("Listing.", 12, 5));
    assert_eq!((answer.calls.len(), answer.calls[0].function.name.as_str()), (1, "run_shell"));
    let asked: Value = json::from_str(&f.file("input")).unwrap();
    assert_eq!((&asked["model"], &asked["max_tokens"], &asked["stream"]), (&json!("acme/llama-9b"), &json!(70), &json!(true)));
    assert_eq!((&asked["tools"], &asked["reasoning"]["effort"]), (&tools, &json!("high")));
    assert_eq!(asked["messages"][1], json!({"role": "user", "content": "hi"}));
    f.answer_within(None, &tools).0.unwrap();
    let asked: Value = json::from_str(&f.file("input")).unwrap();
    assert!(asked.get("max_tokens").is_none(), "without a limit it isn't mentioned");
}

#[test]
fn the_key_stays_in_its_file() {
    let f = Fixture::new(&http("200", STREAM));
    f.answer(&json!([])).0.unwrap();
    let args = f.file("args");
    assert!(args.starts_with("-q\n--config\n"), "the owner's own curl settings must stay out of it: {args}");
    assert!(args.contains("--proto\n=https\n") && args.contains("\nhttps://openrouter.ai/api/v1/chat/completions\n"));
    assert!(!args.contains("sk-or-") && !f.file("input").contains("sk-or-"));
}

#[test]
fn only_providers_that_keep_nothing_get_the_work() {
    let mut f = Fixture::new(&http("200", STREAM));
    let provider = |f: &Fixture| {
        f.answer(&json!([])).0.unwrap();
        json::from_str::<Value>(&f.file("input")).unwrap()["provider"].take()
    };
    assert_eq!(provider(&f), json!({"data_collection": "deny", "zdr": true}));
    f.settings.providers = vec!["acme/us".into()];
    assert_eq!(provider(&f), json!({"data_collection": "deny", "zdr": true, "only": ["acme/us"]}));
}

#[test]
fn failures_say_why() {
    let error = |script: &str| Fixture::new(script).answer(&json!([])).0.unwrap_err();
    let why = r#"{"error":{"message":"why","code":1}}"#;
    assert_eq!(error(&http("402", why)), Error::Quota("why".into()));
    assert_eq!(error(&http("429", why)), Error::Busy("why".into()));
    assert!(error(&http("401", why)).to_string().contains("doesn't accept your key"));
    assert_eq!(
        error("echo 'curl: (6) Could not resolve host: openrouter.ai' >&2; exit 6"),
        Error::Off("(6) Could not resolve host: openrouter.ai".into())
    );
    // An answer that broke off is never taken for a whole one.
    let half = STREAM.split("data: [DONE]").next().unwrap();
    assert!(matches!(error(&http("200", half)), Error::CutOff(_)));
    assert!(matches!(error(&http("200", r#"data: {"error":{"message":"overloaded"}}"#)), Error::CutOff(why) if why == "overloaded"));
}

#[test]
fn stopping_ends_curl_at_once() {
    let say = r#"echo 'data: {"choices":[{"delta":{"content":"stop me"}}]}'"#;
    let f = Fixture::new(&format!("echo $$ > pid\nprintf 'HTTP/2 200 \\r\\n\\r\\n'\n{say}\nexec sleep 30"));
    let start = Instant::now();
    assert_eq!(f.answer(&json!([])).0, Err(Error::Stopped));
    assert!(start.elapsed() < Duration::from_secs(5));
    let end = Instant::now() + Duration::from_secs(2);
    while fs::exists(format!("/proc/{}", f.file("pid").trim())).unwrap() {
        assert!(Instant::now() < end, "curl is still there");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Three providers: one is slow to fill in, one can't call tools.
const MODEL: &str = r#"{"data":{"id":"acme/llama-9b","architecture":{"input_modalities":["text","image"]},"endpoints":[
{"tag":"acme/us","context_length":200000,"max_completion_tokens":100000,"supported_parameters":["tools"]},
{"tag":"acme/eu/fast","context_length":100000,"max_completion_tokens":4000,"supported_parameters":["tools","seed"]},
{"tag":"other","context_length":9000,"max_completion_tokens":null,"supported_parameters":["seed"]}]}}"#;

#[test]
fn what_the_owner_leaves_open_is_filled_in() {
    let mut f = Fixture::new(&http("200", MODEL));
    let complete = |f: &Fixture| f.with(|o| o.complete());
    let done = complete(&f).unwrap();
    // The provider without tools doesn't count. Without a limit from the owner, there's none.
    assert_eq!((done.context, done.max_tokens, done.vision), (100_000, None, true));
    f.settings.max_tokens = Some(80_000);
    assert_eq!(complete(&f).unwrap().max_tokens, Some(50_000), "a limit has to fit a context that the owner didn't know");
    assert!(f.file("args").contains("https://openrouter.ai/api/v1/models/acme/llama-9b/endpoints"));
    f.settings.providers = vec!["acme/us".into()];
    assert_eq!(complete(&f).unwrap().context, 200_000);
    (f.settings.context, f.settings.max_tokens) = (50_000, Some(9_000));
    let done = complete(&f).unwrap();
    assert_eq!((done.context, done.max_tokens), (50_000, Some(9_000)));
    for (provider, want) in [("ac", "none of the providers"), ("other", "can't call tools")] {
        f.settings.providers = vec![provider.into()];
        let why = complete(&f).unwrap_err();
        assert!(why.contains(want), "{provider}: {why}");
    }
    let f = Fixture::new(&http("404", r#"{"error":{"message":"Not Found","code":404}}"#));
    assert_eq!(complete(&f).unwrap_err(), "OpenRouter has no model called acme/llama-9b");
}

#[test]
fn a_check_says_what_is_left() {
    let check = |body: &str| Fixture::new(&http("200", body)).with(|o| o.check());
    assert_eq!(check(r#"{"data":{"limit_remaining":9.947}}"#).unwrap(), "ok, $9.95 left of your key's limit");
    assert_eq!(check(r#"{"data":{"limit_remaining":null}}"#).unwrap(), "ok");
    assert!(check("<html>").unwrap_err().contains("isn't JSON"));
}

#[test]
fn it_needs_a_key_and_a_model() {
    let mut f = Fixture::new("");
    let new = |f: &Fixture| OpenRouter::new(&f.settings, &f.top.join("key")).map(drop).unwrap_err();
    f.settings.model = "llama".into();
    assert!(new(&f).contains("say which model"));
    f.settings.model = "acme/llama-9b".into();
    fs::remove_file(f.top.join("key")).unwrap();
    assert!(new(&f).contains("bobs key openrouter"));
}
