use crate::{Answer, Ask, Error, Model, Piece, sse};
use bobs_http::{Connection, Error as Http, Timeouts, Url};
use bobs_proto::{ModelServer, Stop, json};
use std::io::BufReader;
use std::time::Duration;

const CHAT: Timeouts = Timeouts { connect: Duration::from_secs(6), idle: Duration::from_secs(900) };
const QUICK: Timeouts = Timeouts { connect: Duration::from_secs(3), idle: Duration::from_secs(8) };

/// LM Studio, Ollama, llama.cpp or vLLM.
pub struct OpenAiServer {
    base: Url,
    model: String,
}

impl OpenAiServer {
    pub fn new(settings: &ModelServer) -> Result<Self, Error> {
        Ok(OpenAiServer { base: base(&settings.url)?, model: settings.model.clone() })
    }

    /// The models a server has, with their context length where it says so (vLLM does).
    pub fn models(url: &str) -> Result<Vec<(String, Option<u64>)>, Error> {
        let base = base(url)?;
        let response =
            Connection::open(&base, QUICK).and_then(|c| c.send("GET", &format!("{}/models", base.path), &[], b"")).map_err(off)?;
        let status = response.status;
        let data = response.body.read_all(4 << 20).map_err(off)?;
        if status != 200 {
            return Err(refusal(status, &data));
        }
        let list: json::Value = json::from_slice(&data).map_err(|_| Error::Refused("its list of models isn't JSON".into()))?;
        let models = list["data"].as_array().ok_or(Error::Refused("it didn't give a list of models".into()))?;
        Ok(models.iter().filter_map(|m| Some((m["id"].as_str()?.to_string(), m["max_model_len"].as_u64()))).collect())
    }
}

fn base(url: &str) -> Result<Url, Error> {
    let mut url = Url::parse(url).map_err(|e| Error::Refused(e.to_string()))?;
    url.path.truncate(url.path.trim_end_matches('/').len());
    Ok(url)
}

impl Model for OpenAiServer {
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

    #[test]
    fn lists_models_with_their_context() {
        let (_server, settings) = server(|_, to| to.send(200, "x", br#"{"data":[{"id":"q","max_model_len":131072},{"id":"r"}]}"#).unwrap());
        assert_eq!(OpenAiServer::models(&settings.url).unwrap(), [("q".to_string(), Some(131_072)), ("r".to_string(), None)]);
    }
}
