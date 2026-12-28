//! An agent that speaks the Agent Client Protocol, played by a shell script.

use bobs_agents::{Acp, End, Host, Turn, models};
use bobs_proto::{CardKind, EndState, Stop, What};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

/// It writes down every line that it gets. `prompt` is what it does with one, and can be replaced by the test.
const AGENT: &str = r#"#!/bin/bash
send() { printf '%s\n' "$1"; }
answer() { send "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":$1}"; }
fail() { send "{\"jsonrpc\":\"2.0\",\"id\":$id,\"error\":{\"code\":-32603,\"message\":\"Internal error\",\"data\":{\"details\":\"$1\"}}}"; }
update() { send "{\"jsonrpc\":\"2.0\",\"method\":\"session/update\",\"params\":{\"sessionId\":\"s-1\",\"update\":$1}}"; }
say() { update "{\"sessionUpdate\":\"agent_message_chunk\",\"content\":{\"type\":\"text\",\"text\":\"$1\"}}"; }
hear() { read -r line || exit 0; printf '%s\n' "$line" >> heard; [[ $line =~ \"id\":([0-9]+) ]] && id=${BASH_REMATCH[1]}; }
OPTIONS='[{"id":"m","category":"model","currentValue":"own:big","options":[{"value":"own:big","name":"Big"},{"value":"own:tiny","name":"Tiny","description":"Fast"},{"value":"a:same","name":"A"},{"value":"b/same","name":"B"},{"value":"c/fast","name":"C"}]},
  {"id":"how","category":"mode","currentValue":"ask","options":[{"value":"ask","name":"Ask"},{"value":"auto","name":"Auto"},{"value":"plan","name":"Plan"}]}]'
OPTIONS=${OPTIONS//$'\n'/}
prompt() { say 'All good.'; answer '{"stopReason":"end_turn"}'; }
SCRIPT
echo started >> starts
while hear; do
  case $line in
    *'"initialize"'*) answer '{"protocolVersion":1,"agentCapabilities":{"sessionCapabilities":{"resume":{}}}}' ;;
    *'"session/new"'*) echo "chatter"; answer "{\"sessionId\":\"s-1\",\"configOptions\":$OPTIONS}" ;;
    *'"session/resume"'*) resume ;;
    *'"session/set_config_option"'*) answer '{}' ;;
    *'"session/prompt"'*) prompt ;;
  esac
done
"#;
const RESUME: &str = "resume() { say 'played back'; answer \"{\\\"configOptions\\\":$OPTIONS}\"; }\n";

struct Fixture {
    top: PathBuf,
    settings: bobs_proto::Acp,
    events: Mutex<Vec<What>>,
    session: Mutex<Option<String>>,
    stop: Stop,
    stop_at: Option<&'static str>,
    time: Duration,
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
    fn new(script: &str) -> Self {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let top = std::env::temp_dir().join(format!("bobs-acp-{}-{}", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed)));
        fs::create_dir_all(&top).unwrap();
        let program = top.join("agent");
        fs::write(&program, AGENT.replace("SCRIPT", &(RESUME.to_string() + script))).unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        let command = vec![program.to_str().unwrap().into(), "acp".into()];
        let settings = bobs_proto::Acp { command, ..Default::default() };
        let (events, session, time) = (Mutex::default(), Mutex::default(), Duration::from_secs(20));
        Fixture { top, settings, events, session, stop: Stop::new(), stop_at: None, time }
    }

    fn run(&self, changes: bool, session: Option<&str>) -> End {
        let turn = Turn { about: "You are goose.".into(), ask: "do \"it\"\nnow".into(), changes, ..Turn::default() };
        Acp { settings: &self.settings, project: &self.top, time: self.time }.run(&turn, session, self, &self.stop)
    }

    /// The lines that it got with this in them.
    fn heard(&self, what: &str) -> Vec<String> {
        let all = fs::read_to_string(self.top.join("heard")).unwrap_or_default();
        all.lines().filter(|l| l.contains(what)).map(String::from).collect()
    }

    fn notes(&self) -> String {
        let events = self.events.lock().unwrap();
        events.iter().filter_map(|w| if let What::Note { text } = w { Some(text.as_str()) } else { None }).collect::<Vec<_>>().join("\n")
    }
}

fn done(text: &str) -> End {
    End { state: EndState::Done, text: text.into() }
}

#[test]
fn its_report_becomes_events() {
    let f = Fixture::new(
        r#"prompt() {
  update '{"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"hm"}}'
  say 'Look'; say 'ing.'
  update '{"sessionUpdate":"tool_call","toolCallId":"1","title":"terminal","kind":"execute","status":"pending","rawInput":{"command":"cat a.txt"}}'
  update '{"sessionUpdate":"tool_call_update","toolCallId":"1","status":"in_progress"}'
  update '{"sessionUpdate":"tool_call_update","toolCallId":"1","status":"failed","content":[{"type":"content","content":{"type":"text","text":"no such file"}}]}'
  update '{"sessionUpdate":"tool_call","toolCallId":"3","title":"bash","kind":"execute","status":"pending","rawInput":{"cwd":"/x"}}'
  update '{"sessionUpdate":"tool_call_update","toolCallId":"3","title":"ls","status":"completed","rawInput":{"command":"ls"}}'
  update '{"sessionUpdate":"tool_call","toolCallId":"2","title":"b.txt","kind":"edit","status":"completed"}'
  say 'All good.'
  answer '{"stopReason":"end_turn","usage":{"inputTokens":2,"cachedReadTokens":100,"outputTokens":7}}'
}"#,
    );
    assert_eq!(f.run(true, None), done("All good."));
    let text = |text: &str| What::Text { text: text.into() };
    let tool = |call: &str, name: &str, detail: &str| What::ToolStarted { call: call.into(), name: name.into(), detail: detail.into() };
    let want = [
        What::Thinking { text: "hm".into() },
        text("Look"),
        text("ing."),
        tool("1", "shell", "cat a.txt"),
        What::ToolOutput { call: "1".into(), text: "no such file".into() },
        What::ToolEnded { call: "1".into(), ok: false },
        tool("3", "shell", "ls"),
        What::ToolEnded { call: "3".into(), ok: true },
        tool("2", "edit", "b.txt"),
        What::ToolEnded { call: "2".into(), ok: true },
        text("\n\nAll good."),
        What::Usage { prompt: 102, completion: 7, millis: 0 },
    ];
    assert_eq!(*f.events.lock().unwrap(), want);
    assert_eq!(f.session.lock().unwrap().as_deref(), Some("s-1"));
    let asked = f.heard("session/prompt");
    assert!(asked[0].contains("You are goose.") && asked[0].contains(r#"do \"it\"\nnow"#), "{asked:?}");
}

#[test]
fn a_chat_goes_on_and_one_that_is_gone_starts_over() {
    let f = Fixture::new("");
    assert_eq!(f.run(true, Some("s-0")), done("All good."));
    assert!(f.heard("session/resume")[0].contains("\"s-0\"") && f.heard("session/new").is_empty());
    assert_eq!(f.events.lock().unwrap().len(), 1, "what's played back is no news");
    let f = Fixture::new("resume() { fail not_found; }");
    assert_eq!(f.run(true, Some("s-0")), done("All good."));
    assert!(f.notes().contains("agent no longer has the earlier part of this chat"));
    // Any other trouble doesn't cost the owner a chat.
    let f = Fixture::new("resume() { fail 'try again later'; }");
    let end = f.run(true, Some("s-0"));
    assert!(end.state == EndState::Error && end.text.contains("try again later") && f.heard("session/new").is_empty(), "{end:?}");
    // One that lost a turn when it was killed wants to know that it can go on without it.
    let f = Fixture::new(
        "prompt() { case $line in */discard*) touch known; answer '{}' ;; *) if [ -e known ]; then say ok; answer '{}'; \
         else fail 'a turn was lost. Send `/discard 5` here'; fi ;; esac; }",
    );
    assert_eq!(f.run(true, None), done("ok"));
    assert_eq!((f.heard("\"/discard 5\"").len(), f.heard("session/prompt").len()), (1, 3));
}

#[test]
fn it_gets_the_model_and_the_mode_that_fit() {
    let mut f = Fixture::new("");
    f.settings =
        bobs_proto::Acp { model: Some("tiny".into()), mode: Some("Auto".into()), look_mode: Some("plan".into()), ..f.settings.clone() };
    for (changes, mode) in [(true, "auto"), (false, "plan")] {
        let _ = fs::remove_file(f.top.join("heard"));
        assert_eq!(f.run(changes, None), done("All good."));
        let chosen = f.heard("set_config_option");
        assert!(chosen.len() == 2 && chosen[0].contains("\"own:tiny\"") && chosen[1].contains(&format!("\"{mode}\"")), "{chosen:?}");
    }
    // What can't be chosen for sure isn't guessed.
    for wrong in ["huge", "same"] {
        f.settings.model = Some(wrong.into());
        let end = f.run(true, None);
        assert!(end.state == EndState::Error && end.text.contains(&format!("no model called {wrong}")), "{end:?}");
        assert!(
            end.text.contains(if wrong == "same" { "It has: a:same, b/same, own:big" } else { "It has: own:big, own:tiny" }),
            "{end:?}"
        );
    }
    f.settings.model = Some("fast".into());
    assert_eq!(f.run(true, None), done("All good."));
    assert!(f.heard("\"c/fast\"").len() == 1);
    let offers = models(&CardKind::Acp(f.settings.clone()), &f.top).unwrap();
    let names: Vec<_> = offers.iter().map(|o| (o.model.as_deref(), o.name.as_str(), o.about.as_str())).collect();
    assert_eq!(
        names[..3],
        [(None, "Default", "what agent itself is set to"), (Some("own:big"), "Big", ""), (Some("own:tiny"), "Tiny", "Fast")]
    );
}

#[test]
fn nobody_approves_anything() {
    let ask = |choices: &str| {
        let f = Fixture::new(&format!(
            r#"prompt() {{
  mine=$id
  send '{{"jsonrpc":"2.0","id":99,"method":"session/request_permission","params":{{"sessionId":"s-1","toolCall":{{"title":"terminal","rawInput":{{"command":"rm -r x"}}}},"options":[{choices}]}}}}'
  hear; id=$mine
  say 'Without it, then.'; answer '{{}}'
}}"#
        ));
        assert_eq!(f.run(true, None), done("Without it, then."));
        assert!(f.notes().contains("(shell rm -r x)"));
        f.heard("\"outcome\"").concat()
    };
    let yes = r#"{"optionId":"ever","kind":"allow_always"},{"optionId":"yes","kind":"allow_once"}"#;
    assert!(ask(&format!(r#"{yes},{{"optionId":"no","kind":"reject_once"}}"#)).contains(r#""optionId":"no""#));
    // Some end the turn then, and that has to say why.
    let f = Fixture::new(
        r#"prompt() { mine=$id; send '{"id":99,"method":"session/request_permission","params":{"toolCall":{"title":"b.txt","kind":"edit"}}}'
  hear; id=$mine; answer '{"stopReason":"end_turn"}'; }"#,
    );
    assert!(f.run(true, None).text.ends_with("wasn't allowed to do something (edit b.txt)"));
    // It must not remember a no that the owner didn't give.
    assert!(ask(&format!(r#"{yes},{{"optionId":"never","kind":"reject_always"}}"#)).contains(r#""cancelled""#));
}

#[test]
fn failures_say_why() {
    let mut f = Fixture::new("prompt() { fail 'no credits'; }");
    let end = f.run(true, None);
    assert_eq!(end, End { state: EndState::Error, text: "agent: Internal error: no credits".into() });
    f.settings.command = vec!["/nowhere/goose".into()];
    assert!(f.run(true, None).text.contains("isn't there"));
    let f = Fixture::new("echo 'please sign in' >&2; exit 3");
    assert_eq!(f.run(true, None).text, "agent ended without an answer: please sign in");
    let f = Fixture::new("prompt() { answer '{\"stopReason\":\"refusal\"}'; }");
    assert!(f.run(true, None).text.contains("without an answer (refusal)"));
}

#[test]
fn stopping_tells_the_agent_first_and_ends_one_that_doesnt_listen() {
    // What does its work can be another program, so it has to hear about it.
    let mut f = Fixture::new("prompt() { say now; mine=$id; hear; id=$mine; answer '{\"stopReason\":\"cancelled\"}'; }");
    f.stop_at = Some("now");
    let start = Instant::now();
    assert_eq!(f.run(true, None).state, EndState::Stopped);
    assert!(start.elapsed() < Duration::from_secs(4) && f.heard("session/cancel").len() == 1);

    let mut f = Fixture::new("trap '' TERM\nprompt() { say now; while sleep 0.1; do echo x >> tick; done; }");
    f.stop_at = Some("now");
    assert_eq!(f.run(true, None).state, EndState::Stopped);
    let size = || fs::metadata(f.top.join("tick")).map_or(0, |m| m.len());
    let before = size();
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(size(), before, "something is still running");

    let mut f = Fixture::new("prompt() { hear; }");
    f.time = Duration::from_secs(1);
    assert!(f.run(true, None).text.contains("took too long") && f.heard("session/cancel").len() == 1);
}
