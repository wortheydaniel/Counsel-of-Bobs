//! A pretend Agent Client Protocol (ACP) harness for tests.
//!
//! Reads the behavior name from `FAKE_ACP_ACT` and optional space-separated flags from `AGENT_FEATURES`:
//! `steer`, `resume`, `effort`, `always` (only `allow_always`), `refuse` (reject `/steer`).
//! Appends every received prompt to `$HOME/asked.jsonl`.

use serde_json::{Value, json};
use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

struct Shared {
    out: Mutex<()>,
    stop: AtomicBool,
    answers: Mutex<Option<mpsc::Sender<Value>>>,
    steered: Mutex<Vec<String>>,
    discarded: Mutex<Vec<String>>,
    home: PathBuf,
    who: String,
    act: String,
    features: Vec<String>,
    state: Mutex<HashMap<String, String>>,
}

impl Shared {
    fn has(&self, flag: &str) -> bool {
        self.features.iter().any(|f| f == flag)
    }

    fn send(&self, mut msg: Value) {
        if let Some(obj) = msg.as_object_mut() {
            obj.insert("jsonrpc".into(), json!("2.0"));
        }
        let _guard = self.out.lock().unwrap();
        let mut stdout = std::io::stdout().lock();
        let _ = writeln!(stdout, "{msg}");
        let _ = stdout.flush();
    }

    fn update(&self, session: &str, update: Value) {
        self.send(json!({"method": "session/update", "params": {"sessionId": session, "update": update}}));
    }

    fn say(&self, session: &str, text: &str) {
        let chars: Vec<char> = text.chars().collect();
        for chunk in chars.chunks(700) {
            let s: String = chunk.iter().collect();
            self.update(session, json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": s}}));
        }
    }

    fn think(&self, session: &str, text: &str) {
        self.update(session, json!({"sessionUpdate": "agent_thought_chunk", "content": {"type": "text", "text": text}}));
    }

    fn step(&self, session: &str, id: usize, cmd: &str, folder: &str) -> String {
        self.update(
            session,
            json!({"sessionUpdate": "tool_call", "toolCallId": id.to_string(), "title": "terminal", "status": "in_progress", "rawInput": {"command": cmd}}),
        );
        let mut command = Command::new("sh");
        command.args(["-c", cmd]).current_dir(folder).stdout(Stdio::piped()).stderr(Stdio::piped());
        // Run command in its own process group so cancel kills descendants.
        // SAFETY: setsid is async-signal-safe and puts the child in its own process group so cancel can stop descendants.
        #[cfg(unix)]
        unsafe {
            use std::os::unix::process::CommandExt;
            command.pre_exec(|| if libc::setsid() == -1 { Err(std::io::Error::last_os_error()) } else { Ok(()) });
        }
        let mut child = command.spawn().expect("spawn step");
        while child.try_wait().ok().flatten().is_none() {
            if self.stop.load(Ordering::SeqCst) {
                // SAFETY: child leads its own process group and has not been reaped yet.
                #[cfg(unix)]
                unsafe {
                    libc::killpg(child.id() as libc::pid_t, libc::SIGKILL);
                }
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        let out = child
            .wait_with_output()
            .map(|o| format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)))
            .unwrap_or_default();
        self.update(
            session,
            json!({"sessionUpdate": "tool_call_update", "toolCallId": id.to_string(), "status": "completed", "rawOutput": out}),
        );
        self.update(session, json!({"sessionUpdate": "usage_update", "used": 1000 + id, "size": 200_000}));
        out
    }

    fn may(&self, session: &str, text: &str) -> bool {
        let (tx, rx) = mpsc::channel();
        *self.answers.lock().unwrap() = Some(tx);
        let choices = if self.has("always") {
            json!([{"optionId": "always", "kind": "allow_always"}])
        } else {
            json!([
                {"optionId": "always", "kind": "allow_always"},
                {"optionId": "yes", "kind": "allow_once"},
                {"optionId": "no", "kind": "reject_once"}
            ])
        };
        let call = json!({"toolCallId": "p", "title": text, "rawInput": {"command": text}});
        self.send(json!({"id": "may-1", "method": "session/request_permission", "params": {"sessionId": session, "toolCall": call, "options": choices}}));
        let reply = rx.recv().unwrap_or(Value::Null);
        let opt = reply["outcome"]["optionId"].as_str().unwrap_or("");
        opt == "yes" || opt == "always"
    }

    fn sleep_or_stop(&self, secs: f64) {
        let start = Instant::now();
        let limit = Duration::from_secs_f64(secs);
        while start.elapsed() < limit && !self.stop.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn options(&self) -> Value {
        let st = self.state.lock().unwrap();
        let mut out = vec![
            json!({
                "id": "my_model",
                "category": "model",
                "currentValue": st["model"],
                "options": [{"name": "Model A", "value": "own:model-a"}, {"name": "Model B", "value": "own:model-b"}]
            }),
            json!({
                "id": "my_mode",
                "category": "mode",
                "currentValue": st["mode"],
                "options": [{"name": "Ask", "value": "ask"}, {"name": "Don't Ask", "value": "session"}]
            }),
        ];
        if self.has("effort") {
            out.push(json!({
                "id": "my_effort",
                "category": "thought_level",
                "currentValue": st["effort"],
                "options": [{"name": "Low", "value": "low"}, {"name": "High", "value": "high"}]
            }));
        }
        Value::Array(out)
    }

    fn session_file(&self, session: &str) -> PathBuf {
        self.home.join("sessions").join(session)
    }

    fn run_act(&self, number: Value, session: &str, prompt: &str, folder: &str) {
        let sf = self.session_file(session);
        let before = fs::read_to_string(&sf).unwrap_or_default().lines().count();
        fs::create_dir_all(sf.parent().unwrap()).unwrap();
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&sf) {
            let _ = writeln!(f, "x");
        }
        let st = self.state.lock().unwrap().clone();
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(self.home.join("asked.jsonl")) {
            let entry = json!({
                "who": self.who,
                "session": session,
                "prompt": prompt,
                "folder": folder,
                "model": st["model"],
                "effort": st["effort"],
                "mode": st["mode"],
            });
            let _ = f.write_all(format!("{entry}\n").as_bytes());
        }

        let who = self.who.as_str();
        let mut failed = false;
        match self.act.as_str() {
            "job_fill" => {
                if before == 0 {
                    self.think(session, "hm");
                    self.say(session, "I'll make it.");
                    self.step(session, 1, "echo made > out.txt; echo printed", folder);
                    self.say(session, "The file is there.");
                } else if before == 1 {
                    self.say(session, "All steps are done.\nLESSON: check the totals twice\nDONE");
                } else {
                    self.say(session, "Added it.\nDONE");
                }
            }
            "blocked_map" => {
                let text = if before == 0 { "**BLOCKED:** which map?" } else { "Used the south one.\n**DONE**" };
                self.say(session, text);
            }
            "loop_stuck" => {
                if who == "qwen" {
                    let mut i = 1;
                    while !self.stop.load(Ordering::SeqCst) && i <= 20 {
                        self.step(session, i, "echo same", folder);
                        i += 1;
                    }
                } else if who == "checker" {
                    while !self.stop.load(Ordering::SeqCst) {
                        self.think(session, "again and again. ");
                    }
                }
            }
            "empty" => {}
            "may_rm" => {
                let ok = self.may(session, "rm -rf old");
                self.say(session, &format!("allowed: {ok}\nDONE"));
            }
            "may_rm_remember" => {
                let ok = if before == 0 { self.may(session, "rm x") } else { false };
                self.say(session, &format!("allowed: {ok}\nDONE"));
            }
            "wait_and_stop" => {
                if before == 0 {
                    self.step(session, 1, "touch on; sleep 100", folder);
                }
                self.say(session, "ok\nDONE");
            }
            "steer_wait" => {
                if before == 0 {
                    self.step(session, 1, "touch on", folder);
                    for _ in 0..100 {
                        if !self.steered.lock().unwrap().is_empty() || self.stop.load(Ordering::SeqCst) {
                            break;
                        }
                        self.sleep_or_stop(0.1);
                    }
                }
                let st_list = self.steered.lock().unwrap().clone();
                let heard = if st_list.is_empty() { prompt.to_string() } else { format!("{st_list:?}") };
                self.say(session, &format!("heard {heard}\nDONE"));
            }
            "lost_session" => {
                let text = if prompt.contains("a conversation that") { "ok\nDONE" } else { "BLOCKED: a map" };
                self.say(session, text);
            }
            "discard_recovery" => {
                let disc = self.discarded.lock().unwrap().clone();
                if disc.is_empty() {
                    self.send(json!({
                        "id": number,
                        "error": {"code": -32603, "message": "Internal error", "data": {"details": "unknown_execution: a turn was lost. Send `/discard a-1` and `/discard a-2` here"}}
                    }));
                    failed = true;
                } else {
                    self.say(session, &format!("without {disc:?}\nDONE"));
                }
            }
            "fail_no_server" => {
                self.send(
                    json!({"id": number, "error": {"code": -32603, "message": "Internal error", "data": {"details": "no model server"}}}),
                );
                failed = true;
            }
            "kim_hello" => self.say(session, &format!("{who} here\nDONE")),
            "chat_lines" => {
                let out = self.step(session, 1, "echo x >> list; wc -l < list", folder);
                self.say(session, &format!("{who} has {}", out.trim()));
            }
            "group_sound_off" => {
                let text = if who == "qwen" { "PASS".to_string() } else { format!("<b>{who}</b> here") };
                self.say(session, &text);
            }
            "restart_hello" => self.say(session, &format!("{who} here")),
            "stop_cmd_loop" => {
                if before == 0 {
                    self.step(session, 1, "touch on; while :; do echo waiting; sleep 0.2; done", folder);
                }
                self.say(session, "ok\nDONE");
            }
            "sleep_late" => {
                self.sleep_or_stop(100.0);
                self.say(session, "late");
            }
            "stop_chat" => {
                if prompt.contains("wait") {
                    self.sleep_or_stop(100.0);
                }
                self.say(session, &format!("{who} heard"));
            }
            "tail_echo" => {
                let chars: Vec<char> = prompt.chars().collect();
                let tail: String = chars.iter().rev().take(4).rev().collect();
                self.say(session, &format!("did {tail}"));
            }
            "sleep_tagged" => {
                self.step(session, 1, "touch ready; sleep 60", folder);
                self.say(session, "ok\nDONE");
            }
            _ => self.say(session, "ok\nDONE"),
        }

        if !failed {
            let reason = if self.stop.load(Ordering::SeqCst) { "cancelled" } else { "end_turn" };
            self.send(json!({"id": number, "result": {"stopReason": reason, "usage": {"outputTokens": 7}}}));
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let who = std::env::var("FAKE_ACP_WHO")
        .ok()
        .filter(|w| !w.is_empty())
        .or_else(|| args.iter().position(|a| a == "-p").and_then(|i| args.get(i + 1)).cloned())
        .unwrap_or_else(|| args.first().and_then(|p| p.rsplit('/').next()).unwrap_or("agent").to_string());
    let home = PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| "/tmp".into()));
    let act = std::env::var("FAKE_ACP_ACT").unwrap_or_default();
    let features =
        std::env::var("AGENT_FEATURES").unwrap_or_else(|_| "steer resume".into()).split_whitespace().map(str::to_string).collect();
    let mut state = HashMap::new();
    state.insert("model".into(), "own:model-a".into());
    state.insert("effort".into(), "high".into());
    state.insert("mode".into(), "ask".into());

    let shared = Arc::new(Shared {
        out: Mutex::new(()),
        stop: AtomicBool::new(false),
        answers: Mutex::new(None),
        steered: Mutex::new(Vec::new()),
        discarded: Mutex::new(Vec::new()),
        home,
        who,
        act,
        features,
        state: Mutex::new(state),
    });

    let stdin = std::io::stdin();
    let mut folder = String::new();
    for line in BufReader::new(stdin.lock()).lines().map_while(Result::ok) {
        let Ok(m) = serde_json::from_str::<Value>(&line) else { continue };
        let method = m["method"].as_str().unwrap_or("");
        let params = m["params"].clone();
        let number = m["id"].clone();
        if method.is_empty() {
            if let Some(tx) = shared.answers.lock().unwrap().take() {
                let _ = tx.send(m["result"].clone());
            }
            continue;
        }
        match method {
            "initialize" => {
                let can =
                    if shared.has("resume") { json!({"loadSession": true, "sessionCapabilities": {"resume": {}}}) } else { json!({}) };
                shared.send(json!({"id": number, "result": {"protocolVersion": 1, "agentInfo": {"name": "pretend", "version": "9"}, "agentCapabilities": can}}));
            }
            "session/new" | "session/resume" => {
                folder = params["cwd"].as_str().unwrap_or(".").to_string();
                let sessions_dir = shared.home.join("sessions");
                fs::create_dir_all(&sessions_dir).unwrap();
                let session = params["sessionId"].as_str().map(str::to_string).unwrap_or_else(|| {
                    let count = fs::read_dir(&sessions_dir).map(|d| d.count()).unwrap_or(0);
                    format!("{}-{count}", shared.who)
                });
                let sf = shared.session_file(&session);
                if method == "session/resume" && !sf.exists() {
                    shared.send(json!({"id": number, "error": {"code": -32002, "message": "Resource not found"}}));
                    continue;
                }
                let _ = OpenOptions::new().create(true).append(true).open(&sf);
                if method == "session/resume" {
                    shared.say(&session, "PLAYED BACK");
                }
                shared.send(json!({"id": number, "result": {"sessionId": session, "configOptions": shared.options()}}));
                if shared.has("steer") {
                    shared
                        .update(&session, json!({"sessionUpdate": "available_commands_update", "availableCommands": [{"name": "steer"}]}));
                }
            }
            "session/set_config_option" => {
                let cid = params["configId"].as_str().unwrap_or("");
                let val = params["value"].as_str().unwrap_or("").to_string();
                if let Some(key) = cid.strip_prefix("my_") {
                    shared.state.lock().unwrap().insert(key.into(), val);
                }
                shared.send(json!({"id": number, "result": {"configOptions": shared.options()}}));
            }
            "session/prompt" => {
                let text = params["prompt"][0]["text"].as_str().unwrap_or("").to_string();
                let session = params["sessionId"].as_str().unwrap_or("").to_string();
                if let Some(rest) = text.strip_prefix("/steer ") {
                    if shared.has("refuse") {
                        shared.send(json!({"id": number, "error": {"code": -32603, "message": "Busy"}}));
                    } else {
                        shared.steered.lock().unwrap().push(rest.into());
                        shared.say(&session, "⏩ Steer queued");
                        shared.send(json!({"id": number, "result": {"stopReason": "end_turn"}}));
                    }
                } else if let Some(rest) = text.strip_prefix("/discard ") {
                    shared.discarded.lock().unwrap().push(rest.into());
                    shared.send(json!({"id": number, "result": {"stopReason": "end_turn"}}));
                } else {
                    let s = shared.clone();
                    let f = folder.clone();
                    thread::spawn(move || s.run_act(number, &session, &text, &f));
                }
            }
            "session/cancel" => {
                shared.stop.store(true, Ordering::SeqCst);
                if let Some(tx) = shared.answers.lock().unwrap().take() {
                    let _ = tx.send(json!({"outcome": {"outcome": "cancelled"}}));
                }
            }
            _ => {}
        }
    }
}
