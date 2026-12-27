//! Looks for what a card could run on: installed agents, and model servers on this computer.

use bobs_agents::find;
use bobs_models::OpenAiServer;
use bobs_proto::{Found, Offered};
use std::sync::mpsc::channel;
use std::thread;
use std::time::{Duration, Instant};

/// Where vLLM, LM Studio, Ollama, llama.cpp and others listen unless told otherwise. Only these are asked, because
/// other programs on this computer may not like being talked to.
pub const PORTS: [u16; 10] = [8001, 8000, 8002, 1234, 11434, 8080, 8081, 4000, 5000, 30000];
/// One that takes longer isn't listed. You can still type its address. Half a second of it is for LM Studio's own list, which other
/// servers may leave without an answer.
const PATIENCE: Duration = Duration::from_millis(2000);

pub fn discover(ports: &[u16]) -> Vec<Found> {
    let mut found = Vec::new();
    found.extend(find("claude", None).is_ok().then_some(Found::ClaudeCode));
    found.extend(find("codex", None).is_ok().then_some(Found::Codex));
    found.extend(find("agy", None).is_ok().then_some(Found::Antigravity));

    let (tell, answers) = channel();
    for (at, port) in ports.iter().enumerate() {
        let (tell, url) = (tell.clone(), format!("http://127.0.0.1:{port}/v1"));
        thread::spawn(move || {
            let models = OpenAiServer::models(&url).unwrap_or_default();
            let _ = tell.send((at, url, models));
        });
    }
    drop(tell);
    let end = Instant::now() + PATIENCE;
    let mut servers = Vec::new();
    while let Ok(server) = answers.recv_timeout(end.saturating_duration_since(Instant::now())) {
        servers.push(server);
    }
    servers.sort_by_key(|(at, ..)| *at);
    for (_, url, models) in servers {
        for (model, context) in models.into_iter().filter(|(m, _)| can_chat(m)) {
            found.push(Found::Model { url: url.clone(), offered: Offered { model, context } });
        }
    }
    found
}

/// Embedding models can't.
pub fn can_chat(model: &str) -> bool {
    !model.to_lowercase().contains("embed")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    fn listen(answer: Option<&'static str>) -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let _ = stream.read(&mut [0; 4096]);
            match answer {
                Some(body) => {
                    let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                    stream.write_all((head + body).as_bytes()).unwrap();
                }
                None => thread::sleep(Duration::from_secs(4)),
            }
        });
        port
    }

    #[test]
    fn finds_servers_and_does_not_wait_for_silent_ones() {
        let models = listen(Some(r#"{"data":[{"id":"a/qwen","max_model_len":9000},{"id":"text-embed-1"},{"id":"gemma"}]}"#));
        let (page, silent) = (listen(Some("<html>")), listen(None));
        let start = Instant::now();
        let found = discover(&[silent, page, models]);
        assert!(start.elapsed() < Duration::from_secs(3));
        let models: Vec<_> = found.into_iter().filter(|f| matches!(f, Found::Model { .. })).collect();
        let url = |port| format!("http://127.0.0.1:{port}/v1");
        let want =
            |model: &str, context| Found::Model { url: url(models_port(&models)), offered: Offered { model: model.into(), context } };
        assert_eq!(models, [want("a/qwen", Some(9000)), want("gemma", None)]);
    }

    #[test]
    fn a_slow_server_without_lm_studios_list_is_still_found() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        thread::spawn(move || {
            let (mut first, _) = listener.accept().unwrap();
            thread::sleep(Duration::from_millis(1000));
            let _ = first.read(&mut [0; 4096]);
            let body = r#"{"data":[{"id":"gemma"}]}"#;
            write!(first, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            let _silent = listener.accept();
            thread::sleep(Duration::from_secs(4));
        });
        let found = discover(&[port]);
        assert!(found.iter().any(|f| matches!(f, Found::Model { offered, .. } if offered.model == "gemma")), "{found:?}");
    }

    fn models_port(found: &[Found]) -> u16 {
        let Some(Found::Model { url, .. }) = found.first() else { panic!("nothing found") };
        url.trim_end_matches("/v1").rsplit(':').next().unwrap().parse().unwrap()
    }
}
