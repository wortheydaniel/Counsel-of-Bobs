//! OpenRouter, played by a shell script in the place of `curl` that prints what the real one prints.

use bobs_agents::{OpenRouter, key_file};
use bobs_models::{Answer, Ask, Error, Message, Model, Piece};
use bobs_proto::json::{self, Value, json};
use bobs_proto::{Data, ModelOffer, OpenRouter as Settings, Stop};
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
    // Unless the owner says otherwise.
    f.settings.data = Data::MayKeep;
    assert_eq!(provider(&f), json!({"data_collection": "deny", "only": ["acme/us"]}));
    f.settings.data = Data::MayTrain;
    assert_eq!(provider(&f), json!({"data_collection": "allow", "only": ["acme/us"]}));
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

const MODEL: &str = r#"{"data":{"id":"acme/llama-9b","architecture":{"input_modalities":["text","image"]},"endpoints":[
{"tag":"acme/us","context_length":200000,"supported_parameters":["tools"]},
{"tag":"keeper","context_length":64000,"supported_parameters":["tools"]}]}}"#;
/// Only `keeper` runs this one.
const KEPT: &str = r#"{"data":{"architecture":{"input_modalities":["text"]},"endpoints":[
{"tag":"keeper/us","context_length":32000,"supported_parameters":["tools"]}]}}"#;
/// Who keeps nothing, for all models. One can't call tools. `keeper` isn't here.
const KEEP_NOTHING: &str = r#"{"data":[
{"model_id":"acme/llama-9b","tag":"acme/us","context_length":200000,"supported_parameters":["tools"]},
{"model_id":"acme/llama-9b","tag":"acme/eu/fast","context_length":100000,"supported_parameters":["tools","seed"]},
{"model_id":"acme/llama-9b","tag":"other","context_length":9000,"supported_parameters":["seed"]},
{"model_id":"acme/tiny","tag":"other","context_length":8000,"supported_parameters":["tools"],"safety_retention":true},
{"model_id":"acme/old","tag":"acme/us","context_length":4000,"supported_parameters":[]}]}"#;
const MODELS: &str = r#"{"data":[
{"id":"acme/llama-9b","name":"Acme: Llama 9B","context_length":200000,"pricing":{"prompt":"0.0000003","completion":"0.0000012"}},
{"id":"acme/old","name":"no tools","context_length":4000,"pricing":{}},
{"id":"acme/keeps:batch","name":"in a few hours","context_length":32000,"pricing":{},"supported_parameters":["tools"]},
{"id":"acme/keeps","name":"keeps it all","context_length":32000,"pricing":{},"supported_parameters":["tools"]},
{"id":"acme/tiny","context_length":8000}]}"#;

/// OpenRouter's lists. Each question about them is added to `asked`.
fn lists() -> Fixture {
    let mut script = "grep https: args >> asked\ncase \"$*\" in\n".to_string();
    let lists = [
        ("endpoints/zdr", KEEP_NOTHING),
        ("models/acme/llama-9b/endpoints", MODEL),
        ("models/acme/keeps/endpoints", KEPT),
        ("models", MODELS),
    ];
    for (what, body) in lists {
        script += &format!("*/v1/{what}\\ *)\n{}\n;;\n", http("200", body));
    }
    script += &format!("*)\n{}\n;;\nesac", http("404", r#"{"error":{"message":"Not Found","code":404}}"#));
    Fixture::new(&script)
}

#[test]
fn what_the_owner_leaves_open_is_filled_in() {
    let mut f = lists();
    let complete = |f: &Fixture| f.with(|o| o.complete());
    let done = complete(&f).unwrap();
    // The provider without tools doesn't count. Without a limit from the owner, there's none.
    assert_eq!((done.context, done.max_tokens, done.vision), (100_000, None, true));
    f.settings.max_tokens = Some(80_000);
    assert_eq!(complete(&f).unwrap().max_tokens, Some(50_000), "a limit has to fit a context that the owner didn't know");
    f.settings.providers = vec!["acme/us".into()];
    assert_eq!(complete(&f).unwrap().context, 200_000);
    (f.settings.context, f.settings.max_tokens) = (50_000, Some(9_000));
    let done = complete(&f).unwrap();
    assert_eq!((done.context, done.max_tokens), (50_000, Some(9_000)));
}

#[test]
fn a_model_that_cant_get_the_work_is_refused_at_once() {
    let mut f = lists();
    let why = |f: &Fixture| f.with(|o| o.complete()).unwrap_err();
    let kept = "If they may keep it, add --may-keep";
    // The last one runs it, but keeps what it's sent. Only then would the option help.
    for (provider, want, says) in
        [("ac", "none of the providers", false), ("other", "can't call tools", false), ("keeper", "none of the providers", true)]
    {
        f.settings.providers = vec![provider.into()];
        assert!(why(&f).contains(want) && why(&f).contains(kept) == says, "{provider}: {}", why(&f));
    }
    f.settings = Settings { model: "acme/nope".into(), program: f.settings.program.clone(), ..Settings::default() };
    assert_eq!(why(&f), "OpenRouter has no model called acme/nope");
    f.settings.model = "acme/keeps".into();
    assert_eq!(why(&f), format!("no provider runs acme/keeps without keeping what it's sent. {kept}"));
}

#[test]
fn the_owner_can_let_providers_keep_the_work_or_train_on_it() {
    let mut f = lists();
    f.settings.model = "acme/keeps".into();
    f.settings.data = Data::MayKeep;
    let done = f.with(|o| o.complete()).unwrap();
    assert_eq!((done.context, done.vision, done.data), (32_000, false, Data::MayKeep));
    f.settings.providers = vec!["acme".into()];
    assert_eq!(f.with(|o| o.complete()).unwrap_err(), "none of the providers you allow runs acme/keeps");
    // Now the smallest of all of them counts, not only of those that keep nothing.
    f.settings =
        Settings { model: "acme/llama-9b".into(), data: Data::MayTrain, program: f.settings.program.clone(), ..Settings::default() };
    assert_eq!(f.with(|o| o.complete()).unwrap().context, 64_000);
    let models: Vec<_> = f.with(|o| o.models()).unwrap().into_iter().filter_map(|o| o.model).collect();
    assert_eq!(models, ["acme/keeps"], "the others don't say that they can call tools");
}

#[test]
fn only_models_that_can_get_the_work_are_offered() {
    let mut f = lists();
    let offers = f.with(|o| o.models()).unwrap();
    // The context is the one that the card would get.
    let about = "100000 tokens of context, $0.30 in and $1.20 out for a million tokens";
    let offer = |model: &str, name: &str, about: &str| ModelOffer {
        model: Some(model.into()),
        name: name.into(),
        about: about.into(),
        ..ModelOffer::default()
    };
    let tiny = "8000 tokens of context, may be kept to look for abuse";
    let want = [offer("acme/llama-9b", "Acme: Llama 9B", about), offer("acme/tiny", "acme/tiny", tiny)];
    assert_eq!(offers, want);
    assert_eq!(f.file("asked").lines().count(), 2, "it doesn't ask about each model");
    // And only those that a provider runs which the owner allows.
    f.settings.providers = vec!["acme/us".into()];
    let offers = f.with(|o| o.models()).unwrap();
    assert_eq!(offers.iter().filter_map(|o| o.model.as_deref()).collect::<Vec<_>>(), ["acme/llama-9b"]);
    f.settings.providers = vec!["nobody".into()];
    assert_eq!(f.with(|o| o.models()).unwrap_err(), "the providers you allow have no model that can work here");
}

#[test]
fn a_check_says_what_is_left() {
    let check = |body: &str| Fixture::new(&http("200", body)).with(|o| o.check());
    assert_eq!(check(r#"{"data":{"limit_remaining":9.947}}"#).unwrap(), "ok, $9.95 left of your key's limit");
    assert_eq!(check(r#"{"data":{"limit_remaining":null}}"#).unwrap(), "ok");
    assert!(check("<html>").unwrap_err().contains("isn't JSON"));
    for left in ["0", "-0.01"] {
        assert!(check(&format!(r#"{{"data":{{"limit_remaining":{left}}}}}"#)).unwrap_err().contains("used up"));
    }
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

#[test]
fn an_error_instead_of_a_stream_keeps_its_meaning() {
    let error = |code: &str| {
        let body = format!(r#"{{"error":{{"message":"why"{code}}}}}"#);
        Fixture::new(&http("200", &body)).answer(&json!([])).0.unwrap_err()
    };
    assert_eq!(error(r#","code":402"#), Error::Quota("why".into()));
    assert_eq!(error(r#","code":502"#), Error::Off("why".into()));
    assert_eq!(error(""), Error::Off("why".into()));
}

#[test]
fn what_curl_says_about_a_broken_line_is_kept() {
    let half = r#"printf 'HTTP/2 200 \r\n\r\ndata: {"choices":[{"delta":{"content":"half"}}]}\n\n'
echo 'curl: (28) Operation too slow' >&2; exit 28"#;
    let (answer, said) = Fixture::new(half).answer(&json!([]));
    assert_eq!((answer.unwrap_err(), said.as_str()), (Error::CutOff("(28) Operation too slow".into()), "half"));
    // An old one, which prints more after the reason.
    let old = "echo 'curl: option --suppress-connect-headers: is unknown' >&2\necho \"curl: try 'curl --help'\" >&2; exit 2";
    let why = Fixture::new(old).answer(&json!([])).0.unwrap_err();
    assert_eq!(why, Error::Off("option --suppress-connect-headers: is unknown".into()));
    // Something it left running keeps its error output open.
    let start = Instant::now();
    assert!(matches!(Fixture::new("sleep 20 >/dev/null & exit 1").answer(&json!([])).0, Err(Error::Off(_))));
    assert!(start.elapsed() < Duration::from_secs(5));
}

#[test]
fn an_error_after_the_200_is_cut_off_with_its_message() {
    let middle = "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"half\"},\"finish_reason\":null}]}\n\n\
                  data: {\"error\":{\"code\":429,\"message\":\"Rate limit exceeded\"},\"choices\":[{\"index\":0,\"delta\":{\"content\":\"\"},\"finish_reason\":\"error\"}]}\n\n";
    let (answer, said) = Fixture::new(&http("200", middle)).answer(&json!([]));
    assert_eq!(said, "half");
    assert_eq!(answer.unwrap_err(), Error::CutOff("Rate limit exceeded".into()));
}

#[test]
fn a_stream_of_only_comments_is_cut_off() {
    let why =
        Fixture::new(&http("200", ": OPENROUTER PROCESSING\n\n: OPENROUTER PROCESSING\n\n: OPENROUTER PROCESSING")).answer(&json!([]));
    assert_eq!(why.1, "");
    assert!(matches!(why.0, Err(Error::CutOff(_))), "{:?}", why.0);
}

#[test]
fn a_continue_before_the_answer_is_not_taken_for_the_answer() {
    let script =
        format!("printf 'HTTP/1.1 100 Continue\\r\\n\\r\\nHTTP/1.1 200 OK\\r\\ncontent-type: x\\r\\n\\r\\n'\ncat <<'X'\n{STREAM}\nX");
    let (answer, _) = Fixture::new(&script).answer(&json!([]));
    assert_eq!(answer.unwrap().calls.len(), 1);
}

#[test]
fn a_header_longer_than_the_read_limit_doesnt_lose_the_answer() {
    let script = r#"printf 'HTTP/2 200 \r\nx-pad: '
head -c 200000 /dev/zero | tr '\0' 'a'
printf '\r\n\r\n'
printf 'data: {"choices":[{"delta":{"content":"ok"},"finish_reason":"stop"}]}\ndata: [DONE]\n'
"#;
    let (answer, said) = Fixture::new(script).answer(&json!([]));
    assert_eq!((answer.unwrap().text.as_str(), said.as_str()), ("ok", "ok"));
}

#[test]
fn the_option_is_only_named_where_it_helps() {
    let why = |providers: &[&str], endpoint: &str| {
        let about = format!(r#"{{"data":{{"endpoints":[{endpoint}]}}}}"#);
        let mut f =
            Fixture::new(&format!("case \"$*\" in\n*zdr*)\n{}\n;;\n*)\n{}\n;;\nesac", http("200", r#"{"data":[]}"#), http("200", &about)));
        f.settings.providers = providers.iter().map(|p| (*p).into()).collect();
        f.with(|o| o.complete()).unwrap_err()
    };
    let (able, unable) = (r#"{"tag":"keeper","supported_parameters":["tools"]}"#, r#"{"tag":"keeper","supported_parameters":[]}"#);
    assert!(why(&[], able).contains("--may-keep") && why(&["keeper"], able).contains("--may-keep"));
    assert!(
        !why(&["acme"], able).contains("--may-keep") && !why(&[], unable).contains("--may-keep") && !why(&[], "").contains("--may-keep")
    );
    // Also when those that keep nothing can't call tools, but one that keeps it can.
    let mut f = lists();
    (f.settings.model, f.settings.providers) = ("acme/llama-9b".into(), vec!["other".into(), "keeper".into()]);
    let refusal = f.with(|o| o.complete()).unwrap_err();
    assert!(refusal.contains("can't call tools") && refusal.contains("--may-keep"), "{refusal}");
}
