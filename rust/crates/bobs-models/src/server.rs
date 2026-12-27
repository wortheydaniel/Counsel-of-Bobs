use crate::{Answer, Ask, Error, Model, Piece, sse};
use bobs_http::{Connection, Error as Http, Timeouts, Url};
use bobs_proto::{ModelServer, Stop, json};
use std::io::BufReader;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const CHAT: Timeouts = Timeouts { connect: Duration::from_secs(6), idle: Duration::from_secs(900) };
const QUICK: Timeouts = Timeouts { connect: Duration::from_secs(3), idle: Duration::from_secs(8) };
/// For LM Studio's own list, which is asked for before every step. If it doesn't come in time, what's known already counts.
const ASIDE: Timeouts = Timeouts { connect: Duration::from_secs(1), idle: Duration::from_millis(500) };

/// LM Studio, Ollama, llama.cpp or vLLM.
pub struct OpenAiServer {
    base: Url,
    model: String,
    /// So it needn't be asked again how much context it loaded the model with.
    not_lm_studio: AtomicBool,
}

impl OpenAiServer {
    pub fn new(settings: &ModelServer) -> Result<Self, Error> {
        Ok(OpenAiServer { base: base(&settings.url)?, model: settings.model.clone(), not_lm_studio: AtomicBool::new(false) })
    }

    /// Whether a server is there and has a list of models.
    pub fn is_up(url: &str) -> bool {
        base(url).and_then(|base| usual_list(&base)).is_ok()
    }

    /// The models a server has, with their context length where it says so. vLLM does, and LM Studio for those that are loaded.
    pub fn models(url: &str) -> Result<Vec<(String, Option<u64>)>, Error> {
        let base = base(url)?;
        let mut models = usual_list(&base)?;
        if models.iter().any(|(_, context)| context.is_none())
            && let Ok(list) = lm_studio_list(&base)
        {
            for (model, context) in models.iter_mut().filter(|(_, context)| context.is_none()) {
                *context = loaded_with(&list, model);
            }
        }
        Ok(models)
    }
}

/// The list that all of these servers have.
fn usual_list(base: &Url) -> Result<Vec<(String, Option<u64>)>, Error> {
    let list = get(base, &format!("{}/models", base.path), QUICK)?;
    let models = list["data"].as_array().ok_or(Error::Refused("it didn't give a list of models".into()))?;
    Ok(models.iter().filter_map(|m| Some((m["id"].as_str()?.to_string(), m["max_model_len"].as_u64()))).collect())
}

/// LM Studio's own list. The usual one leaves out how much context a model was loaded with. Other servers refuse this.
fn lm_studio_list(base: &Url) -> Result<json::Value, Error> {
    let list = get(base, &format!("{}/api/v1/models", base.path.strip_suffix("/v1").unwrap_or(&base.path)), ASIDE)?;
    if list["models"].is_array() { Ok(list) } else { Err(Error::Refused("it isn't LM Studio".into())) }
}

/// The context of a model in LM Studio's list, if it's loaded. It can be loaded more than once, each time under another name. LM Studio
/// takes the one with exactly the name it's asked for. If none has it, any of that model can answer, so the smallest counts.
fn loaded_with(list: &json::Value, model: &str) -> Option<u64> {
    let models = list["models"].as_array()?;
    let loaded = || models.iter().flat_map(|m| m["loaded_instances"].as_array().into_iter().flatten().map(move |i| (&m["key"], i)));
    let context = |i: &json::Value| i["config"]["context_length"].as_u64().filter(|n| *n > 0);
    let named = loaded().find(|(_, i)| i["id"] == model).and_then(|(_, i)| context(i));
    named.or_else(|| loaded().filter(|(key, _)| **key == model).filter_map(|(_, i)| context(i)).min())
}

fn get(base: &Url, path: &str, times: Timeouts) -> Result<json::Value, Error> {
    // One that answers with something else isn't off, and would do it again.
    let failed = |e| if matches!(e, Http::Malformed(_) | Http::TooBig(_)) { Error::Refused(e.to_string()) } else { off(e) };
    let response = Connection::open(base, times).and_then(|c| c.send("GET", path, &[], b"")).map_err(failed)?;
    let status = response.status;
    let data = response.body.read_all(4 << 20).map_err(failed)?;
    if status != 200 {
        return Err(refusal(status, &data));
    }
    json::from_slice(&data).map_err(|_| Error::Refused("its list of models isn't JSON".into()))
}

fn base(url: &str) -> Result<Url, Error> {
    let mut url = Url::parse(url).map_err(|e| Error::Refused(e.to_string()))?;
    url.path.truncate(url.path.trim_end_matches('/').len());
    Ok(url)
}

impl Model for OpenAiServer {
    fn context(&self) -> Option<u64> {
        if self.not_lm_studio.load(Ordering::Relaxed) {
            return None;
        }
        match lm_studio_list(&self.base) {
            Ok(list) => loaded_with(&list, &self.model),
            Err(e) => {
                if matches!(e, Error::Refused(_)) {
                    self.not_lm_studio.store(true, Ordering::Relaxed);
                }
                None
            }
        }
    }

    fn answer(&self, ask: &Ask, stop: &Stop, piece: &mut dyn FnMut(Piece)) -> Result<Answer, Error> {
        let mut body = json::json!({
            "model": self.model, "messages": ask.messages,
            "stream": true, "stream_options": {"include_usage": true},
        });
        if let Some(most) = ask.max_tokens {
            body["max_tokens"] = most.into();
        }
        if ask.tools.as_array().is_some_and(|t| !t.is_empty()) {
            body["tools"] = ask.tools.clone();
        }
        let done = self.stream(&body.to_string(), stop, piece);
        // Stopping hangs up, which looks like any other failure from in there.
        if stop.is_stopped() { Err(Error::Stopped) } else { done }
    }
}

impl OpenAiServer {
    fn stream(&self, body: &str, stop: &Stop, piece: &mut dyn FnMut(Piece)) -> Result<Answer, Error> {
        let connection = Connection::open(&self.base, CHAT).map_err(off)?;
        let closer = connection.closer().map_err(off)?;
        let _hang_up = stop.on_stop(move || closer.close()); // the server stops generating when we're gone
        let path = format!("{}/chat/completions", self.base.path);
        let response = connection.send("POST", &path, &[("Content-Type", "application/json")], body.as_bytes()).map_err(off)?;
        if response.status != 200 {
            let status = response.status;
            return Err(refusal(status, &response.body.read_all(64 << 10).unwrap_or_default()));
        }
        sse::read(&mut BufReader::new(response.body), piece)
    }
}

fn off(e: Http) -> Error {
    Error::Off(e.to_string())
}

/// What a status other than 200 means, with what the server says about it.
pub fn refusal(status: u16, body: &[u8]) -> Error {
    let text = match json::from_slice(body) {
        Ok(error) => sse::message(&error),
        Err(_) => sse::message(&json::Value::String(String::from_utf8_lossy(body).into_owned())),
    };
    let text = if text.is_empty() { format!("HTTP {status}") } else { text };
    match status {
        402 | 429 => Error::Quota(text),
        423 | 503 => Error::Busy(text),
        502 | 504 => Error::Off(text),
        _ => Error::Refused(text),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Message;
    use bobs_http::{Limits, Request, Responder, Server};
    use std::sync::mpsc;
    use std::time::Instant;

    fn server(handler: impl Fn(Request, Responder) + Send + Sync + 'static) -> (Server, ModelServer) {
        let server = Server::start("127.0.0.1:0".parse().unwrap(), Limits::default(), handler).unwrap();
        let url = format!("http://{}/v1/", server.address());
        (server, ModelServer { url, model: "m".into(), context: 9000, vision: false, max_tokens: None })
    }

    fn ask(settings: &ModelServer, stop: &Stop, piece: &mut dyn FnMut(Piece)) -> Result<Answer, Error> {
        let messages = [Message::user("hi")];
        OpenAiServer::new(settings)?.answer(
            &Ask { messages: &messages, tools: &json::json!([]), max_tokens: settings.max_tokens },
            stop,
            piece,
        )
    }

    #[test]
    fn asks_in_the_right_format() {
        let (tell, told) = mpsc::channel();
        let (_server, mut settings) = server(move |r, to| {
            let body: json::Value = json::from_slice(&r.body).unwrap();
            tell.send(body.get("max_tokens").cloned()).unwrap();
            assert_eq!((r.method.as_str(), r.path.as_str()), ("POST", "/v1/chat/completions"));
            assert_eq!(body["messages"], json::json!([{"role": "user", "content": "hi"}]));
            assert_eq!(body["stream"], true);
            assert!(body.get("tools").is_none(), "some servers refuse an empty list");
            let mut to = to.stream(200, "text/event-stream").unwrap();
            to.write(b"data: {\"choices\":[{\"delta\":{\"content\":\"hello\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n").unwrap();
            to.finish().unwrap();
        });
        for limit in [None, Some(7)] {
            settings.max_tokens = limit;
            assert_eq!(ask(&settings, &Stop::new(), &mut |_| ()).unwrap().text, "hello");
            assert_eq!(told.recv().unwrap(), limit.map(json::Value::from), "without a limit it isn't mentioned");
        }
    }

    #[test]
    fn stopping_hangs_up_on_the_server_at_once() {
        let (gone, told) = mpsc::channel();
        let (_server, settings) = server(move |_, to| {
            let mut to = to.stream(200, "text/event-stream").unwrap();
            for _ in 0..500 {
                if to.write(b"data: {\"choices\":[{\"delta\":{\"content\":\"x\"}}]}\n\n").is_err() {
                    let _ = gone.send(());
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        let (stop, start) = (Stop::new(), Instant::now());
        let other = stop.clone();
        assert_eq!(ask(&settings, &stop, &mut |_| other.stop()), Err(Error::Stopped));
        told.recv_timeout(Duration::from_secs(3)).expect("the server never noticed");
        assert!(start.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn failures_keep_their_meaning() {
        for (status, body, want) in [
            (429, r#"{"error":{"message":"slow down"}}"#, Error::Quota("slow down".into())),
            (503, "busy", Error::Busy("busy".into())),
            (400, r#"{"message":"too long"}"#, Error::Refused("too long".into())),
            (500, "", Error::Refused("HTTP 500".into())),
        ] {
            let (_server, settings) = server(move |_, to| to.send(status, "x", body.as_bytes()).unwrap());
            assert_eq!(ask(&settings, &Stop::new(), &mut |_| ()), Err(want));
        }
        let (gone, settings) = server(|_, _| ());
        drop(gone);
        std::thread::sleep(Duration::from_millis(50));
        assert!(matches!(ask(&settings, &Stop::new(), &mut |_| ()), Err(Error::Off(_))));
    }

    /// What LM Studio 0.4 answers, shortened. "big" and "s" are loaded twice, and only one of "s" has the name of the model.
    const LM_STUDIO: &str = r#"{"models":[
        {"type":"llm","key":"q","max_context_length":1048576,"loaded_instances":[{"id":"q","config":{"context_length":163840}}]},
        {"type":"llm","key":"r","max_context_length":1048576,"loaded_instances":[]},
        {"type":"llm","key":"big","max_context_length":1048576,"loaded_instances":[
            {"id":"mine","config":{"context_length":8192}},{"id":"big:2","config":{"context_length":4096}}]},
        {"type":"llm","key":"s","max_context_length":1048576,"loaded_instances":[
            {"id":"s:2","config":{"context_length":4096}},{"id":"s","config":{"context_length":8192}}]}]}"#;

    #[test]
    fn lm_studio_says_what_it_loaded_a_model_with() {
        let (tell, told) = mpsc::channel();
        let (_server, mut settings) = server(move |r, to| {
            tell.send(r.path.clone()).unwrap();
            let answer = match r.path.as_str() {
                "/v1/models" => r#"{"data":[{"id":"q"},{"id":"r"},{"id":"mine"}]}"#,
                "/api/v1/models" => LM_STUDIO,
                other => panic!("{other}"),
            };
            to.send(200, "x", answer.as_bytes()).unwrap();
        });
        let of = |name: &str, context| (name.to_string(), context);
        assert_eq!(OpenAiServer::models(&settings.url).unwrap(), [of("q", Some(163_840)), of("r", None), of("mine", Some(8_192))]);
        assert_eq!(told.try_iter().collect::<Vec<_>>(), ["/v1/models", "/api/v1/models"]);
        assert!(OpenAiServer::is_up(&settings.url));
        assert_eq!(told.try_iter().collect::<Vec<_>>(), ["/v1/models"], "this happens all the time, so it only asks what it needs");
        for (model, context) in
            [("q", Some(163_840)), ("r", None), ("mine", Some(8_192)), ("big", Some(4_096)), ("s", Some(8_192)), ("gone", None)]
        {
            settings.model = model.into();
            assert_eq!(OpenAiServer::new(&settings).unwrap().context(), context, "{model}");
        }
    }

    #[test]
    fn other_servers_are_asked_for_lm_studios_list_only_once() {
        let huge = " ".repeat((4 << 20) + 1);
        for (status, body) in [(404, "no such page"), (200, "<html>"), (200, r#"{"error":"Unexpected endpoint"}"#), (200, &huge)] {
            let (tell, told) = mpsc::channel();
            let body = body.to_string();
            let start = body.chars().take(30).collect::<String>();
            let (_server, settings) = server(move |r, to| {
                tell.send(r.path).unwrap();
                to.send(status, "x", body.as_bytes()).unwrap();
            });
            let model = OpenAiServer::new(&settings).unwrap();
            assert_eq!([model.context(), model.context()], [None, None]);
            assert_eq!(told.try_iter().collect::<Vec<_>>(), ["/api/v1/models"], "{start}");
        }
        // One that's off for a moment is asked again.
        let (gone, settings) = server(|_, _| ());
        drop(gone);
        let model = OpenAiServer::new(&settings).unwrap();
        assert_eq!(model.context(), None);
        assert!(!model.not_lm_studio.load(Ordering::Relaxed));
    }

    #[test]
    fn lists_models_with_their_context() {
        let (_server, settings) = server(|_, to| to.send(200, "x", br#"{"data":[{"id":"q","max_model_len":131072},{"id":"r"}]}"#).unwrap());
        assert_eq!(OpenAiServer::models(&settings.url).unwrap(), [("q".to_string(), Some(131_072)), ("r".to_string(), None)]);
    }
}
