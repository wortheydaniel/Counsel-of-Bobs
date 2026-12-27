//! The loop with a model that follows a script. The tools are real and run in the real sandbox.

use bobs_agents::{End, Host, NativeLoop, Settings, Turn};
use bobs_models::{Answer, Ask, Content, Error, Function, Message, Model, Piece, Role, ToolCall};
use bobs_proto::{EndState, Stop, What, json};
use bobs_sandbox::{Rules, Sandbox};
use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

type Reply = Result<Answer, Error>;

/// Gives the next answer from the script, and keeps what it was asked.
struct Script {
    replies: Mutex<Vec<Reply>>,
    asked: Mutex<Vec<Vec<Message>>>,
    /// Bytes of text that make one token.
    token: usize,
}

impl Script {
    fn tokens(&self, messages: &[Message]) -> usize {
        messages.iter().map(|m| m.text().len()).sum::<usize>() / self.token
    }
}

impl Model for Script {
    fn answer(&self, ask: &Ask, stop: &Stop, piece: &mut dyn FnMut(Piece)) -> Reply {
        assert!(!stop.is_stopped(), "asked after it was stopped");
        for call in ask.messages.iter().flat_map(|m| &m.tool_calls) {
            let whole = json::from_str(&call.function.arguments).is_ok_and(|v: json::Value| v.is_object());
            assert!(whole, "some servers refuse every conversation with this in it: {}", call.function.arguments);
        }
        self.asked.lock().unwrap().push(ask.messages.to_vec());
        let mut replies = self.replies.lock().unwrap();
        assert!(!replies.is_empty(), "asked more often than the script expects");
        let mut reply = replies.remove(0);
        if let Ok(answer) = &mut reply {
            answer.prompt_tokens = self.tokens(ask.messages) as u64;
            piece(Piece::Text(&answer.text));
        }
        reply
    }
}

fn say(text: &str) -> Reply {
    Ok(Answer { text: text.into(), completion_tokens: 5, ..Answer::default() })
}

fn call(name: &str, arguments: json::Value) -> Reply {
    calls(&[(name, arguments.to_string())])
}

fn calls(all: &[(&str, String)]) -> Reply {
    let calls = all.iter().enumerate().map(|(i, (name, arguments))| ToolCall {
        id: format!("id{i}"),
        kind: "function".into(),
        function: Function { name: (*name).into(), arguments: arguments.clone() },
    });
    Ok(Answer { calls: calls.collect(), ..Answer::default() })
}

fn shell(command: &str) -> Reply {
    call("run_shell", json::json!({"command": command}))
}

fn turn(ask: &str) -> Turn {
    Turn { about: "You are qwen.".into(), ask: ask.into(), changes: true, ..Turn::default() }
}

type OnEvent = Box<dyn Fn(&What, &Stop) + Send + Sync>;

struct Fixture {
    top: PathBuf,
    model: Script,
    settings: Settings,
    events: Mutex<Vec<What>>,
    inbox: Mutex<Vec<String>>,
    saved: Mutex<Vec<Message>>,
    stop: Stop,
    on_event: OnEvent,
}

impl Host for Fixture {
    fn event(&self, what: What) {
        (self.on_event)(&what, &self.stop);
        self.events.lock().unwrap().push(what);
    }

    fn messages(&self) -> Vec<String> {
        std::mem::take(&mut self.inbox.lock().unwrap())
    }

    fn save(&self, conversation: &[Message]) {
        *self.saved.lock().unwrap() = conversation.to_vec();
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.top);
    }
}

impl Fixture {
    fn new(replies: Vec<Reply>) -> Self {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let top = std::env::temp_dir().join(format!("bobs-agents-{}-{}", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed)));
        fs::create_dir_all(top.join("project")).unwrap();
        Fixture {
            top,
            model: Script { replies: Mutex::new(replies), asked: Mutex::default(), token: 3 },
            settings: Settings { retry: Duration::from_millis(1), ..Settings::default() },
            events: Mutex::default(),
            inbox: Mutex::default(),
            saved: Mutex::default(),
            stop: Stop::new(),
            on_event: Box::new(|_, _| ()),
        }
    }

    fn run_on(&self, model: &dyn Model, ask: &str) -> End {
        let sandbox = Sandbox::new(&self.top.join("project"), &self.top.join("private"), Rules::default()).unwrap();
        let conversation = self.saved.lock().unwrap().clone();
        NativeLoop { model, sandbox: &sandbox, settings: self.settings }.run(&turn(ask), conversation, self, &self.stop)
    }

    fn run(&self, ask: &str) -> End {
        let end = self.run_on(&self.model, ask);
        if end.state != EndState::Stopped {
            assert!(self.model.replies.lock().unwrap().is_empty(), "the script wasn't finished: {end:?}");
        }
        end
    }

    fn file(&self, name: &str) -> PathBuf {
        self.top.join("project").join(name)
    }

    /// What the model got back from its tools.
    fn outputs(&self) -> Vec<String> {
        self.saved.lock().unwrap().iter().filter(|m| m.role == Role::Tool).map(|m| m.text().to_string()).collect()
    }

    fn has(&self, test: impl Fn(&What) -> bool) -> bool {
        self.events.lock().unwrap().iter().any(test)
    }
}

#[test]
fn does_the_work_and_reports() {
    let f = Fixture::new(vec![
        call("write_file", json::json!({"path": "src/a.txt", "content": "one\ntwo\nthree\n"})),
        call("edit_file", json::json!({"path": "src/a.txt", "old_text": "two", "new_text": "2"})),
        call("read_file", json::json!({"path": "src/a.txt", "first_line": 2, "lines": 1})),
        shell("cat src/a.txt; echo oops >&2; exit 4"),
        say("All done."),
    ]);
    assert_eq!(f.run("go"), End { state: EndState::Done, text: "All done.".into() });
    assert_eq!(fs::read_to_string(f.file("src/a.txt")).unwrap(), "one\n2\nthree\n");
    assert_eq!(f.outputs(), ["[wrote 14 bytes]", "[changed]", "2\n\n[lines 2 to 2 of 3]", "one\n2\nthree\noops\n[exit code 4]"]);
    assert!(f.has(|w| matches!(w, What::ToolOutput { text, .. } if text.contains("three"))));
    assert!(f.has(|w| matches!(w, What::ToolEnded { ok: false, .. })));
    assert!(f.has(|w| matches!(w, What::ToolStarted { name, detail, .. } if name == "write_file" && detail == "src/a.txt")));
}

#[test]
fn file_tools_stay_inside_the_project() {
    let f = Fixture::new(vec![
        call("read_file", json::json!({"path": "../secret"})),
        call("write_file", json::json!({"path": "../made", "content": "x"})),
        call("edit_file", json::json!({"path": "link", "old_text": "secret", "new_text": "x"})),
        say("ok"),
    ]);
    fs::write(f.top.join("secret"), "secret").unwrap();
    std::os::unix::fs::symlink(f.top.join("secret"), f.file("link")).unwrap();
    f.run("go");
    assert!(!f.top.join("made").exists());
    assert_eq!(fs::read_to_string(f.top.join("secret")).unwrap(), "secret");
    let outputs = f.outputs();
    assert!(outputs[1].contains("won't get it"), "{outputs:?}");
    assert!(outputs[0].contains("No such file") && outputs[2].contains("No such file"), "{outputs:?}");
}

#[test]
fn mistakes_go_back_to_the_model() {
    let f = Fixture::new(vec![
        calls(&[("run_shell", "{\"command\": \"ec".into()), ("run_shell", "{}".into()), ("fly", "{\"path\": \"x\"}".into())]),
        call("edit_file", json::json!({"path": "a", "old_text": "x", "new_text": "y"})),
        call("edit_file", json::json!({"path": "a", "old_text": "nope", "new_text": "y"})),
        call("write_file", json::json!({"path": "a"})),
        call("view_image", json::json!({"path": "a"})),
        call("read_file", json::json!({"path": "bin"})),
        say("ok"),
    ]);
    fs::write(f.file("a"), "x x").unwrap();
    fs::write(f.file("bin"), b"\0\x01").unwrap();
    f.run("go");
    let outputs = f.outputs();
    for (output, want) in outputs.iter().zip([
        "valid JSON",
        "missing",
        "no tool called fly",
        "2 times",
        "isn't in the file",
        "content is missing",
        "no tool called",
        "isn't a text file",
    ]) {
        assert!(output.contains(want), "{output} should say {want}");
    }
    assert_eq!((outputs.len(), fs::read_to_string(f.file("a")).unwrap().as_str()), (8, "x x"));
}

#[test]
fn a_conversation_with_a_cut_off_call_goes_on() {
    let f = Fixture::new(vec![say("ok")]);
    let half = ToolCall {
        id: "a".into(),
        kind: "function".into(),
        function: Function { name: "run_shell".into(), arguments: "{\"command\":\"cd /".into() },
    };
    *f.saved.lock().unwrap() = vec![Message::user("before"), Message::assistant("", vec![half]), Message::tool("a", "not valid")];
    assert_eq!(f.run("go").state, EndState::Done);
}

#[test]
fn calls_that_keep_getting_cut_off_end_the_run() {
    // Each one is a little different, so it doesn't look like the same thing again.
    let half = |i: usize| {
        let arguments = format!("{{\"path\":\"a\",\"content\":\"try {i}");
        calls(&[("write_file", arguments)]).map(|a| Answer { cut: true, ..a })
    };
    let f = Fixture::new((0..7).map(half).collect());
    let end = f.run("go");
    assert!(end.state == EndState::Error && end.text.contains("length limit"), "{end:?}");
    // A whole one in between shows that it gets somewhere.
    let f = Fixture::new((0..6).map(half).chain([shell("true")]).chain((6..12).map(half)).chain([say("ok")]).collect());
    assert_eq!(f.run("go").state, EndState::Done);
}

#[test]
fn only_cut_offs_in_a_row_count_and_the_model_hears_of_each() {
    let cut = |answer: Reply| answer.map(|a| Answer { cut: true, ..a });
    // Whole text in between counts as getting somewhere too, not only a whole call.
    let half = |i: usize| cut(calls(&[("write_file", format!("{{\"path\":\"a\",\"content\":\"try {i}"))]));
    let plan = say("Here is what I'll do:");
    let f = Fixture::new((0..6).map(half).chain([plan]).chain((6..12).map(half)).chain([say("ok")]).collect());
    assert_eq!(f.run("go").state, EndState::Done);
    // The call was whole, so its output doesn't say that something is missing.
    let f = Fixture::new(vec![cut(shell("echo hi")), shell("true"), say("ok")]);
    assert_eq!(f.run("go").state, EndState::Done);
    let asked = f.model.asked.lock().unwrap();
    let told = |messages: &[Message]| messages.iter().filter(|m| m.text().contains("cut off at the length limit")).count();
    assert_eq!(asked.iter().map(|m| told(m)).collect::<Vec<_>>(), [0, 1, 1]);
    let roles: Vec<_> = asked[1].iter().map(|m| m.role).collect();
    assert_eq!(roles, [Role::System, Role::User, Role::Assistant, Role::Tool, Role::User]);
}

#[test]
fn blocked_empty_and_unfinished_answers() {
    let f = Fixture::new(vec![say(""), say("Here is what I'll do:"), say("**BLOCKED:** which color?")]);
    assert_eq!(f.run("go").state, EndState::Blocked);
    let f = Fixture::new(vec![say("<think>BLOCKED: hm</think>\nFine.")]);
    assert_eq!(f.run("go"), End { state: EndState::Done, text: "Fine.".into() });
    let f = Fixture::new((0..5).map(|_| say(" ")).collect());
    assert_eq!(f.run("go").state, EndState::Error);
    let f = Fixture::new(vec![Ok(Answer { text: "half".into(), cut: true, ..Answer::default() }), say("whole")]);
    assert_eq!(f.run("go").text, "whole");
}

/// Writes the same thing for ever, until someone hangs up.
struct Stuck {
    says: fn(&str) -> Piece<'_>,
    /// How often it gets stuck before it answers.
    times: usize,
    asked: Mutex<Vec<Vec<Message>>>,
}

impl Model for Stuck {
    fn answer(&self, ask: &Ask, stop: &Stop, piece: &mut dyn FnMut(Piece)) -> Reply {
        let number = {
            let mut asked = self.asked.lock().unwrap();
            asked.push(ask.messages.to_vec());
            asked.len()
        };
        if number > self.times {
            return say("ok");
        }
        for _ in 0..100_000 {
            if stop.is_stopped() {
                return Err(Error::Stopped);
            }
            piece((self.says)("Wait, let me check that again. "));
        }
        panic!("nobody hung up");
    }
}

#[test]
fn a_model_that_repeats_itself_is_told_and_then_stopped() {
    let run = |f: &Fixture, says, times| {
        let model = Stuck { says, times, asked: Mutex::default() };
        let end = f.run_on(&model, "go");
        (end, model.asked.into_inner().unwrap())
    };
    for says in [|t| Piece::Text(t), |t| Piece::Thinking(t), |t| Piece::Call(t)] as [fn(&str) -> Piece<'_>; 3] {
        let f = Fixture::new(Vec::new());
        let (end, asked) = run(&f, says, 2);
        assert_eq!((end.state, asked.len()), (EndState::Done, 3));
        assert!(asked[1].last().unwrap().text().contains("repeating"), "{:?}", asked[1].last());
        assert!(f.has(|w| matches!(w, What::Note { text } if text.contains("repeating itself"))));
        let (end, asked) = run(&Fixture::new(Vec::new()), says, 100);
        assert!(end.state == EndState::Error && end.text.contains("repeating itself"), "{end:?}");
        assert_eq!(asked.len(), 3);
    }
}

#[test]
fn an_empty_or_cut_off_answer_is_no_way_out_of_a_loop() {
    struct Between(Reply, Stuck);
    impl Model for Between {
        fn answer(&self, ask: &Ask, stop: &Stop, piece: &mut dyn FnMut(Piece)) -> Reply {
            let number = self.1.asked.lock().unwrap().len();
            if number == 2 {
                self.1.asked.lock().unwrap().push(Vec::new());
                return self.0.as_ref().map(Answer::clone).map_err(|_| Error::Stopped);
            }
            self.1.answer(ask, stop, piece)
        }
    }
    let run = |between: Reply| {
        let model = Between(between, Stuck { says: |t| Piece::Thinking(t), times: 4, asked: Mutex::default() });
        let end = Fixture::new(Vec::new()).run_on(&model, "go");
        (end.state, model.1.asked.into_inner().unwrap().len())
    };
    let half = || Ok(Answer { text: "half".into(), cut: true, ..Answer::default() });
    assert_eq!(run(say("")), (EndState::Error, 4));
    assert_eq!(run(half()), (EndState::Error, 4));
    // A whole one shows that it gets somewhere.
    assert_eq!(run(shell("true")), (EndState::Done, 5));
    assert_eq!(run(say("I'll do this:")), (EndState::Done, 5));
}

#[test]
fn an_answer_that_got_far_too_long_isnt_asked_for_again() {
    let f = Fixture::new(vec![Err(Error::TooLong)]);
    let end = f.run("go");
    assert!(end.state == EndState::Error && end.text.contains("too long"), "{end:?}");
}

#[test]
fn a_card_with_a_limit_isnt_watched() {
    let rows = "0,0,0,0,0,0\n".repeat(1_000);
    let mut f = Fixture::new(vec![say(&rows)]);
    f.settings.max_tokens = Some(8_000);
    assert_eq!(f.run("go").state, EndState::Done);
    let f = Fixture::new(vec![say(&rows), say("ok")]);
    assert_eq!(f.run("go").text, "ok");
    assert!(!f.saved.lock().unwrap().iter().any(|m| m.text().contains("0,0,0")), "what was stopped isn't kept");
}

/// The same, but it takes its time.
struct Slow(Stuck);

impl Model for Slow {
    fn answer(&self, ask: &Ask, stop: &Stop, piece: &mut dyn FnMut(Piece)) -> Reply {
        self.0.answer(ask, stop, &mut |p| {
            std::thread::sleep(Duration::from_millis(1));
            piece(p);
        })
    }
}

#[test]
fn the_time_limit_and_the_owner_reach_into_an_answer() {
    let forever = || Stuck { says: |t| Piece::Text(t), times: 100, asked: Mutex::default() };
    // With a limit on its length, nobody watches what's in it.
    let mut f = Fixture::new(Vec::new());
    f.settings.max_tokens = Some(8_000);
    f.settings.run_time = Duration::from_millis(50);
    f.settings.long = Duration::ZERO;
    let end = f.run_on(&Slow(forever()), "go");
    assert!(end.state == EndState::Error && end.text.contains("time limit"), "{end:?}");
    let notes = |f: &Fixture| f.events.lock().unwrap().iter().filter(|w| matches!(w, What::Note { .. })).count();
    assert_eq!(notes(&f), 1, "the owner hears once that it takes long");

    let mut f = Fixture::new(Vec::new());
    f.settings.max_tokens = Some(8_000);
    f.on_event = Box::new(|_, stop| stop.stop());
    assert_eq!(f.run_on(&Slow(forever()), "go").state, EndState::Stopped);
}

/// Says nothing for this long, as a server does that thinks without telling, or only keeps the line open.
struct Silent(Duration, AtomicU32);

impl Model for Silent {
    fn answer(&self, _: &Ask, stop: &Stop, _: &mut dyn FnMut(Piece)) -> Reply {
        self.1.fetch_add(1, Ordering::Relaxed);
        if stop.wait(self.0) { Err(Error::Stopped) } else { Err(Error::Off("silent".into())) }
    }
}

#[test]
fn time_passes_while_the_server_is_silent_too() {
    let noted = |f: &Fixture| {
        f.events.lock().unwrap().iter().filter(|w| matches!(w, What::Note { text } if text.contains("this one answer"))).count()
    };
    let mut f = Fixture::new(Vec::new());
    (f.settings.long, f.settings.run_time) = (Duration::from_millis(50), Duration::from_millis(200));
    let start = Instant::now();
    let end = f.run_on(&Silent(Duration::from_secs(20), AtomicU32::new(0)), "go");
    assert!(end.state == EndState::Error && end.text.contains("time limit"), "{end:?}");
    assert!(start.elapsed() < Duration::from_secs(10), "{:?}", start.elapsed());
    assert_eq!(noted(&f), 1);
    // Asking again is still the same answer: there's one note, and no new time.
    let mut f = Fixture::new(Vec::new());
    (f.settings.long, f.settings.run_time) = (Duration::from_millis(300), Duration::from_millis(500));
    let slow = Silent(Duration::from_millis(200), AtomicU32::new(0));
    let end = f.run_on(&slow, "go");
    assert!(end.text.contains("time limit"), "{end:?}");
    assert_eq!((noted(&f), slow.1.into_inner()), (1, 3));
    // A run that's over in the meantime doesn't also say that you could stop it.
    let mut f = Fixture::new(Vec::new());
    (f.settings.long, f.settings.run_time) = (Duration::from_millis(50), Duration::from_millis(50));
    f.run_on(&Silent(Duration::from_secs(20), AtomicU32::new(0)), "go");
    assert_eq!(noted(&f), 0);
}

#[test]
fn an_answer_that_is_over_leaves_nothing_behind() {
    /// Doesn't look at whether it was stopped, and then breaks.
    struct Careless(usize);
    impl Model for Careless {
        fn answer(&self, _: &Ask, _: &Stop, piece: &mut dyn FnMut(Piece)) -> Reply {
            (0..self.0).for_each(|_| piece(Piece::Text("Wait, let me check that again. ")));
            assert!(self.0 > 0, "broken on purpose");
            Err(Error::CutOff("gone".into()))
        }
    }
    // What still arrives after a stop isn't shown: 8,000 bytes of each of the three answers are.
    let f = Fixture::new(Vec::new());
    assert!(f.run_on(&Careless(10_000), "go").text.contains("repeating itself"));
    let shown = f.events.lock().unwrap().iter().filter(|w| matches!(w, What::Text { .. })).count();
    assert!((3 * 250..3 * 300).contains(&shown), "{shown}");
    // The clock doesn't go on for two hours when the answer ends with a panic.
    let start = Instant::now();
    let run = std::panic::AssertUnwindSafe(|| f.run_on(&Careless(0), "go"));
    assert!(std::panic::catch_unwind(run).is_err());
    assert!(start.elapsed() < Duration::from_secs(60));
}

#[test]
fn a_broken_server_is_asked_again_but_not_for_ever() {
    let broken = || Err(Error::CutOff("gone".into()));
    let f = Fixture::new(vec![broken(), Err(Error::Busy("x".into())), say("ok")]);
    assert_eq!(f.run("go").state, EndState::Done);
    assert!(f.has(|w| matches!(w, What::Note { text } if text.contains("Asking again"))));
    let f = Fixture::new(vec![broken(), broken(), broken()]);
    assert_eq!(f.run("go").state, EndState::Error);
    let f = Fixture::new(vec![Err(Error::Refused("no such model".into()))]);
    assert!(f.run("go").text.contains("no such model"));
}

#[test]
fn stopping_ends_a_command_and_the_run_can_go_on_later() {
    let mut f = Fixture::new(vec![calls(&[
        ("run_shell", json::json!({"command": "echo started; sleep 30"}).to_string()),
        ("run_shell", json::json!({"command": "touch never"}).to_string()),
    ])]);
    f.on_event = Box::new(|what, stop| {
        if matches!(what, What::ToolOutput { .. }) {
            stop.stop();
        }
    });
    let start = Instant::now();
    assert_eq!(f.run("go").state, EndState::Stopped);
    assert!(start.elapsed() < Duration::from_secs(5));
    assert!(!f.file("never").exists());

    f.on_event = Box::new(|_, _| ());
    f.stop = Stop::new();
    *f.model.replies.lock().unwrap() = vec![say("back")];
    assert_eq!(f.run("carry on").state, EndState::Done);
    let asked = f.model.asked.lock().unwrap();
    let last = asked.last().unwrap();
    let roles: Vec<_> = last.iter().map(|m| m.role).collect();
    assert_eq!(roles, [Role::System, Role::User, Role::Assistant, Role::Tool, Role::Tool, Role::User]);
    assert!(last[4].text().contains("interrupted"));
}

#[test]
fn messages_reach_it_while_it_works() {
    let f = Fixture::new(vec![shell("echo hi"), say("Finished.")]);
    f.inbox.lock().unwrap().push("also this".into());
    assert_eq!(f.run("go").state, EndState::Done);
    let first = f.model.asked.lock().unwrap()[0].iter().map(|m| m.text().to_string()).collect::<Vec<_>>();
    assert_eq!(first[1..], ["go", "also this"]);
}

#[test]
fn a_message_during_the_last_answer_isnt_lost() {
    struct Late<'a>(&'a Fixture, Mutex<u32>);
    impl Host for Late<'_> {
        fn event(&self, what: What) {
            self.0.event(what);
        }
        fn messages(&self) -> Vec<String> {
            let mut asked = self.1.lock().unwrap();
            *asked += 1;
            if *asked == 2 { vec!["one more thing".into()] } else { Vec::new() } // the second time is after the answer
        }
        fn save(&self, conversation: &[Message]) {
            self.0.save(conversation);
        }
    }
    let f = Fixture::new(vec![say("Finished."), say("Did that too.")]);
    let sandbox = Sandbox::new(&f.top.join("project"), &f.top.join("private"), Rules::default()).unwrap();
    let agent = NativeLoop { model: &f.model, sandbox: &sandbox, settings: f.settings };
    let end = agent.run(&turn("go"), Vec::new(), &Late(&f, Mutex::new(0)), &f.stop);
    assert_eq!(end.text, "Did that too.");
    assert_eq!(f.model.asked.lock().unwrap()[1].last().unwrap().text(), "one more thing");
}

#[test]
fn a_long_run_fits_the_context_and_repeats_are_pointed_out() {
    // One byte to a token is what long numbers can cost, three times what we'd guess.
    // Without a limit, a quarter stays free for the answer, but no more than 32,000 tokens.
    for (token, context, limit, room) in [(3, 14_000, Some(2_000), 2_000), (1, 40_000, None, 10_000), (1, 160_000, None, 32_000)] {
        let mut replies: Vec<_> = (0..60).map(|_| shell("seq 1 3000")).collect();
        replies.push(say("ok"));
        let mut f = Fixture::new(replies);
        f.model.token = token;
        f.settings.context = context;
        f.settings.max_tokens = limit;
        assert_eq!(f.run("the task").state, EndState::Done);
        let asked = f.model.asked.lock().unwrap();
        let most = asked.iter().map(|m| f.model.tokens(m)).max().unwrap() as u64;
        assert!(most <= context - room, "{most} tokens in {context}");
        assert!(most > context / 3, "it threw away far too much: {most} in {context}");
        assert!(asked.iter().all(|m| m.iter().any(|m| m.text() == "the task")), "it must never forget what it's doing");
        assert!(asked.iter().flatten().any(|m| m.text().contains("exactly this 4 times")));
    }
}

/// A model whose server says how much context it has, but only once it's been asked something, as LM Studio does.
struct Loaded<'a> {
    script: &'a Script,
    /// What it's loaded with, after that many answers.
    with: fn(usize) -> Option<u64>,
}

impl Model for Loaded<'_> {
    fn context(&self) -> Option<u64> {
        (self.with)(self.script.asked.lock().unwrap().len())
    }

    fn answer(&self, ask: &Ask, stop: &Stop, piece: &mut dyn FnMut(Piece)) -> Reply {
        if let (Some(limit), Some(context)) = (ask.max_tokens, self.context()) {
            assert!(limit <= context / 2, "an answer of {limit} in {context}");
        }
        self.script.answer(ask, stop, piece)
    }
}

#[test]
fn what_the_server_loaded_counts_more_than_the_card() {
    // What the card says, its limit, what the server says after that many answers, and how long the longest question must get at least.
    type Case = (u64, Option<u64>, fn(usize) -> Option<u64>, u64);
    let cases: [Case; 7] = [
        (160_000, None, |n| (n > 0).then_some(40_000), 13_000), // the card is out of date
        (16_000, None, |n| (n > 0).then_some(40_000), 13_000),  // and the other way round
        (40_000, None, |_| None, 13_000),                       // it never says
        (160_000, None, |n| Some(if n < 30 { 80_000 } else { 40_000 }), 26_000), // loaded with less on the way
        (160_000, None, |n| Some(if n < 30 { 40_000 } else { 80_000 }), 31_000), // and with more
        (160_000, None, |n| (n < 30).then_some(40_000), 13_000), // unloaded on the way
        (160_000, Some(80_000), |n| (n > 0).then_some(40_000), 9_000), // the limit was for more context
    ];
    for (i, (card, limit, with, least)) in cases.into_iter().enumerate() {
        let mut replies: Vec<_> = (0..60).map(|n| shell(&format!("seq {n} 3000"))).collect();
        replies.push(say("ok"));
        let mut f = Fixture::new(replies);
        f.model.token = 1;
        (f.settings.context, f.settings.max_tokens) = (card, limit);
        assert_eq!(f.run_on(&Loaded { script: &f.model, with }, "the task").state, EndState::Done, "case {i}");
        let asked: Vec<_> = f.model.asked.lock().unwrap().iter().map(|m| f.model.tokens(m) as u64).collect();
        let mut context = card;
        for (n, tokens) in asked.iter().enumerate() {
            context = with(n).unwrap_or(context);
            let room = limit.map_or((context / 4).min(32_000), |most| most.min(context / 2));
            assert!(*tokens <= context - room, "case {i}, question {n}: {tokens} tokens in {context}");
        }
        assert!(*asked.iter().max().unwrap() >= least, "case {i}: it threw away far too much: {asked:?}");
    }
}

#[test]
fn an_answer_that_fills_the_context_does_not_cost_the_task() {
    // Without a limit, an answer goes on until the server has no more room.
    for lines in [500, 1_500, 2_700] {
        let long: String = (0..lines).map(|i| format!("Row {i:>5}: one part of a long report.\n")).collect();
        let cut = || Ok(Answer { text: long.clone(), cut: true, ..Answer::default() });
        let f = Fixture::new(vec![shell("seq 1 3000"), cut(), cut(), say("ok")]);
        assert_eq!(f.run("the task").state, EndState::Done);
        let asked = f.model.asked.lock().unwrap();
        for messages in asked.iter() {
            assert!(messages.iter().any(|m| m.text() == "the task"), "{lines} lines: it forgot what it's doing");
            assert!(f.model.tokens(messages) < 32_768 * 3 / 4, "{lines} lines: no room for an answer");
        }
        let end = &long[long.len() - 1_000..];
        assert!(
            asked[3].iter().any(|m| m.role == Role::Assistant && m.text().ends_with(end)),
            "{lines} lines: it can't carry on from there"
        );
    }
}

#[test]
fn only_the_owner_starts_a_new_task() {
    // What bobs says in between, and images, come as messages from the owner too, because servers know nothing else.
    let long = |i: usize| shell(&format!("echo {i}; : {}", "y".repeat(2_500)));
    let half = || Ok(Answer { text: "half".into(), cut: true, ..Answer::default() });
    let image = call("view_image", json::json!({"path": "a.png"}));
    let between = [say(""), half(), say("I'll do this:"), image].into_iter().enumerate();
    let mut replies: Vec<_> = between.flat_map(|(n, reply)| [reply].into_iter().chain((0..10).map(move |i| long(n * 10 + i)))).collect();
    replies.push(say("ok"));
    let mut f = Fixture::new(replies);
    (f.settings.context, f.settings.vision) = (16_000, true);
    fs::write(f.file("a.png"), b"\x89PNG\r\n\x1a\nrest").unwrap();
    let end = f.run_on(&f.model, "the task");
    assert_eq!(end, End { state: EndState::Done, text: "ok".into() });
    assert!(f.model.asked.lock().unwrap().iter().all(|m| m.iter().any(|m| m.text() == "the task")), "it forgot what it's doing");
}

#[test]
fn a_file_almost_as_long_as_the_context_can_be_written() {
    let content: String = (0..2_000).map(|i| format!("Row {i:>5}: one part of a long file.\n")).collect();
    let f = Fixture::new(vec![call("write_file", json::json!({"path": "a.txt", "content": content})), shell("wc -l a.txt"), say("ok")]);
    assert_eq!(f.run_on(&f.model, "the task"), End { state: EndState::Done, text: "ok".into() });
    assert_eq!(fs::read_to_string(f.file("a.txt")).unwrap(), content);
    let asked = f.model.asked.lock().unwrap();
    assert_eq!(asked[1].iter().map(|m| m.role).collect::<Vec<_>>(), [Role::System, Role::User, Role::Assistant, Role::Tool]);
    let given = &asked[1][2].tool_calls[0].function.arguments;
    assert!(given.contains("a.txt") && given.contains("left out") && given.len() < 1_000, "{given}");
}

#[test]
fn a_conversation_the_server_finds_too_long_is_shortened() {
    let too_long = || Err(Error::Refused("maximum context length is 9000 tokens".into()));
    let mut replies: Vec<_> = (0..12).map(|_| shell("seq 1 3000")).collect();
    replies.extend([too_long(), say("ok")]);
    let f = Fixture::new(replies);
    assert_eq!(f.run("the task").state, EndState::Done);
    let asked = f.model.asked.lock().unwrap();
    let sizes: Vec<_> = asked.iter().rev().take(2).map(|m| f.model.tokens(m)).collect();
    assert!(sizes[0] < sizes[1] * 2 / 3, "{sizes:?}");
    assert!(asked.last().unwrap().iter().any(|m| m.text() == "the task"));
    let f = Fixture::new(vec![too_long()]);
    assert_eq!(f.run("nothing to drop").state, EndState::Error);
}

#[test]
fn an_image_is_seen_once_and_never_saved() {
    let mut f = Fixture::new(vec![call("view_image", json::json!({"path": "a.png"})), shell("true"), say("a cat")]);
    f.settings.vision = true;
    fs::write(f.file("a.png"), b"\x89PNG\r\n\x1a\nrest").unwrap();
    f.run("look");
    let images = |m: &Vec<Message>| m.iter().filter(|m| matches!(m.content, Content::Parts(_))).count();
    assert_eq!(f.model.asked.lock().unwrap().iter().map(images).collect::<Vec<_>>(), [0, 1, 0]);
    assert_eq!(images(&f.saved.lock().unwrap()), 0);
}

/// A turn that only has to talk, as the guide's has: no tools, and nothing it may change.
fn talking(ask: &str) -> Turn {
    Turn { about: "You are the guide.".into(), ask: ask.into(), talks: true, ..Turn::default() }
}

/// Runs a turn like the guide's, and says what the model got each time it was asked.
fn talk_on(replies: Vec<Reply>) -> (Fixture, End, Vec<String>) {
    let f = Fixture::new(replies);
    let sandbox = Sandbox::new(&f.top.join("project"), &f.top.join("private"), Rules { frozen: true, ..Rules::default() }).unwrap();
    let end = NativeLoop { model: &f.model, sandbox: &sandbox, settings: f.settings }.run(&talking("go"), Vec::new(), &f, &f.stop);
    let asked = f.model.asked.lock().unwrap().iter().map(|m| m.last().unwrap().text().to_string()).collect();
    (f, end, asked)
}

#[test]
fn a_model_without_tools_never_gets_to_run_one() {
    let (f, end, asked) = talk_on(vec![shell("cat a.txt"), say("I can't read it.")]);
    fs::write(f.file("a.txt"), "secret").unwrap();
    assert_eq!(end, End { state: EndState::Done, text: "I can't read it.".into() });
    assert!(f.outputs().is_empty(), "nothing may run: {:?}", f.outputs());
    assert!(!f.has(|w| matches!(w, What::ToolStarted { .. })));
    assert_eq!(asked.len(), 2);
    assert!(asked[1].contains("no tools"), "{}", asked[1]);
}

#[test]
fn a_model_without_tools_isnt_told_to_use_one() {
    // An answer that was empty, and one that was cut off at the length limit.
    let (_, end, asked) = talk_on(vec![say(""), say("ok")]);
    assert_eq!(end.text, "ok");
    assert!(!asked[1].contains("tool"), "{}", asked[1]);
    let cut = || Ok(Answer { text: "half".into(), cut: true, ..Answer::default() });
    let (_, end, asked) = talk_on(vec![cut(), say("ok")]);
    assert_eq!(end.text, "ok");
    assert!(!asked[1].contains("tool") && !asked[1].contains("files"), "{}", asked[1]);
}

#[test]
fn everyone_is_told_to_take_care_but_only_who_works_gets_the_rules_for_it() {
    let told = |f: &Fixture| f.model.asked.lock().unwrap()[0][0].text().to_string();
    let works = Fixture::new(vec![say("done")]);
    works.run("go");
    let (talks, ..) = talk_on(vec![say("ok")]);
    for (text, rules) in [(told(&works), true), (told(&talks), false)] {
        assert!(text.contains("Never invent facts") && text.contains("spend money"), "{text}");
        assert_eq!(text.contains("BLOCKED:"), rules, "{text}");
    }
}
