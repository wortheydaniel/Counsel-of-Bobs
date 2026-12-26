//! Claude Code, Codex and Antigravity, played by shell scripts that print what the real ones print.

use bobs_agents::{Antigravity, Claude, Codex, End, Host, Turn, models};
use bobs_proto::{CardKind, EndState, ModelOffer, Stop, Subscription, What};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

struct Fixture {
    top: PathBuf,
    settings: Subscription,
    events: Mutex<Vec<What>>,
    session: Mutex<Option<String>>,
    stop: Stop,
    stop_at: Option<&'static str>,
}

impl Host for Fixture {
    fn event(&self, what: What) {
        if let (What::Text { text }, Some(at)) = (&what, self.stop_at)
            && text.contains(at)
        {
            self.stop.stop();
        }
        self.events.lock().unwrap().push(what);
    }

    fn messages(&self) -> Vec<String> {
        Vec::new()
    }

    fn session(&self, id: &str) {
        *self.session.lock().unwrap() = Some(id.into());
    }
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
        let top = std::env::temp_dir().join(format!("bobs-programs-{}-{}", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed)));
        fs::create_dir_all(&top).unwrap();
        let program = top.join("agent");
        fs::write(&program, format!("#!/bin/bash\nprintf '%s\\n' \"$@\" > args\ncat > input\n{script}\n")).unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        let settings = Subscription { model: None, program: Some(program.to_str().unwrap().into()) };
        Fixture { top, settings, events: Mutex::default(), session: Mutex::default(), stop: Stop::new(), stop_at: None }
    }

    fn claude(&self, changes: bool, session: Option<&str>) -> End {
        let turn = Turn { about: "You are claude.".into(), ask: "do it".into(), changes, ..Turn::default() };
        Claude { settings: &self.settings, project: &self.top, time: Duration::from_secs(20) }.run(&turn, session, self, &self.stop)
    }

    fn codex(&self, changes: bool, session: Option<&str>) -> End {
        let turn = Turn { about: "You are codex.".into(), ask: "do it".into(), changes, ..Turn::default() };
        Codex { settings: &self.settings, project: &self.top, time: Duration::from_secs(20) }.run(&turn, session, self, &self.stop)
    }

    fn antigravity(&self, turn: &Turn, session: Option<&str>) -> End {
        let (settings, key) = (&self.settings, Path::new("/data/key"));
        Antigravity { settings, project: &self.top, key, time: Duration::from_secs(20) }.run(turn, session, self, &self.stop)
    }

    fn file(&self, name: &str) -> String {
        fs::read_to_string(self.top.join(name)).unwrap()
    }

    /// Whether these arguments were given right after each other.
    fn args(&self, want: &str) -> bool {
        self.file("args").contains(&(want.replace(' ', "\n") + "\n"))
    }
}

const CLAUDE: &str = r#"cat <<'X'
{"type":"system","subtype":"init","session_id":"s-1"}
{"type":"stream_event","event":{"type":"message_start"},"parent_tool_use_id":null}
{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"hm"}},"parent_tool_use_id":null}
{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Looking."}},"parent_tool_use_id":null}
{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"cat a.txt","description":"x"}}]},"parent_tool_use_id":null}
{"type":"stream_event","event":{"type":"message_delta","delta":{},"usage":{"input_tokens":2,"cache_read_input_tokens":100,"output_tokens":7}},"parent_tool_use_id":null}
not json
{"type":"assistant","message":{"content":[{"type":"tool_use","id":"sub","name":"Bash","input":{"command":"secret helper"}}]},"parent_tool_use_id":"t0"}
{"type":"user","message":{"content":[{"tool_use_id":"t1","type":"tool_result","content":"hello","is_error":false}]},"parent_tool_use_id":null}
{"type":"result","subtype":"success","is_error":false,"result":"All good.","session_id":"s-1"}
X"#;

#[test]
fn claude_codes_report_becomes_events() {
    let f = Fixture::new(CLAUDE);
    assert_eq!(f.claude(true, None), End { state: EndState::Done, text: "All good.".into() });
    let events = f.events.lock().unwrap();
    let want = [
        What::Thinking { text: "hm".into() },
        What::Text { text: "Looking.".into() },
        What::ToolStarted { call: "t1".into(), name: "Bash".into(), detail: "cat a.txt".into() },
    ];
    assert_eq!(events[..3], want);
    assert!(matches!(events[3], What::Usage { prompt: 102, completion: 7, .. }));
    assert_eq!(
        events[4..],
        [What::ToolOutput { call: "t1".into(), text: "hello".into() }, What::ToolEnded { call: "t1".into(), ok: true }]
    );
    assert_eq!(f.session.lock().unwrap().as_deref(), Some("s-1"));
    assert_eq!(f.file("input"), "do it");
    assert!(f.args("--permission-mode acceptEdits") && !f.file("args").contains("--resume"));
}

#[test]
fn looking_only_means_no_tools_that_change_things() {
    let f = Fixture::new(CLAUDE);
    f.claude(false, Some("s-0"));
    assert!(f.args("--tools Read,Glob,Grep") && f.args("--resume s-0"));
    assert!(!f.file("args").contains("Bash") && !f.file("args").contains("acceptEdits"));
    let turn = Turn { talks: true, ..Turn::default() };
    Claude { settings: &f.settings, project: &f.top, time: Duration::from_secs(20) }.run(&turn, None, &f, &f.stop);
    assert!(f.file("args").contains("--tools\n\n") && !f.file("args").contains("Read"));
    let f = Fixture::new("echo '{\"type\":\"item.completed\",\"item\":{\"type\":\"agent_message\",\"text\":\"ok\"}}'");
    f.codex(false, None);
    assert!(f.args("sandbox_mode=\"read-only\"") && !f.file("args").contains("workspace-write"));
}

#[test]
fn a_session_that_is_gone_starts_over() {
    let gone = r#"if grep -q resume args; then echo '{"type":"result","subtype":"error_during_execution","is_error":true,"errors":["No conversation found with session ID: s-0"]}'; exit 1; fi"#;
    let f = Fixture::new(&format!("{gone}\n{CLAUDE}"));
    assert_eq!(f.claude(true, Some("s-0")).text, "All good.");
    assert!(f.events.lock().unwrap().iter().any(|w| matches!(w, What::Note { text } if text.contains("starts over"))));
}

#[test]
fn failures_say_why() {
    let f =
        Fixture::new(r#"echo '{"type":"result","subtype":"success","is_error":true,"result":"You have hit your usage limit"}'; exit 1"#);
    assert_eq!(f.claude(true, None), End { state: EndState::Error, text: "You have hit your usage limit".into() });
    let f = Fixture::new("echo 'please sign in' >&2; exit 3");
    let end = f.claude(true, None);
    assert!(end.state == EndState::Error && end.text.contains("please sign in"), "{end:?}");
    let f = Fixture::new(r#"echo '{"type":"turn.failed","error":{"message":"no credits"}}'; exit 1"#);
    assert_eq!(f.codex(true, None).text, "no credits");
    let mut f = Fixture::new("");
    f.settings.program = Some("/nowhere/claude".into());
    assert!(f.claude(true, None).text.contains("isn't there"));
}

#[test]
fn codexs_report_becomes_events() {
    let f = Fixture::new(
        r#"cat <<'X'
{"type":"thread.started","thread_id":"th-1"}
{"type":"turn.started"}
{"type":"item.completed","item":{"id":"0","type":"agent_message","text":"I'll look."}}
{"type":"item.started","item":{"id":"1","type":"command_execution","command":"/bin/bash -lc 'cat a.txt'","status":"in_progress"}}
{"type":"item.completed","item":{"id":"1","type":"command_execution","command":"/bin/bash -lc 'cat a.txt'","aggregated_output":"hello\n","exit_code":1,"status":"failed"}}
{"type":"item.completed","item":{"id":"2","type":"file_change","changes":[{"path":"a.txt","kind":"update"}],"status":"completed"}}
{"type":"item.completed","item":{"id":"3","type":"agent_message","text":"**BLOCKED:** which one?"}}
{"type":"turn.completed","usage":{"input_tokens":10,"output_tokens":5}}
X"#,
    );
    let end = f.codex(true, Some("th-0"));
    assert_eq!(end, End { state: EndState::Blocked, text: "**BLOCKED:** which one?".into() });
    let events = f.events.lock().unwrap();
    assert_eq!(events[1], What::ToolStarted { call: "1".into(), name: "shell".into(), detail: "cat a.txt".into() });
    assert_eq!(events[3], What::ToolEnded { call: "1".into(), ok: false });
    assert_eq!(events[4], What::ToolStarted { call: "2".into(), name: "edit".into(), detail: "a.txt".into() });
    assert!(f.args("exec resume") && f.args("th-0 -"));
    assert!(f.file("input").starts_with("You are codex."));
    assert_eq!(f.session.lock().unwrap().as_deref(), Some("th-1"));
}

#[test]
fn stopping_ends_the_agent_and_what_it_started() {
    let say = r#"echo '{"type":"stream_event","event":{"type":"content_block_delta","delta":{"text":"now"}}}'"#;
    // This one ignores being asked nicely.
    let mut f = Fixture::new(&format!("trap '' TERM\n(while sleep 0.1; do echo x >> tick; done) &\n{say}\nwhile true; do sleep 1; done"));
    f.stop_at = Some("now");
    let start = Instant::now();
    assert_eq!(f.claude(true, None).state, EndState::Stopped);
    assert!(start.elapsed() < Duration::from_secs(6));
    std::thread::sleep(Duration::from_millis(200));
    let size = || fs::metadata(f.top.join("tick")).map_or(0, |m| m.len());
    let before = size();
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(size(), before, "something is still running");
}

#[test]
fn something_left_running_does_not_hold_it_up() {
    let f = Fixture::new(&format!("{CLAUDE}\nsleep 15 &"));
    let start = Instant::now();
    assert_eq!(f.claude(true, None).state, EndState::Done);
    assert!(start.elapsed() < Duration::from_secs(5));
}

#[test]
fn shared_skills_cannot_be_edited_and_new_ones_have_a_place() {
    let folder = |name: &str| Some(PathBuf::from("/data").join(name));
    for changes in [true, false] {
        let f = Fixture::new(CLAUDE);
        let turn = Turn { changes, skills: folder("skills"), new_skills: folder("a \"b\""), ..Turn::default() };
        Claude { settings: &f.settings, project: &f.top, time: Duration::from_secs(20) }.run(&turn, None, &f, &f.stop);
        assert!(f.file("args").contains("--disallowedTools\nEdit(//data/skills/**)\n"));
        Codex { settings: &f.settings, project: &f.top, time: Duration::from_secs(20) }.run(&turn, None, &f, &f.stop);
        let place = r#"sandbox_workspace_write.writable_roots=["/data/a \"b\""]"#;
        assert_eq!(f.file("args").contains(place), changes);
    }
}

/// What `agy` 1.6 prints.
const AGY: &str = r#"cat <<'X'
{"event":"init","conversation_id":"c-1","init":{"tools":[],"permission_mode":"proceed-in-sandbox"}}
{"event":"step_update","step_update":{"conversation_id":"c-1","step_index":0,"state":"DONE","step_type":"user_input"}}
{"event":"step_update","step_update":{"conversation_id":"c-1","step_index":1,"state":"ACTIVE","step_type":"agent_response","text_delta":"Look"}}
{"event":"step_update","step_update":{"conversation_id":"c-1","step_index":1,"state":"DONE","step_type":"agent_response","text_delta":"ing.\n","duration_seconds":1.5,"usage":{"input_tokens":2,"output_tokens":7,"cache_read_tokens":100}}}
{"event":"step_update","step_update":{"conversation_id":"c-1","step_index":2,"state":"ACTIVE","step_type":"tool","tool_name":"run_command","tool_info":{"name":"run_command","parameters":{"CommandLine":"cat a.txt"}}}}
{"event":"step_update","step_update":{"conversation_id":"c-1","step_index":2,"state":"DONE","step_type":"tool","tool_name":"run_command","tool_info":{"output":"Command exited with code 1.\n\nHints.\n\nCommand output:\nhello\r\n"}}}
{"event":"step_update","step_update":{"conversation_id":"helper","step_index":2,"state":"ACTIVE","step_type":"agent_response","text_delta":"secret helper"}}
{"event":"step_update","step_update":{"conversation_id":"c-1","step_index":3,"state":"ACTIVE","step_type":"tool","tool_name":"write_file","tool_info":{"parameters":{"Path":"/b.txt"}}}}
{"event":"step_update","step_update":{"conversation_id":"c-1","step_index":3,"state":"ERROR","step_type":"tool","tool_name":"write_file","tool_info":{"error":{"message":"no"}}}}
{"event":"step_update","step_update":{"conversation_id":"c-1","step_index":4,"state":"ACTIVE","step_type":"agent_response","text_delta":"All good."}}
{"event":"result","result":{"conversation_id":"c-1","status":"SUCCESS","response":"All good.\n"}}
X"#;

fn work() -> Turn {
    Turn { about: "You are agy.".into(), ask: "do \"it\"".into(), changes: true, ..Turn::default() }
}

#[test]
fn antigravitys_report_becomes_events() {
    let mut f = Fixture::new(AGY);
    f.settings.model = Some("gemini-x".into());
    assert_eq!(f.antigravity(&work(), Some("c-0")), End { state: EndState::Done, text: "All good.".into() });
    let tool = |call: &str, name: &str, detail: &str| What::ToolStarted { call: call.into(), name: name.into(), detail: detail.into() };
    let want = [
        What::Text { text: "Look".into() },
        What::Text { text: "ing.".into() },
        What::Usage { prompt: 102, completion: 7, millis: 1500 },
        tool("2", "shell", "cat a.txt"),
        What::ToolOutput { call: "2".into(), text: "hello\n".into() },
        What::ToolEnded { call: "2".into(), ok: false },
        tool("3", "write file", "/b.txt"),
        What::ToolOutput { call: "3".into(), text: "no".into() },
        What::ToolEnded { call: "3".into(), ok: false },
        What::Text { text: "\n\nAll good.".into() },
    ];
    assert_eq!(*f.events.lock().unwrap(), want);
    assert_eq!(f.session.lock().unwrap().as_deref(), Some("c-1"));
    assert!(f.args("--conversation c-0") && f.args("--model gemini-x") && f.args("--sandbox"));
    // It reads one line for each message, so a line break in one must not end it.
    let input = f.file("input");
    assert!(input.starts_with(r#"{"event":"user""#) && input.lines().count() == 1 && input.contains(r#"do \"it\""#), "{input}");
}

#[test]
fn antigravity_gets_limits_that_fit_the_turn() {
    for changes in [true, false] {
        let f = Fixture::new(AGY);
        let folder = |name: &str| Some(PathBuf::from("/data").join(name));
        f.antigravity(&Turn { changes, skills: folder("skills"), new_skills: folder("new"), ..work() }, None);
        let args = f.file("args");
        assert!(!args.contains("--conversation") && !args.contains("dangerously"));
        let settings = args.lines().skip_while(|l| *l != "--settings").nth(1).unwrap();
        let settings: bobs_proto::json::Value = bobs_proto::json::from_str(settings).unwrap();
        assert_eq!((&settings["agentMode"], &settings["enableTerminalSandbox"]), (&"".into(), &true.into()));
        let has = |list: &str, rule: &str| settings["permissions"][list].as_array().unwrap().iter().any(|r| r == rule);
        let project = format!("write_file({})", f.top.canonicalize().unwrap().display());
        assert_eq!((has("allow", &project), has("deny", &project)), (changes, !changes));
        assert_eq!(has("allow", "write_file(/data/new)"), changes);
        assert!(has("deny", "write_file(/data/skills)") && has("deny", "command(sudo)") && !has("allow", "write_file(/)"));
        assert!(has("deny", &format!("read_file({}/.ssh)", std::env::home_dir().unwrap().display())));
        assert!(has("deny", "read_file(/data/key)"));
    }
}

/// It starts the hooks and servers that it finds in the last four by itself, not in its sandbox. The first goes to every agent.
const CLOSED: [&str; 5] = [".bobs", ".agents", ".agent", "_agents", "_agent"];

#[test]
fn antigravity_cant_write_where_it_would_run_things_from() {
    // Its sandbox can't close a folder that isn't there, so they all have to be there while it works.
    let f = Fixture::new(&format!("ls -d {} > seen\ntouch _agent/mine\n{AGY}", CLOSED.join(" ")));
    let top = f.top.canonicalize().unwrap();
    for folder in ["_agent", ".git/hooks", "sub/.git"] {
        fs::create_dir_all(top.join(folder)).unwrap();
    }
    // When it only looks, all of the project is closed.
    assert_eq!(f.antigravity(&Turn { changes: false, ..work() }, None).state, EndState::Done);
    assert_eq!(f.file("seen"), "_agent\n");

    assert_eq!(f.antigravity(&work(), None).state, EndState::Done);
    assert_eq!(f.file("seen").lines().count(), CLOSED.len(), "{}", f.file("seen"));
    let args = f.file("args");
    let settings = args.lines().skip_while(|l| *l != "--settings").nth(1).unwrap();
    let settings: bobs_proto::json::Value = bobs_proto::json::from_str(settings).unwrap();
    let deny = settings["permissions"]["deny"].as_array().unwrap();
    for closed in CLOSED.into_iter().chain([".git", "sub/.git"]) {
        let rule = format!("write_file({})", top.join(closed).display());
        assert!(deny.iter().any(|r| *r == *rule), "{closed} is open");
    }
    // Only what was made for it goes away again.
    let left: Vec<_> = CLOSED.into_iter().filter(|name| top.join(name).exists()).collect();
    assert!(left == ["_agent"] && top.join("_agent/mine").exists(), "{left:?}");

    // It could put a folder in the place of a link.
    fs::remove_file(top.join("seen")).unwrap();
    std::os::unix::fs::symlink("sub", top.join(".agents")).unwrap();
    let end = f.antigravity(&work(), None);
    assert!(end.state == EndState::Error && end.text.contains(".agents is a link"), "{end:?}");
    assert!(!top.join("seen").exists(), "it worked anyway");
    assert_eq!(f.antigravity(&Turn { changes: false, ..work() }, None).state, EndState::Done);
}

#[test]
fn antigravity_says_why_it_cant_work_among_very_many_repos() {
    let f = Fixture::new(AGY);
    let long = "a-folder-with-a-long-name".repeat(5);
    for n in 0..900 {
        fs::create_dir_all(f.top.join(format!("{long}/{n}/.git"))).unwrap();
    }
    let end = f.antigravity(&work(), None);
    assert!(end.state == EndState::Error && end.text.contains("too many git repos"), "{end:?}");
}

const REFUSED: &str = r#"cat <<'X'
{"event":"init","conversation_id":"c-1"}
{"event":"step_update","step_update":{"conversation_id":"c-1","step_index":1,"state":"DONE","step_type":"agent_response","text_delta":"I'll try."}}
{"event":"step_update","step_update":{"conversation_id":"c-1","step_index":2,"state":"ERROR","step_type":"tool","tool_name":"write_file"}}
{"event":"result","result":{"status":"SUCCESS","response":"I'll try.","denied_actions":[{"action":"write_file"}]}}
X"#;

#[test]
fn antigravity_goes_on_after_something_it_may_not_do() {
    let f = Fixture::new(&format!("if ! grep -q conversation args; then {REFUSED}\nexit; fi\n{AGY}"));
    assert_eq!(f.antigravity(&work(), None).text, "All good.");
    assert!(f.args("--conversation c-1") && f.file("input").contains("nobody can approve it"));
    // It doesn't go on for ever.
    let f = Fixture::new(&format!("echo x >> starts\n{REFUSED}"));
    let end = f.antigravity(&work(), None);
    assert!(end.state == EndState::Error && end.text.contains("write_file"), "{end:?}");
    assert_eq!(f.file("starts").lines().count(), 6);
}

#[test]
fn antigravitys_failures_say_why_and_a_lost_chat_starts_over() {
    let failed = |why: &str| format!(r#"echo '{{"event":"result","result":{{"status":"ERROR","response":"","error":"{why}"}}}}'; exit 1"#);
    let f = Fixture::new(&failed("quota reached"));
    assert_eq!(f.antigravity(&work(), Some("c-0")), End { state: EndState::Error, text: "quota reached".into() });
    let f = Fixture::new("echo 'please sign in' >&2; exit 1");
    assert!(f.antigravity(&work(), None).text.contains("please sign in"));
    let gone = failed(r#"conversation \"c-0\" not found"#);
    let f = Fixture::new(&format!("if grep -q conversation args; then {gone}; fi\n{AGY}"));
    assert_eq!(f.antigravity(&work(), Some("c-0")).text, "All good.");
    assert!(f.events.lock().unwrap().iter().any(|w| matches!(w, What::Note { text } if text.contains("starts over"))));
}

#[test]
fn stopping_antigravity_ends_commands_outside_its_group() {
    let begin = AGY.lines().skip(1).take(3).collect::<Vec<_>>().join("\n");
    let mut f =
        Fixture::new(&format!("setsid sh -c 'while sleep 0.05; do echo x >> tick; done' &\nsleep 0.3\ncat <<'X'\n{begin}\nX\nwait"));
    f.stop_at = Some("Look");
    let mark = format!("{}#1", f.top.display());
    assert_eq!(f.antigravity(&Turn { mark, ..work() }, None).state, EndState::Stopped);
    let size = || fs::metadata(f.top.join("tick")).map_or(0, |m| m.len());
    let before = size();
    assert!(before > 0, "it never began");
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(size(), before, "something is still running");
}

#[test]
fn agents_say_which_models_they_have() {
    let offer = |model: Option<&str>, name: &str, about: &str| ModelOffer {
        model: model.map(Into::into),
        name: name.into(),
        about: about.into(),
        ..ModelOffer::default()
    };
    let ask = |script: &str, kind: fn(Subscription) -> CardKind| {
        let f = Fixture::new(script);
        let found = models(&kind(f.settings.clone()), &f.top);
        (found, f.file("args").replace('\n', " "), f.file("input"))
    };
    let (found, _, input) = ask(
        r#"echo '{"type":"control_response","response":{"response":{"models":[{"value":"default","displayName":"Default","description":"Opus"},{"value":"haiku","displayName":"Haiku 5.5","description":"Fast"}]}}}'"#,
        CardKind::ClaudeCode,
    );
    assert_eq!(found.unwrap(), [offer(None, "Default", "Opus"), offer(Some("haiku"), "Haiku 5.5", "Fast")]);
    assert!(input.contains("initialize") && !input.contains("\"user\""), "asking must not start a turn");
    let (found, args, _) = ask(
        r#"echo '{"models":[{"slug":"gpt-a","display_name":"GPT A","description":"Big","visibility":"list"},{"slug":"x","visibility":"hide"}]}'"#,
        CardKind::Codex,
    );
    assert_eq!(found.unwrap()[1..], [offer(Some("gpt-a"), "GPT A", "Big")]);
    assert_eq!(args, "debug models ");
    let (found, args, _) = ask(r"printf 'Fetching...\ngem-high\tGem (High)\ngem-low\tGem (Low)\n'", CardKind::Antigravity);
    let found = found.unwrap();
    assert!(found[0].model.is_none() && args == "models ");
    assert_eq!(found[1..], [offer(Some("gem-high"), "Gem (High)", ""), offer(Some("gem-low"), "Gem (Low)", "")]);
    let (found, ..) = ask("echo 'please sign in' >&2; exit 1", CardKind::Antigravity);
    assert!(found.unwrap_err().contains("please sign in"));
}

#[test]
fn antigravity_cant_read_the_key_behind_a_link() {
    let f = Fixture::new(AGY);
    let (real, link) = (f.top.canonicalize().unwrap().join("real"), f.top.join("link"));
    fs::create_dir(&real).unwrap();
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let key = link.join("key");
    // The owner may save one while it works, so it counts before it's there.
    for there in [false, true] {
        if there {
            fs::write(&key, "k").unwrap();
        }
        Antigravity { settings: &f.settings, project: &f.top, key: &key, time: Duration::from_secs(20) }.run(&work(), None, &f, &f.stop);
        let args = f.file("args");
        for path in [&key, &real.join("key")] {
            assert!(args.contains(&format!("\"read_file({})\"", path.display())), "{there} {}", path.display());
        }
    }
}
