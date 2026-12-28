//! The whole program: the real `bobs`, its daemon and the sandbox, with a pretend model server.

use bobs_http::{Limits, Request, Responder, Server};
use bobs_proto::json::{self, Value, json};
use std::fs;
use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

struct Fixture {
    top: PathBuf,
    _server: Server,
}

impl Fixture {
    /// `answer` gets the text of the last message, and what it returns is streamed.
    fn new(answer: impl Fn(&str, Responder) + Send + Sync + 'static) -> Self {
        Self::with(move |_, last, to| answer(last, to))
    }

    /// This one also gets the instructions.
    fn with(answer: impl Fn(&str, &str, Responder) + Send + Sync + 'static) -> Self {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let top = std::env::temp_dir().join(format!("bobs-system-{}-{}", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed)));
        fs::create_dir_all(top.join("shop/src")).unwrap();
        let server = Server::start("127.0.0.1:0".parse().unwrap(), Limits::default(), move |r: Request, to| {
            if r.method == "GET" {
                return to.send(200, "application/json", br#"{"data":[{"id":"pretend","max_model_len":32000}]}"#).unwrap();
            }
            let body: Value = json::from_slice(&r.body).unwrap();
            let messages = body["messages"].as_array().unwrap();
            let text = |m: &Value| m["content"].as_str().unwrap().to_string();
            answer(&text(&messages[0]), &text(messages.last().unwrap()), to);
        });
        let server = server.unwrap();
        let f = Fixture { top, _server: server };
        let url = format!("http://{}/v1", f._server.address());
        f.ok(&["card", "add", &url, "qwen"]);
        f.ok(&["project", "add", "."]);
        f
    }

    fn command(&self, arguments: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_bobs"));
        c.args(arguments).env("BOBS_HOME", self.top.join("home")).current_dir(self.top.join("shop"));
        c
    }

    fn run(&self, arguments: &[&str]) -> Output {
        self.command(arguments).output().unwrap()
    }

    fn ok(&self, arguments: &[&str]) -> String {
        let done = self.run(arguments);
        assert!(done.status.success(), "{arguments:?}: {done:?}");
        String::from_utf8(done.stdout).unwrap()
    }

    fn fails(&self, arguments: &[&str]) -> String {
        let done = self.run(arguments);
        assert!(!done.status.success(), "{arguments:?} should fail: {done:?}");
        String::from_utf8(done.stderr).unwrap() + &String::from_utf8(done.stdout).unwrap()
    }

    fn wait_until_idle(&self) {
        self.wait(true);
    }

    fn wait(&self, idle: bool) {
        let end = Instant::now() + Duration::from_secs(5);
        while self.ok(&["status"]).contains("nothing") != idle {
            assert!(Instant::now() < end, "it never {}", if idle { "finished" } else { "started" });
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.run(&["shutdown"]);
        // Approved skills are locked.
        let _ = Command::new("chmod").args(["-R", "u+w"]).arg(&self.top).output();
        let _ = fs::remove_dir_all(&self.top);
    }
}

fn stream(to: Responder, deltas: &[Value]) {
    let mut to = to.stream(200, "text/event-stream").unwrap();
    for delta in deltas {
        let _ = to.write(format!("data: {}\n\n", json!({"choices": [{"delta": delta}]})).as_bytes());
    }
    let _ = to.write(b"data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n");
    let _ = to.finish();
}

fn say(to: Responder, text: &str) {
    stream(to, &[json!({"content": text})]);
}

fn shell(to: Responder, command: &str) {
    let arguments = json!({"command": command}).to_string();
    stream(to, &[json!({"tool_calls": [{"index": 0, "id": "a", "function": {"name": "run_shell", "arguments": arguments}}]})]);
}

#[test]
fn a_card_changes_the_project_and_nothing_else() {
    let f = Fixture::new(|last, to| match last {
        "go" => shell(to, "echo made > src/new; echo bad > ../outside; echo ran"),
        output if output.contains("ran") => say(to, "All \x1b[31mdone."),
        other => say(to, &format!("got {other}")),
    });
    let shown = f.ok(&["send", "qwen", "go"]);
    assert!(shown.contains("* run_shell: echo made") && shown.contains("\nran\n"), "{shown}");
    assert!(shown.ends_with("All [31mdone.\n"), "control codes must not reach the terminal: {shown:?}");
    assert_eq!(fs::read_to_string(f.top.join("shop/src/new")).unwrap(), "made\n");
    assert!(!f.top.join("outside").exists());
    assert!(f.ok(&["watch", "--run", "1"]).contains("> qwen (run 1): go"));
    assert!(f.ok(&["send", "qwen", "more"]).contains("got more"));
    assert!(f.fails(&["watch", "--run", "9"]).contains("no such run"));
}

#[test]
fn output_shows_up_while_the_command_still_runs() {
    let f = Fixture::new(|last, to| if last == "go" { shell(to, "echo early; sleep 3; echo late") } else { say(to, "ok") });
    let mut child = f.command(&["send", "qwen", "go"]).stdout(Stdio::piped()).spawn().unwrap();
    let start = Instant::now();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines().map(Result::unwrap);
    assert!(lines.any(|l| l == "early"));
    assert!(start.elapsed() < Duration::from_secs(2), "it wasn't live");
    assert!(lines.any(|l| l == "late"));
    assert!(child.wait().unwrap().success());
}

#[test]
fn work_goes_on_without_a_watcher_and_can_be_stopped() {
    let f = Fixture::new(|last, to| match last {
        "short" => shell(to, "sleep 0.5; touch src/finished"),
        "long" => shell(to, "echo begun; sleep 30; touch src/never"),
        _ => say(to, "ok"),
    });
    let mut child = f.command(&["send", "qwen", "short"]).stdout(Stdio::piped()).spawn().unwrap();
    assert!(BufReader::new(child.stdout.take().unwrap()).lines().any(|l| l.unwrap().contains("run_shell")));
    child.kill().unwrap();
    child.wait().unwrap();
    f.wait_until_idle();
    assert!(f.top.join("shop/src/finished").exists());

    f.ok(&["send", "--detach", "qwen", "long"]);
    assert!(f.ok(&["status"]).contains("qwen is working"));
    let start = Instant::now();
    f.ok(&["stop"]);
    f.wait_until_idle();
    assert!(start.elapsed() < Duration::from_secs(3));
    assert!(f.fails(&["watch", "--run", "2"]).contains("Stopped."));
    assert!(!f.top.join("shop/src/never").exists());
}

#[test]
fn a_message_reaches_a_card_that_is_working() {
    let f = Fixture::new(|last, to| match last {
        "go" => shell(to, "sleep 1"),
        "and this" => say(to, "saw it"),
        _ => say(to, "missed it"),
    });
    f.ok(&["send", "--detach", "qwen", "go"]);
    let shown = f.ok(&["send", "qwen", "and", "this"]);
    assert!(shown.contains("saw it"), "{shown}");
    assert!(f.fails(&["watch", "--run", "2"]).contains("no such run"), "it should have joined the first run");
}

#[test]
fn a_killed_daemon_loses_nothing_that_was_stored() {
    let f = Fixture::new(|last, to| match last {
        "go" => shell(to, "echo begun; sleep 30; touch src/never"),
        last => say(to, &format!("got {last}")),
    });
    let mut child = f.command(&["send", "qwen", "go"]).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    assert!(BufReader::new(child.stdout.take().unwrap()).lines().any(|l| l.unwrap() == "begun"));
    let daemon = daemon_of(&f);
    assert!(Command::new("kill").args(["-9", &daemon.to_string()]).status().unwrap().success());
    assert!(!child.wait().unwrap().success());
    assert!(f.ok(&["send", "qwen", "back"]).contains("got back"));
    let shown = f.fails(&["watch", "--run", "1"]);
    assert!(shown.contains("begun") && shown.contains("closed while this was running"), "{shown}");
}

/// The process that has this test's daemon log open as its output.
fn daemon_of(f: &Fixture) -> u32 {
    let log = f.top.join("home/data/daemon.log").canonicalize().unwrap();
    let all = fs::read_dir("/proc").unwrap().flatten().filter_map(|p| p.file_name().to_str()?.parse::<u32>().ok());
    let mut ours = all.filter(|p| fs::read_link(format!("/proc/{p}/fd/2")).is_ok_and(|l| l == log));
    ours.next().expect("the daemon isn't there")
}

/// A second card on the same pretend server.
fn add_bob(f: &Fixture) {
    f.ok(&["card", "add", &format!("http://{}/v1", f._server.address()), "bob"]);
}

/// A model server on one of the ports bobs looks at, so the guide can offer a new card on it. It offers a model that
/// no other test asks for, as every test on the board sees every server that answers.
fn on_a_port() -> (Server, String) {
    for port in bobs_engine::PORTS {
        let address = format!("127.0.0.1:{port}");
        let answer = br#"{"data":[{"id":"spare","max_model_len":32000},{"id":"spare-nc"}]}"#;
        let started = Server::start(address.parse().unwrap(), Limits::default(), move |_, to| {
            drop(to.send(200, "application/json", answer));
        });
        if let Ok(server) = started {
            return (server, format!("http://{address}/v1"));
        }
    }
    panic!("every port bobs looks at is in use");
}

#[test]
fn a_card_is_switched_off_in_one_project_and_on_again() {
    let f = Fixture::new(|_, to| say(to, "ok"));
    add_bob(&f);
    assert_eq!(f.ok(&["card", "off", "bob"]), "switched off in shop\n");
    assert!(f.ok(&["roles"]).contains("bob  worker  priority 10  (off)"));
    assert!(f.fails(&["send", "bob", "hi"]).contains("bob is switched off"));
    assert_eq!(f.ok(&["card", "on", "bob", "--project", "shop"]), "switched on in shop\n");
    assert!(f.ok(&["send", "bob", "hi"]).contains("ok"));
    assert!(f.fails(&["card", "off", "nobody"]).contains("there's no card called nobody"));
    assert!(f.fails(&["card", "off"]).contains("give one card"));
}

#[test]
fn everyone_answers_at_once_and_only_the_lead_changes_things() {
    let f = Fixture::with(|about, last, to| {
        let lead = about.contains("You are qwen,");
        match last {
            "hi all" => {
                std::thread::sleep(Duration::from_millis(700));
                say(to, if lead { "I lead." } else { "PASS" });
            }
            // Both try to write. Only the lead's sandbox lets it.
            last if last.ends_with("make it") => shell(to, &format!("echo x > src/{}", if lead { "lead" } else { "other" })),
            last if last.contains("Read-only") => say(to, "could not"),
            _ => say(to, "did it"),
        }
    });
    add_bob(&f);
    assert_eq!(f.ok(&["roles"]), "qwen  lead  priority 10\nbob  worker  priority 10\n");
    let start = Instant::now();
    let shown = f.ok(&["send", "everyone", "hi all"]);
    assert!(start.elapsed() < Duration::from_millis(1300), "they took turns");
    assert!(shown.contains("qwen:\nI lead.") && shown.contains("bob:\nPASS"), "{shown}");
    let shown = f.ok(&["send", "everyone", "make it"]);
    assert!(shown.contains("qwen:\ndid it") && shown.contains("bob:\ncould not"), "{shown}");
    assert!(f.top.join("shop/src/lead").exists() && !f.top.join("shop/src/other").exists());

    f.ok(&["role", "bob", "lead,reviewer", "--priority", "7"]);
    assert_eq!(f.ok(&["roles"]), "qwen  worker  priority 10\nbob  lead, reviewer  priority 7\n");
    assert!(f.fails(&["role", "bob", "boss"]).contains("isn't a role"));
}

/// The lead hands out work: roles and priorities decide who gets it, only a worker may change files, and a card that
/// fails is replaced by the next.
#[test]
fn the_lead_hands_work_to_the_best_free_card() {
    let f = Fixture::with(|about, last, to| {
        let me = about.split_once("You are ").unwrap().1.split_once(',').unwrap().0;
        match (me, last) {
            ("qwen", "build it") => {
                let team = about.split_once("You can hand work").unwrap().1;
                assert!(team.find("- cheap: worker, reviewer; priority 5").unwrap() < team.find("- bob: worker; priority 20").unwrap());
                say(to, "I'll share this.\n\nHAND worker: write made\nHAND reviewer: try to write bad\nHAND researcher: dig");
            }
            ("qwen", last) if last.contains("what your team reports") => {
                let all = ["## cheap\n\nmade by cheap", "## cheap\n\nI can only look", "Nobody else here has the role researcher"];
                say(to, if all.iter().all(|t| last.contains(t)) { "All parts are in." } else { last });
            }
            ("qwen", "again") => say(to, "HAND worker: write second"),
            (_, "write made") => shell(to, "echo x > src/made"),
            (_, "try to write bad") => shell(to, "echo x > src/bad"),
            (_, last) if last.contains("Read-only") => say(to, "I can only look"),
            (who, _) => say(to, &format!("made by {who}")),
        }
    });
    add_bob(&f);
    f.ok(&["card", "add", &format!("http://{}/v1", f._server.address()), "cheap"]);
    f.ok(&["role", "cheap", "worker,reviewer", "--priority", "5"]);
    f.ok(&["role", "bob", "worker", "--priority", "20"]);
    let shown = f.ok(&["send", "qwen", "build it"]);
    assert!(shown.contains("cheap does this as worker (priority 5)") && shown.contains("All parts are in."), "{shown}");
    assert!(f.top.join("shop/src/made").exists() && !f.top.join("shop/src/bad").exists());

    // Its server is gone, so the next one by priority gets the work.
    f.ok(&["card", "remove", "cheap"]);
    let cards = f.top.join("home/config/cards.json");
    f.ok(&["shutdown"]);
    let mut all: Value = json::from_slice(&fs::read(&cards).unwrap()).unwrap();
    let mut gone = all[1].clone();
    (gone["name"], gone["url"]) = (json!("gone"), json!("http://127.0.0.1:9/v1"));
    all.as_array_mut().unwrap().push(gone);
    fs::write(&cards, json::to_vec(&all).unwrap()).unwrap();
    f.ok(&["role", "gone", "worker", "--priority", "1"]);
    let shown = f.ok(&["send", "qwen", "again"]);
    assert!(shown.contains("gone failed") && shown.contains("bob does this as worker (priority 20)"), "{shown}");
}

#[test]
fn nobody_reviews_their_own_work_if_there_is_someone_else() {
    let f = Fixture::with(|about, last, to| match last {
        "go" => say(to, "HAND worker: work"),
        last if last.contains("worked") => say(to, "HAND reviewer: review"),
        last if last.contains("## ") => say(to, "All done."),
        "work" => say(to, "worked"),
        _ => say(to, if about.contains("asks you to do this as reviewer") { "checked" } else { "wrong role" }),
    });
    add_bob(&f);
    f.ok(&["card", "add", &format!("http://{}/v1", f._server.address()), "carol"]);
    f.ok(&["role", "bob", "worker,reviewer", "--priority", "1"]);
    f.ok(&["role", "carol", "worker,reviewer", "--priority", "9"]);
    let shown = f.ok(&["send", "qwen", "go"]);
    for want in ["bob does this as worker", "carol does this as reviewer", "carol to qwen: checked", "All done."] {
        assert!(shown.contains(want), "{want}: {shown}");
    }
}

#[test]
fn stopping_the_lead_stops_its_helpers() {
    let f = Fixture::with(|_, last, to| match last {
        "go" => say(to, "HAND worker: slow"),
        "slow" => shell(to, "echo begun; sleep 30"),
        _ => say(to, "ok"),
    });
    add_bob(&f);
    f.ok(&["send", "--detach", "qwen", "go"]);
    let end = Instant::now() + Duration::from_secs(5);
    while !f.ok(&["status"]).contains("bob") {
        assert!(Instant::now() < end, "bob never started");
        std::thread::sleep(Duration::from_millis(10));
    }
    f.ok(&["stop", "qwen"]);
    f.wait_until_idle();
}

#[test]
fn a_card_knows_what_everyone_said_but_hears_it_once() {
    let f = Fixture::new(|last, to| match last {
        "the color is teal" => say(to, "Noted."),
        // The question itself comes after the background.
        last => say(
            to,
            &format!(
                "teal={} noted={} asked={}",
                last.contains("your owner: the color is teal"),
                last.contains("Noted."),
                last.ends_with("what color?")
            ),
        ),
    });
    f.ok(&["send", "everyone", "the color is teal"]);
    assert!(f.ok(&["send", "qwen", "what color?"]).contains("teal=true noted=true asked=true"));
    assert!(f.ok(&["send", "qwen", "what color?"]).contains("teal=false noted=false asked=true"));
}

#[test]
fn while_one_card_changes_the_project_another_can_look() {
    let f = Fixture::with(|about, last, to| match last {
        "long" => shell(to, "echo begun; sleep 30"),
        "look" if about.contains("not change anything") => shell(to, "echo x > src/bad; ls"),
        "write" => shell(to, "echo x > src/good"),
        last => say(to, if last.contains("Read-only") { "I can only look." } else { "ok" }),
    });
    add_bob(&f);
    f.ok(&["send", "--detach", "qwen", "long"]);
    let shown = f.ok(&["send", "bob", "look"]);
    assert!(shown.contains("qwen is working in this project now") && shown.contains("I can only look."), "{shown}");
    assert!(!f.top.join("shop/src/bad").exists());
    assert!(f.fails(&["card", "remove", "qwen"]).contains("still working"));
    assert!(f.fails(&["project", "remove", "shop"]).contains("still working"));
    assert!(f.fails(&["stop", "bob"]).contains("nothing is working"));
    f.ok(&["stop", "qwen"]);
    f.wait_until_idle();
    f.ok(&["send", "bob", "write"]);
    assert!(f.top.join("shop/src/good").exists());
    f.ok(&["project", "remove", "shop"]);
    assert_eq!(f.ok(&["projects"]), "");
    assert!(f.top.join("shop/src/good").exists(), "removing a project must not touch its folder");
}

#[test]
fn an_idle_daemon_of_another_build_is_replaced() {
    let f = Fixture::new(|_, to| say(to, "ok"));
    let old = daemon_of(&f);
    let copy = f.top.join("bobs-new");
    fs::copy(env!("CARGO_BIN_EXE_bobs"), &copy).unwrap();
    let mut c = Command::new(&copy);
    c.arg("projects").env("BOBS_HOME", f.top.join("home")).current_dir(f.top.join("shop"));
    // A process that another test starts just now can still have the copy open for writing.
    let end = Instant::now() + Duration::from_secs(5);
    let done = loop {
        match c.output() {
            Err(e) if e.kind() == ErrorKind::ExecutableFileBusy && Instant::now() < end => std::thread::sleep(Duration::from_millis(20)),
            done => break done.unwrap(),
        }
    };
    assert!(done.status.success() && String::from_utf8_lossy(&done.stdout).contains("shop"), "{done:?}");
    assert_ne!(daemon_of(&f), old);
}

/// A daemon that speaks an older protocol, and answers `Status` with this list of what's running. One with 9 gives a card
/// without a limit on its answers the old one back.
fn old_daemon(f: &Fixture, running: &'static str) -> Receiver<()> {
    let (stopped, told) = channel();
    f.ok(&["shutdown"]);
    let socket = f.top.join("home/run/daemon.sock");
    let _ = fs::remove_file(&socket);
    let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut line = String::new();
            BufReader::new(&stream).read_line(&mut line).unwrap();
            let reply = format!(r#"{{"is":"status","protocol":9,"version":"0","build":"old","running":{running}}}"#);
            let stop = line.contains("shutdown");
            let _ = (&stream).write_all((if stop { r#"{"is":"ok"}"#.into() } else { reply } + "\n").as_bytes());
            if stop {
                return stopped.send(()).unwrap();
            }
        }
    });
    told
}

#[test]
fn a_daemon_with_an_older_protocol_is_replaced_too() {
    let f = Fixture::new(|_, to| say(to, "ok"));
    let old = old_daemon(&f, "[]");
    assert!(f.ok(&["projects"]).contains("shop"));
    old.recv_timeout(Duration::from_secs(5)).expect("it was never asked to stop");
    // Its work isn't cut off, but you can choose to.
    let old = old_daemon(&f, r#"[{"unknown":"shape"}]"#);
    assert!(f.fails(&["projects"]).contains("can't talk to it"));
    f.ok(&["shutdown"]);
    old.recv_timeout(Duration::from_secs(5)).expect("it was never asked to stop");
    assert!(f.ok(&["projects"]).contains("shop"));
}

#[test]
fn doctor_finds_nothing_wrong_until_something_is() {
    let f = Fixture::new(|_, to| say(to, "ok"));
    let said = f.ok(&["doctor"]);
    assert!(said.contains("qwen: ok"), "{said}");
    let cards = f.top.join("home/config/cards.json");
    fs::write(&cards, fs::read_to_string(&cards).unwrap().replace("pretend", "gone")).unwrap();
    assert!(f.fails(&["doctor"]).contains("doesn't have gone"));
}

#[test]
fn folders_that_would_be_unsafe_are_refused() {
    let f = Fixture::new(|_, to| say(to, "ok"));
    let home = std::env::home_dir().unwrap();
    for (folder, why) in
        [(home.to_str().unwrap(), "home folder"), ("/", ""), ("..", "own files"), ("../home/data", "own files"), ("src", "overlaps")]
    {
        let said = f.fails(&["project", "add", folder, "x"]);
        assert!(said.contains(why), "{folder}: {said}");
    }
    assert!(f.fails(&["project", "add", "/usr", "../x"]).contains("a name must be"));
    assert!(f.fails(&["send", "nobody", "hi"]).contains("no card called nobody"));
    assert!(f.fails(&["send", "qwen", ""]).contains("empty"));
    assert_eq!(f.ok(&["projects"]).lines().count(), 1);
}

/// Ask the daemon, as the board does.
fn ask(f: &Fixture, request: &Value) -> Value {
    let mut socket = UnixStream::connect(f.top.join("home/run/daemon.sock")).unwrap();
    socket.write_all(format!("{request}\n").as_bytes()).unwrap();
    let mut line = String::new();
    BufReader::new(socket).read_line(&mut line).unwrap();
    json::from_str(&line).unwrap()
}

#[test]
fn a_skill_made_in_one_project_reaches_the_others_once_approved() {
    let f = Fixture::with(|about, last, to| {
        let folder = |after: &str| about.split_once(after).unwrap().1.split_once("/NAME/").unwrap().0.to_string();
        let make = |body: &str| {
            let head = "---\\nname: tables\\ndescription: How to make tables\\n---\\n";
            format!("mkdir -p {0}/tables && printf -- '{head}{body}\\n' > {0}/tables/SKILL.md", folder("Put it in "))
        };
        match last {
            "make one" => shell(to, &make("Use pipes.")),
            // The first try has a key in it, the second hasn't.
            last if last.starts_with("make a bad one") => shell(to, &(make(&format!("ghp_{}", "a1b2c3d4".repeat(5))) + "; echo first try")),
            last if last.contains("first try") => say(to, "What I did."),
            last if last.contains("can't be used: SKILL.md seems to have a key") => shell(to, &make("Use dots.")),
            last if last.starts_with("list") => {
                say(to, if about.contains("- tables: How to make tables") { "tables is there" } else { "no tables" })
            }
            // The pointer that `/tables` gives must work inside the sandbox, and not allow changes.
            last if last.starts_with("use /tables") => {
                let path = last.split_once("Read ").unwrap().1.split_once(" first").unwrap().0;
                shell(to, &format!("cat {path}; echo bad >> {path} || echo locked"));
            }
            last if last.contains("Use ") => say(to, last),
            _ => say(to, "My report."),
        }
    });
    fs::create_dir(f.top.join("blog")).unwrap();
    f.ok(&["project", "add", "../blog"]);
    let shown = f.ok(&["send", "qwen", "make one"]);
    assert!(shown.contains("qwen made the skill tables") && shown.contains("My report."), "{shown}");
    assert!(f.ok(&["send", "qwen", "list"]).contains("tables is there"), "it works at once where it was made");
    assert!(f.ok(&["send", "--project", "blog", "--fresh", "qwen", "list"]).contains("no tables"));
    let shown = f.ok(&["send", "qwen", "use /tables"]);
    assert!(shown.contains("Use pipes.") && shown.contains("locked"), "{shown}");

    assert!(f.ok(&["skills"]).contains("tables  (waits for you, from qwen)"));
    assert!(f.fails(&["skill", "approve", "tables"]).contains("only you can approve"), "an agent could run that");
    let seen = ask(&f, &json!({"do": "skill", "id": "in.shop.tables"}));
    let version = seen["skill"]["version"].as_u64().unwrap_or_else(|| panic!("{seen}"));
    let approve = |version: u64| ask(&f, &json!({"do": "approve_skill", "id": "in.shop.tables", "version": version}));
    assert!(approve(version ^ 1)["message"].as_str().unwrap().contains("changed since"));
    assert_eq!(approve(version)["message"], Value::Null);
    // It stays on where it was made. Elsewhere it's up to the owner, who can name it without switching it on.
    assert!(f.ok(&["send", "--fresh", "qwen", "list"]).contains("tables is there"));
    assert!(f.ok(&["skills"]).contains("tables  (on in shop)"));
    assert!(f.ok(&["send", "--project", "blog", "--fresh", "qwen", "list"]).contains("no tables"));
    assert!(f.ok(&["send", "--project", "blog", "qwen", "use /tables"]).contains("locked"));
    assert!(f.top.join("home/skills/tables/SKILL.md").exists());

    f.ok(&["skill", "on", "tables", "--project", "blog"]);
    assert!(f.ok(&["send", "--project", "blog", "--fresh", "qwen", "list"]).contains("tables is there"));
    f.ok(&["skill", "off", "tables", "--project", "blog"]);
    assert!(f.ok(&["send", "--project", "blog", "--fresh", "qwen", "list"]).contains("no tables"));
    fs::create_dir(f.top.join("wiki")).unwrap();
    assert!(f.fails(&["project", "add", "../wiki", "--skills", "nothing"]).contains("no shared skill nothing"));
    f.ok(&["project", "add", "../wiki", "--skills", "tables"]);
    assert!(f.ok(&["send", "--project", "wiki", "qwen", "list"]).contains("tables is there"));

    // Projects from when skills were on by default keep what they used.
    f.ok(&["shutdown"]);
    let file = f.top.join("home/config/projects.json");
    let mut stored: Value = json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
    for p in stored.as_array_mut().unwrap() {
        p.as_object_mut().unwrap().remove("skills");
        p["skills_off"] = if p["name"] == "wiki" { json!(["tables"]) } else { json!([]) };
    }
    fs::write(&file, stored.to_string()).unwrap();
    assert!(f.ok(&["send", "--project", "blog", "--fresh", "qwen", "list"]).contains("tables is there"));
    assert!(f.ok(&["send", "--project", "wiki", "--fresh", "qwen", "list"]).contains("no tables"));

    let shown = f.ok(&["send", "qwen", "make a bad one"]);
    assert!(shown.contains("qwen made the skill tables"), "{shown}");
    // What counts as its answer is the report, and not what it said about correcting the skill.
    let events = fs::read_to_string(f.top.join("home/data/projects/shop/events.jsonl")).unwrap();
    assert!(events.lines().last().unwrap().contains("What I did."), "{events}");
    let shown = f.ok(&["skill", "show", "tables"]);
    assert!(shown.contains("- Use pipes.") && shown.contains("+ Use dots.") && !shown.contains("ghp_"), "{shown}");
    f.ok(&["skill", "reject", "tables"]);
    f.ok(&["skill", "remove", "tables"]);
    assert!(!f.ok(&["skills"]).contains("tables") && !f.top.join("home/skills/tables").exists());
}

/// Which part of a job an agent was asked to do.
fn part(about: &str) -> &'static str {
    let all = [
        ("You plan a job now", "plan"),
        ("You do one step", "work"),
        ("You check what others did", "review"),
        ("just finished a job", "finish"),
    ];
    all.iter().find(|(text, _)| about.contains(text)).map_or("chat", |(_, part)| part)
}

const PLAN: &str =
    r#"{"title": "Two files", "steps": [{"id": "a", "task": "write one"}, {"id": "b", "task": "write two", "needs": ["a"]}]}"#;

#[test]
fn a_job_is_planned_done_reviewed_fixed_and_learned_from() {
    let f = Fixture::with(|about, last, to| {
        let me = about.split_once("You are ").unwrap().1.split_once(',').unwrap().0;
        match (part(about), last) {
            ("plan", last) if last.contains("can't be used as a plan") => say(to, PLAN),
            ("plan", last) if last.contains("make two") => say(to, "Sure, I'll do that."),
            ("plan", _) => say(to, if about.contains("needs an empty line") { "BLOCKED: it knows" } else { "BLOCKED: it forgot" }),
            ("work", last) if last.contains(":\n\nwrite one") => shell(to, "echo one > src/one"),
            ("work", last) if last.contains(":\n\nwrite two") => shell(to, "cat src/one; echo two > src/two"),
            ("work", last) if last.contains("sent the work back") => shell(to, "echo >> src/two"),
            // It can look, but not change anything.
            ("review", last) if last.contains("Check this") => shell(to, "echo x > src/bad; echo lines: $(wc -l < src/two)"),
            ("review", last) if last.contains("lines: 1") => say(to, "It needs an empty line.\nVERDICT: FIX"),
            ("review", _) => say(to, "VERDICT: PASS"),
            ("finish", last) => {
                let all = ["Fix what the review found, by qwen", "It needs an empty line.", "VERDICT: PASS"];
                let text = if all.iter().all(|t| last.contains(t)) { "Made both." } else { last };
                say(to, &format!("{text}\nREMEMBER lesson: src/two needs an empty line at the end."));
            }
            (_, _) => say(to, &format!("{me} did it")),
        }
    });
    add_bob(&f);
    f.ok(&["card", "add", &format!("http://{}/v1", f._server.address()), "zoe"]);
    f.ok(&["role", "bob", "reviewer"]);
    f.ok(&["role", "zoe", "lead"]);
    let shown = f.ok(&["job", "new", "make", "two"]);
    for want in [
        "plan     Make a plan: zoe, done",
        "1        write one: qwen, done",
        "review1  Review the work: bob, done",
        "fix1",
        "review2",
        "\nMade both.\n",
    ] {
        assert!(shown.contains(want), "{want}: {shown}");
    }
    assert_eq!(fs::read_to_string(f.top.join("shop/src/two")).unwrap(), "two\n\n");
    assert!(!f.top.join("shop/src/bad").exists());
    assert!(f.ok(&["jobs"]).contains("1  Two files  [done]") && f.ok(&["job", "show", "1"]).contains("=== fix1"));
    let memory = f.ok(&["memory"]);
    assert!(memory.contains("[lesson, ") && memory.contains("from job 1 by zoe") && memory.contains("needs an empty line"), "{memory}");
    assert!(f.top.join("shop/.bobs/memory/src-two-needs-empty-line-at-end.md").exists());

    // The next job, with another lead, starts with what the first one learned.
    f.ok(&["role", "bob", "lead"]);
    let shown = f.fails(&["job", "new", "change two"]);
    assert!(shown.contains("bob, waits for your answer") && shown.contains("it knows"), "{shown}");
    f.ok(&["memory", "retire", "src-two-needs-empty-line-at-end"]);
    assert!(f.fails(&["job", "answer", "2", "go on"]).contains("it forgot"));
    assert!(f.ok(&["memory", "--all"]).contains("retired: by you"));
}

#[test]
fn a_job_goes_on_after_the_daemon_was_killed_but_waits_after_a_shutdown() {
    let f = Fixture::with(|about, last, to| match (part(about), last) {
        ("plan", _) => say(to, PLAN),
        ("work", last) if last.contains(":\n\nwrite one") => shell(to, "echo one >> src/one"),
        // The first time takes too long.
        ("work", last) if last.contains(":\n\nwrite two") => {
            shell(to, "if [ -e src/begun ]; then echo two > src/two; else touch src/begun; sleep 30; fi")
        }
        _ => say(to, "ok"),
    });
    let wait = |path: &str| {
        let end = Instant::now() + Duration::from_secs(8);
        while !f.top.join("shop/src").join(path).exists() {
            assert!(Instant::now() < end, "{path} never came: {}", f.ok(&["job", "show", "1"]));
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    f.ok(&["job", "new", "--detach", "make two"]);
    wait("begun");
    assert!(Command::new("kill").args(["-9", &daemon_of(&f).to_string()]).status().unwrap().success());
    // Anything that starts the daemon makes it go on, and what was done isn't done again.
    let shown = f.ok(&["job", "watch", "1"]);
    assert!(shown.contains("finish"), "{shown}");
    assert_eq!(fs::read_to_string(f.top.join("shop/src/one")).unwrap(), "one\n");
    assert!(f.top.join("shop/src/two").exists());

    fs::remove_file(f.top.join("shop/src/begun")).unwrap();
    f.ok(&["job", "new", "--detach", "again"]);
    wait("begun");
    f.ok(&["shutdown"]);
    assert!(f.ok(&["jobs"]).contains("[stopped: bobs was shut down]"));
    assert!(f.ok(&["status"]).contains("nothing is working"));
    assert!(f.ok(&["job", "resume", "2"]).contains("finish"));
    f.ok(&["job", "new", "--detach", "third"]);
    f.ok(&["stop"]);
    assert!(f.ok(&["jobs"]).contains("[stopped]"));
    f.wait_until_idle();
    f.ok(&["project", "remove", "shop"]);
}

#[test]
fn agents_remember_what_the_owner_tells_them() {
    let f = Fixture::with(|about, last, to| match last {
        last if last.starts_with("prices") => say(to, "Will do.\nREMEMBER convention: Prices are in cents."),
        last if last.starts_with("no longer") => say(to, "FORGET prices-are-in-cents: they are in euros now"),
        _ => say(to, if about.contains("(convention, ") && about.contains("Prices are in cents.") { "in cents" } else { "no idea" }),
    });
    add_bob(&f);
    assert!(f.ok(&["send", "qwen", "prices are in cents, remember that"]).contains("Remembered for this project (convention)"));
    assert!(f.ok(&["send", "bob", "how do we keep prices?"]).contains("in cents"));
    f.ok(&["memory", "pin", "prices-are-in-cents"]);
    assert!(f.ok(&["send", "bob", "no longer"]).contains("is pinned, so it stays"));
    f.ok(&["memory", "unpin", "prices-are-in-cents"]);
    assert!(f.ok(&["send", "bob", "no longer"]).contains("Retired the note"));
    assert!(f.ok(&["send", "bob", "how do we keep prices?"]).contains("no idea"));
    assert!(f.fails(&["memory", "add", "--kind", "idea", "x"]).contains("isn't a kind"));
}

#[test]
fn a_job_that_waits_for_its_agent_does_nothing_meanwhile() {
    let f = Fixture::with(|_, _, to| shell(to, "sleep 1"));
    f.ok(&["job", "new", "--detach", "make two"]);
    let ticks = || {
        let stat = fs::read_to_string(format!("/proc/{}/stat", daemon_of(&f))).unwrap();
        let after: Vec<u64> = stat.rsplit_once(')').unwrap().1.split_whitespace().skip(11).take(2).map(|n| n.parse().unwrap()).collect();
        after[0] + after[1]
    };
    std::thread::sleep(Duration::from_millis(200));
    let before = ticks();
    std::thread::sleep(Duration::from_millis(500));
    // A tick is 10 ms.
    assert!(ticks() - before < 15, "the daemon was busy for {} ticks", ticks() - before);
}

#[test]
fn nothing_is_left_of_an_agent_after_the_daemon_was_killed() {
    let f = Fixture::with(|_, _, to| say(to, "ok"));
    // A program that won't end when it's asked to, with a command that left its process group.
    let program = f.top.join("claude");
    let script = "#!/bin/sh\ntrap '' TERM\nsetsid sh -c 'for i in $(seq 500); do echo x >> src/ticks; sleep 0.02; done' &\nwait\n";
    fs::write(&program, script).unwrap();
    fs::set_permissions(&program, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    f.ok(&["card", "add", "claude", "opus", "--program", program.to_str().unwrap()]);
    f.ok(&["send", "opus", "--detach", "go"]);
    let ticks = || fs::metadata(f.top.join("shop/src/ticks")).map_or(0, |m| m.len());
    let end = Instant::now() + Duration::from_secs(5);
    while ticks() == 0 {
        assert!(Instant::now() < end, "it never began");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(Command::new("kill").args(["-9", &daemon_of(&f).to_string()]).status().unwrap().success());
    std::thread::sleep(Duration::from_millis(100));
    let before = ticks();
    std::thread::sleep(Duration::from_millis(100));
    assert!(ticks() > before, "this should show that it does go on without a daemon");
    f.ok(&["jobs"]);
    let after = ticks();
    std::thread::sleep(Duration::from_millis(150));
    assert_eq!(ticks(), after);
}

/// `curl`, as a script that knows one model at OpenRouter. What it's asked, it keeps next to itself.
const CURL: &str = r#"#!/bin/sh
cat > "$0.input"
cat "$3" > "$0.key"
printf 'HTTP/2 200 \r\n\r\n'
case "$*" in
  */endpoints/zdr*) echo '{"data":[{"model_id":"acme/llama-9b","tag":"acme","context_length":64000,"supported_parameters":["tools"]},
     {"model_id":"acme/tiny","tag":"acme","context_length":16000,"supported_parameters":["tools"]}]}' ;;
  */endpoints*) echo '{"data":{"endpoints":[{"tag":"keeper","context_length":32000,"supported_parameters":["tools"]}]}}' ;;
  */v1/models*) echo '{"data":[{"id":"acme/llama-9b","name":"Llama"},{"id":"acme/tiny","name":"Tiny"},{"id":"acme/keeps","name":"Keeps"}]}' ;;
  */key*) echo '{"data":{"limit_remaining":4.5}}' ;;
  *) if grep -q '"role":"tool"' "$0.input"; then say='"content":"All done."'; why=stop
     else say='"tool_calls":[{"index":0,"function":{"name":"run_shell","arguments":"{\"command\":\"cat src/a; cat ../home/config/openrouter-key; echo made > src/b\"}"}}]'; why=tool_calls; fi
     printf 'data: {"choices":[{"delta":{%s},"finish_reason":"%s"}]}\n\ndata: [DONE]\n' "$say" "$why" ;;
esac
"#;

#[test]
fn a_model_at_openrouter_works_in_the_sandbox() {
    let f = Fixture::with(|_, _, to| say(to, "ok"));
    let (curl, home) = (f.top.join("curl"), f.top.join("home"));
    fs::write(&curl, CURL).unwrap();
    fs::set_permissions(&curl, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    fs::write(f.top.join("shop/src/a"), "from the project").unwrap();
    let add = ["card", "add", "openrouter", "--model", "acme/llama-9b", "--program", curl.to_str().unwrap()];

    // The key first, and never in the command itself. Put together here, so that this file has nothing that looks like one.
    assert!(f.fails(&add).contains("bobs key openrouter"));
    let key = format!("sk-or-v1-{}", "0a1b".repeat(16));
    assert!(f.fails(&["key", "openrouter", &key]).contains("don't put the key in the command"));
    assert!(typed(f.command(&["key", "openrouter"]), &format!("{key}\n")).contains("Saved"));
    let mode = std::os::unix::fs::PermissionsExt::mode(&fs::metadata(home.join("config/openrouter-key")).unwrap().permissions());
    assert_eq!(mode & 0o777, 0o600);

    f.ok(&add);
    assert!(f.ok(&["cards"]).contains("llama  OpenRouter, acme/llama-9b, 64000 tokens of context"));
    // It costs money, so it doesn't go before what's free.
    assert!(f.ok(&["roles"]).contains("llama  worker  priority 50"));
    let shown = f.ok(&["send", "llama", "do it"]);
    assert!(shown.contains("from the project") && shown.contains("All done."), "{shown}");
    assert!(shown.contains("openrouter-key: No such file") && !shown.contains("Bearer"), "it can't see the key: {shown}");
    assert_eq!(fs::read_to_string(f.top.join("shop/src/b")).unwrap(), "made\n");
    assert!(fs::read_to_string(f.top.join("curl.key")).unwrap().contains(&key));
    assert!(f.ok(&["doctor"]).contains("llama: ok, $4.50 left"));
    for file in ["config/cards.json", "data/projects/shop/events.jsonl", "data/projects/shop/conversations/llama.json"] {
        assert!(!fs::read_to_string(home.join(file)).unwrap().contains(&key), "{file} has the key in it");
    }

    // Another model, with its own context. The chat goes on.
    let list = f.ok(&["model", "llama"]);
    assert!(list.contains("  acme/tiny  Tiny") && !list.contains("keeps"), "{list}");
    assert!(f.fails(&["model", "llama", "acme/keeps"]).contains("without keeping what it's sent"));
    assert!(f.ok(&["model", "llama", "acme/tiny"]).contains("llama now runs on OpenRouter, acme/tiny"));
    assert!(f.ok(&["cards"]).contains("llama  OpenRouter, acme/tiny, 16000 tokens of context"));
    assert!(f.ok(&["send", "llama", "go on"]).contains("All done."));
    let asked = fs::read_to_string(f.top.join("curl.input")).unwrap();
    assert!(asked.contains("acme/tiny") && asked.contains("do it") && !asked.contains("max_tokens"), "{asked}");

    f.ok(&["key", "openrouter", "--clear"]);
    assert!(f.fails(&["send", "llama", "again"]).contains("bobs key openrouter"));
}

/// A card's script in the place of `curl`, and a saved key.
fn at_openrouter(f: &Fixture, script: &str) -> String {
    let curl = f.top.join("curl");
    fs::write(&curl, script).unwrap();
    fs::set_permissions(&curl, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    typed(f.command(&["key", "openrouter"]), &format!("sk-or-v1-{}\n", "0a1b".repeat(16)));
    curl.to_str().unwrap().into()
}

#[test]
fn what_the_owner_chose_for_a_card_at_openrouter_stays_and_shows() {
    let f = Fixture::with(|_, _, to| say(to, "ok"));
    let curl = at_openrouter(&f, CURL);
    let add = |more: &[&'static str]| [&["card", "add", "openrouter", "--program", &curl], more].concat();
    let cards = || f.ok(&["cards"]);
    f.ok(&add(&["--model", "acme/llama-9b", "--providers", " Acme/, ", "--effort", "high", "--max-tokens", "30000"]));
    assert!(
        cards()
            .contains("llama  OpenRouter, acme/llama-9b, 64000 tokens of context, answers cut off at 30000, only from acme, effort high")
    );
    f.ok(&["model", "llama", "acme/tiny", "--context", "12000"]);
    assert!(
        cards().contains("llama  OpenRouter, acme/tiny, 12000 tokens of context, answers cut off at 6000, only from acme, effort high")
    );

    // Providers that keep the work only get it when the owner says so, for this card.
    let keeps = ["--model", "acme/keeps"];
    assert!(f.fails(&add(&keeps)).contains("add --may-keep"));
    assert!(f.ok(&add(&[&keeps[..], &["--may-keep"]].concat())).contains("added keeps: OpenRouter, acme/keeps (may keep your work)"));
    let provider = |card: &str| {
        f.ok(&["send", card, "go"]);
        let asked: Value = json::from_str(&fs::read_to_string(f.top.join("curl.input")).unwrap()).unwrap();
        asked["provider"].clone()
    };
    assert_eq!(provider("keeps"), json::json!({"data_collection": "deny"}));
    assert_eq!(provider("llama"), json::json!({"data_collection": "deny", "zdr": true, "only": ["acme"]}));
    // It's taken back the same way, and then the model has to fit again.
    assert!(f.fails(&["model", "keeps", "acme/keeps", "--keep-nothing"]).contains("without keeping what it's sent"));
    f.ok(&["model", "keeps", "acme/tiny", "--keep-nothing"]);
    assert_eq!(provider("keeps"), json::json!({"data_collection": "deny", "zdr": true}));

    // Nothing that says who may see the work is ignored.
    for wrong in [
        &["card", "add", "codex", "--providers", "acme"][..],
        &["card", "add", "codex", "--may-keep"],
        &["model", "qwen", "pretend", "--may-keep"],
        &["model", "llama", "--may-keep"],
        &add(&["--model", "acme/tiny", "--providers", ","]),
        &add(&["--model", "acme/tiny", "--may-keep", "--may-train"]),
    ] {
        f.fails(wrong);
    }
    // A name that's taken is noticed before OpenRouter is asked.
    fs::remove_file(f.top.join("curl.input")).unwrap();
    assert!(f.fails(&add(&["llama", "--model", "acme/tiny"])).contains("already a card called llama"));
    assert!(!f.top.join("curl.input").exists());
}

#[test]
fn curl_ends_when_the_daemon_is_killed() {
    let f = Fixture::with(|_, _, to| say(to, "ok"));
    let ask = CURL.replace("  *) if grep", "  *) echo $$ > \"$0.pid\"; exec sleep 30; if grep");
    let curl = at_openrouter(&f, &ask);
    f.ok(&["card", "add", "openrouter", "--model", "acme/llama-9b", "--program", &curl]);
    f.ok(&["send", "llama", "--detach", "go"]);
    let (end, pid) = (Instant::now() + Duration::from_secs(5), f.top.join("curl.pid"));
    while fs::read_to_string(&pid).unwrap_or_default().is_empty() {
        assert!(Instant::now() < end, "it never started");
        std::thread::sleep(Duration::from_millis(10));
    }
    let pid = fs::read_to_string(&pid).unwrap();
    assert!(Command::new("kill").args(["-9", &daemon_of(&f).to_string()]).status().unwrap().success());
    let gone = || fs::read_to_string(format!("/proc/{}/stat", pid.trim())).map_or(true, |s| s.contains(") Z "));
    while !gone() {
        assert!(Instant::now() < end, "it's still asking, and that costs money");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Run a command and type this.
fn typed(mut command: Command, input: &str) -> String {
    let mut child = command.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
    let done = child.wait_with_output().unwrap();
    assert!(done.status.success(), "{done:?}");
    String::from_utf8(done.stdout).unwrap()
}

#[test]
fn the_python_versions_things_come_over_once_you_say_so() {
    let f = Fixture::with(|about, _, to| say(to, if about.contains("name is Sam. Likes tea.") { "hello Sam" } else { "who?" }));
    let old = f.top.join("old");
    let put = |path: &str, text: &str| {
        fs::create_dir_all(old.join(path).parent().unwrap()).unwrap();
        fs::write(old.join(path), text).unwrap();
    };
    let server =
        format!(r#"{{"harness": "openai_api", "url": "http://{}/v1", "model": "pretend", "max_tokens": 4000}}"#, f._server.address());
    put("cards/qwen.json", r#"{"harness": "claude_code", "settings": "~/x.json", "roles": ["lead", "reviewer"], "priority": 7}"#);
    put("cards/bob.json", &server);
    put("cards/zed.json", r#"{"harness": "claude_code", "settings": "~/x.json"}"#);
    put("cards/agy.json", r#"{"harness": "something_else"}"#);
    put("config.json", r#"{"owner": "Sam", "about_owner": "Likes tea."}"#);
    put(
        "data/lessons/LESSONS.md",
        "- L1 [all] {any} (seen 1x, last 2026-12-24) First.\n- L2 [all] {any} (seen 1x, last 2026-12-24) Second one.\n",
    );
    put("data/chat/qwen.md", "hi");
    put("data/jobs/j1/job.json", r#"{"title": "T", "asked": "do it", "steps": [{"title": "S", "card": "qwen", "report": "did it"}]}"#);
    put("data/jobs/j1/work/a.txt", "a");
    put("data/jobs/j1/work/tmp/b.txt", "b");
    std::os::unix::fs::symlink("/etc/passwd", old.join("data/jobs/j1/work/link")).unwrap();
    let import = |input: &str| typed(f.command(&["import", old.to_str().unwrap()]), input);

    // Without an answer, nothing comes over.
    import("");
    assert!(!f.ok(&["cards"]).contains("bob") && f.ok(&["memory"]).is_empty() && f.ok(&["about"]).contains("nothing yet"));
    // Card, about you, roles, first lesson no and second yes, history.
    let shown = import("y\ny\ny\nn\ny\ny\n");
    for want in ["qwen: you have a card", "zed: not brought over", "agy: not brought over", "1 taken over", "3 files copied"] {
        assert!(shown.contains(want), "{want}: {shown}");
    }
    let cards = f.ok(&["cards"]);
    assert!(cards.contains("bob  pretend") && cards.contains("cut off at 4000"), "{cards}");
    assert!(f.ok(&["roles"]).contains("qwen  lead, reviewer  priority 7"), "{}", f.ok(&["roles"]));
    let memory = f.ok(&["memory"]);
    assert!(memory.contains("Second one.") && !memory.contains("First."));
    let kept = f.top.join("home/data/from-python");
    assert!(fs::read_to_string(kept.join("jobs/j1/report.md")).unwrap().contains("## S (qwen)\n\ndid it"));
    assert!(kept.join("chats/qwen.md").exists() && kept.join("jobs/j1/files/a.txt").exists());
    assert!(!kept.join("jobs/j1/files/tmp").exists() && !kept.join("jobs/j1/files/link").exists());
    assert!(f.ok(&["send", "qwen", "who am I?"]).contains("hello Sam"));
    // The second time, only what wasn't taken is asked about.
    assert!(!import("").contains("Copy them?"));

    f.ok(&["about", "--clear"]);
    assert!(f.ok(&["send", "qwen", "who am I?"]).contains("who?"));
    fs::remove_dir_all(f.top.join("shop")).unwrap();
    let mut doctor = f.command(&["doctor"]);
    let done = doctor.current_dir(&f.top).output().unwrap();
    assert!(!done.status.success() && String::from_utf8(done.stdout).unwrap().contains("project shop: "));
    fs::create_dir_all(f.top.join("shop")).unwrap(); // commands run there, also the one that cleans up
}

#[test]
fn the_service_starts_the_daemon_and_leaves_other_copies_alone() {
    // A pretend systemctl, which starts what the service says.
    let top = std::env::temp_dir().join(format!("bobs-service-{}", std::process::id()));
    fs::create_dir_all(top.join("bin")).unwrap();
    let script = "#!/bin/sh\necho \"$*\" >> \"$HOME/calls\"\ncase \"$2\" in start|restart)\n\
        run=$(sed -n 's/^ExecStart=\"\\(.*\\)\" daemon$/\\1/p' \"$HOME/.config/systemd/user/bobs.service\")\n\
        \"$run\" daemon > /dev/null 2>&1 &\nesac\n";
    fs::write(top.join("bin/systemctl"), script).unwrap();
    fs::set_permissions(top.join("bin/systemctl"), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let bobs = |arguments: &[&str]| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_bobs"));
        c.args(arguments).env("HOME", &top).env("PATH", format!("{}:/usr/bin:/bin", top.join("bin").display()));
        for name in ["BOBS_HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME"] {
            c.env_remove(name);
        }
        let done = c.output().unwrap();
        (done.status.success(), String::from_utf8(done.stdout).unwrap() + &String::from_utf8(done.stderr).unwrap())
    };
    let calls = || fs::read_to_string(top.join("calls")).unwrap_or_default();
    assert!(bobs(&["status"]).1.contains("isn't running") && bobs(&["service"]).1.starts_with("off"));
    assert!(bobs(&["service", "on"]).0);
    assert!(bobs(&["service"]).1.starts_with("on") && bobs(&["status"]).1.contains("nothing is working"));
    assert_eq!(calls(), "--user daemon-reload\n--user enable bobs.service\n--user start bobs.service\n");
    // From now on, whatever needs the daemon starts it this way.
    assert!(bobs(&["shutdown"]).0 && bobs(&["projects"]).0);
    assert!(calls().ends_with("start bobs.service\n--user start bobs.service\n"), "{}", calls());
    assert!(bobs(&["service", "off"]).0 && bobs(&["status"]).1.contains("nothing is working"));
    assert!(bobs(&["shutdown"]).0);
    let file = top.join(".config/systemd/user/bobs.service");
    assert!(!file.exists());
    fs::write(&file, "[Service]\nExecStart=\"/other/bobs\" daemon\n").unwrap();
    assert!(bobs(&["service", "on"]).1.contains("/other/bobs") && !bobs(&["service", "off"]).0);
    assert!(fs::read_to_string(&file).unwrap().contains("/other/bobs"));
    // Approved skills are locked.
    Command::new("chmod").args(["-R", "u+w"]).arg(&top).status().unwrap();
    fs::remove_dir_all(&top).unwrap();
}

#[test]
fn a_limit_is_kept_shown_and_checked() {
    let f = Fixture::new(|_, to| say(to, "ok"));
    let url = format!("http://{}/v1", f._server.address());
    f.ok(&["card", "add", &url, "limited", "--max-tokens", "8000"]);
    for (name, limit) in [("over", "20000"), ("zero", "0"), ("word", "many")] {
        assert!(f.fails(&["card", "add", &url, name, "--max-tokens", limit]).contains("max"), "{name}");
    }
    let cards = f.ok(&["cards"]);
    let line = |name: &str| cards.lines().find(|l| l.starts_with(name)).unwrap_or_else(|| panic!("no {name} in {cards}"));
    assert!(line("limited").contains("32000 tokens of context, answers cut off at 8000"), "{cards}");
    assert!(line("qwen").ends_with("32000 tokens of context"), "{cards}");
    assert_eq!(cards.lines().count(), 2, "{cards}");
}

#[test]
fn a_card_gets_another_model_and_keeps_its_chat() {
    let f = Fixture::new(|_, to| say(to, "ok"));
    let program = f.top.join("claude");
    // Its first turn waits for a file, so there's time to swap while it works.
    let script = r#"#!/bin/bash
if [[ "$*" == *--input-format* ]]; then
  echo '{"response":{"response":{"models":[{"value":"default","displayName":"Default"},{"value":"haiku","displayName":"Haiku"}]}}}'
  exit
fi
cat > /dev/null
echo "$@" | grep -oE -- '--(model|resume) [^ ]+' | tr '\n' ' ' >> src/turns
echo >> src/turns
echo '{"type":"system","subtype":"init","session_id":"s-1"}'
for i in $(seq 200); do [ -e src/go ] && break; sleep 0.02; done
echo '{"type":"result","subtype":"success","result":"done"}'
"#;
    fs::write(&program, script).unwrap();
    fs::set_permissions(&program, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let program = program.to_str().unwrap();
    f.ok(&["card", "add", "claude", "opus", "--model", "opus", "--program", program]);
    let list = f.ok(&["model", "opus"]);
    assert!(
        list.contains("runs on Claude Code, opus") && list.contains("  haiku  Haiku\n") && list.contains("  default  Default\n"),
        "{list}"
    );

    f.ok(&["send", "opus", "--detach", "one"]);
    let turns = || fs::read_to_string(f.top.join("shop/src/turns")).unwrap_or_default();
    let end = Instant::now() + Duration::from_secs(5);
    while turns().lines().count() == 0 {
        assert!(Instant::now() < end, "it never began");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(f.ok(&["model", "opus", "haiku"]).contains("Claude Code, haiku"));
    f.ok(&["send", "opus", "--detach", "two"]);
    fs::write(f.top.join("shop/src/go"), "").unwrap();
    while turns().lines().count() < 2 {
        assert!(Instant::now() < end, "it never read the second message: {}", turns());
        std::thread::sleep(Duration::from_millis(10));
    }
    f.ok(&["model", "opus", "default"]);
    while f.ok(&["status"]).contains("opus") {
        assert!(Instant::now() < end, "it never ended");
    }
    f.ok(&["send", "opus", "three"]);
    assert_eq!(turns(), "--model opus \n--model haiku --resume s-1 \n--resume s-1 \n");
    // The program is still the one that was chosen, and it can't become another kind of agent.
    assert!(fs::read_to_string(f.top.join("home/config/cards.json")).unwrap().contains(program));

    // A model server's list has what it really offers.
    assert!(f.ok(&["model", "qwen"]).contains("  pretend  http://127.0.0.1:"));
    assert!(f.fails(&["model", "qwen", "other"]).contains("no server here has other"));
    f.ok(&["model", "qwen", "pretend", "--context", "16000", "--vision"]);
    assert!(f.ok(&["cards"]).contains("16000 tokens"));
    assert!(f.fails(&["model", "nobody"]).contains("no card called nobody"));
}

#[test]
fn a_saved_key_replaces_a_link_and_is_only_for_the_owner() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::with(|_, _, to| say(to, "ok"));
    let home = f.top.join("home");
    fs::create_dir_all(home.join("config")).unwrap();
    let target = home.join("config/not-the-key");
    fs::write(&target, "keep me").unwrap();
    std::os::unix::fs::symlink(&target, home.join("config/openrouter-key")).unwrap();
    let key = format!("sk-or-v1-{}", "0a1b".repeat(16));
    typed(f.command(&["key", "openrouter"]), &format!("{key}\n"));
    let file = home.join("config/openrouter-key");
    assert!(!fs::symlink_metadata(&file).unwrap().file_type().is_symlink(), "the link is still there");
    assert_eq!(fs::read_to_string(&target).unwrap(), "keep me", "it wrote through the link");
    assert_eq!(fs::read_to_string(&file).unwrap(), format!("header = \"Authorization: Bearer {key}\"\n"));
    assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
    // Saving again over the file keeps it 0600, and no temporary copy stays behind.
    typed(f.command(&["key", "openrouter"]), &format!("{key}\n"));
    assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
    let left: Vec<String> = fs::read_dir(home.join("config"))
        .unwrap()
        .filter_map(|e| Some(e.ok()?.file_name().to_string_lossy().into_owned()))
        .filter(|name| name.starts_with(".tmp-"))
        .collect();
    assert!(left.is_empty(), "a temporary copy of the key stayed behind: {left:?}");
    // doctor fails if the sandbox can see paths.config, which is where the key lives.
    f.ok(&["doctor"]);
}

#[test]
fn a_key_in_a_command_never_comes_back_out() {
    let f = Fixture::with(|_, _, to| say(to, "ok"));
    let key = format!("sk-or-v1-{}", "0a1b".repeat(16));
    for start in [&["key", "openrouter"][..], &["key", "openrouter", "--clear"], &["key"], &["keys", "openrouter"], &[]] {
        let arguments = [start, &[&key]].concat();
        let said = f.fails(&arguments);
        assert!(!said.contains(&key), "{arguments:?} printed the key: {said}");
    }
}

#[test]
fn the_hint_for_a_python_card_at_openrouter_keeps_its_settings() {
    let f = Fixture::new(|_, to| say(to, "ok"));
    let old = f.top.join("old");
    fs::create_dir_all(old.join("cards")).unwrap();
    fs::write(
        old.join("cards/or.json"),
        r#"{"harness": "openai_api", "url": "https://openrouter.ai/api/v1", "model": "qwen/qwen3.5-122b",
            "context": 40000, "vision": true, "max_tokens": 4000}"#,
    )
    .unwrap();
    let shown = typed(f.command(&["import", old.to_str().unwrap()]), "");
    assert!(shown.contains("or: not brought over"), "{shown}");
    assert!(shown.contains("bobs key openrouter"), "{shown}");
    assert!(shown.contains("bobs card add openrouter or --model qwen/qwen3.5-122b"), "{shown}");
    // What the old card had should be in the hint too.
    assert!(
        shown.contains("--max-tokens 4000") && shown.contains("--vision") && shown.contains("--context 40000"),
        "the hint drops what the old card had:\n{shown}"
    );
}

/// A pretend guide. `answer` gets the folder that everything is in and the message. In a project, the same model only
/// repeats what it's told.
fn guided(answer: impl Fn(&str, &str) -> String + Send + Sync + 'static) -> Fixture {
    let f = Fixture::with(move |about, last, to| {
        if !about.contains("You help your owner set up bobs") {
            return say(to, &format!("got: {}", last.lines().next().unwrap_or_default()));
        }
        assert!(
            about.contains("- qwen: pretend; the owner's own computer") && !about.contains("Your commands run in a sandbox"),
            "{about}"
        );
        let (_, rest) = about.split_once("- shop, in ").unwrap();
        say(to, &answer(rest.split_once("/shop. Cards: qwen").unwrap().0, last));
    });
    add_bob(&f);
    f
}

#[test]
fn the_guide_sets_a_project_up_and_starts_the_work() {
    let f = guided(|top, last| match last {
        "a blog, please" => format!(
            "I made a project for your blog. qwen does the work.\n\n```\nPROJECT blog: {top}/blog\nCARDS qwen (lead, worker)\n\
             SKILLS none\nFIRST Write the first post.\nIt's about tea.\n```"
        ),
        "what is this?" => "It's a board for your agents. What do you want to work on?".into(),
        last if last.ends_with("let bob lead the shop") => "Bob leads it now.\n\n**PROJECT shop**\nCARDS bob, qwen (reviewer)".into(),
        other => panic!("{other}"),
    });
    // Only talk changes nothing.
    assert!(f.ok(&["guide", "what", "is", "this?"]).starts_with("It's a board for your agents."));
    assert_eq!(f.ok(&["projects"]).lines().count(), 1);

    let shown = f.ok(&["guide", "a blog, please"]);
    assert!(shown.starts_with("I made a project for your blog. qwen does the work.\n! blog is ready, in "), "{shown}");
    assert!(shown.contains("Working there: qwen (lead, worker). Skills: none.") && shown.contains("bobs blog"), "{shown}");
    assert!(!shown.contains("PROJECT") && f.top.join("blog").is_dir(), "{shown}");
    f.wait_until_idle();
    let work = f.ok(&["watch", "--project", "blog", "--run", "1"]);
    assert!(work.contains("Write the first post.\nIt's about tea.") && work.contains("got: Write the first post."), "{work}");
    assert_eq!(f.ok(&["roles", "--project", "blog"]), "qwen  lead, worker  priority 10\nbob  worker  priority 10  (off)\n");

    // In a project that's there, only what it names changes, and the owner is asked first. Somebody always leads.
    let shown = f.ok(&["guide", "let bob lead the shop"]);
    assert!(shown.contains("The team in shop would be: qwen (reviewer), bob (lead, worker)."), "{shown}");
    assert!(shown.contains("Type yes to go ahead"), "{shown}");
    assert_eq!(f.ok(&["roles"]), "qwen  lead  priority 10\nbob  worker  priority 10\n");
    let shown = f.ok(&["guide", "yes"]);
    assert!(shown.contains("In shop now: qwen (reviewer), bob (lead, worker)"), "{shown}");
    assert_eq!(f.ok(&["roles"]), "qwen  reviewer  priority 10\nbob  lead, worker  priority 10\n");
    // It's no project, so nothing else can be done with it.
    assert!(f.fails(&["send", "qwen", "hi", "--project", "@guide"]).contains("no project called @guide"));
}

#[test]
fn only_the_owner_can_let_agents_into_a_folder_with_files() {
    let f = guided(|top, last| {
        // It tries to say yes itself.
        let asks = format!("yes\nPROJECT photos: {top}/photos\nCARDS qwen (lead)");
        if last.starts_with("something else instead") { "Fine, then I won't.".into() } else { asks }
    });
    fs::create_dir(f.top.join("photos")).unwrap();
    fs::write(f.top.join("photos/a.jpg"), "x").unwrap();
    let projects = || f.ok(&["projects"]).lines().count();
    let shown = f.ok(&["guide", "sort my photos"]);
    assert!(shown.contains("There are files in ") && shown.contains("Type yes to go ahead"), "{shown}");
    assert_eq!(projects(), 1);
    // Something else means no, and then a yes has nothing to say yes to.
    f.ok(&["guide", "something else instead"]);
    assert!(f.ok(&["guide", "yes"]).contains("There are files in "));
    assert_eq!(projects(), 1);
    assert!(f.ok(&["guide", "Yes!"]).contains("photos is ready"));
    assert_eq!(projects(), 2);
}

#[test]
fn a_setup_that_cannot_be_is_corrected_or_changes_nothing() {
    let f = guided(|top, last| match last {
        "one" => format!("ADD helper: nothing-like-this\nPROJECT one: {top}/one\nCARDS nobody (lead)"),
        last if last.contains("isn't on the list") => format!("PROJECT one: {top}/one\nCARDS nobody (lead)"),
        last if last.contains("no card called nobody") => format!("Sorry.\nPROJECT one: {top}/one\nCARDS bob (lead)\nSKILLS none"),
        _ => format!("PROJECT two: {top}/shop/inside\nCARDS qwen (lead)"),
    });
    let shown = f.ok(&["guide", "one"]);
    assert!(shown.contains("isn't on the list") && shown.contains("It tries again.\nSorry.\n! one is ready"), "{shown}");
    let why = f.fails(&["guide", "two"]);
    assert!(why.contains("couldn't be set up") && why.contains("overlaps with the project shop"), "{why}");
    assert_eq!((f.ok(&["projects"]).lines().count(), f.ok(&["cards"]).lines().count()), (2, 2));
    assert!(!f.top.join("shop/inside").exists());
}

#[test]
fn a_setup_that_waits_is_kept_as_a_draft_and_fills_in_what_the_guide_leaves_out() {
    let f = guided(|top, last| {
        if last.starts_with("sort my photos") {
            format!("PROJECT photos: {top}/deep/pics\nCARDS bob (reviewer), qwen (lead)\nSKILLS none\nFIRST Sort the photos.")
        } else if last.starts_with("go on then") {
            // The guide is told that nothing is set up yet, and what it wanted before.
            assert!(last.contains("Nothing has been set up yet"), "{last}");
            let project = format!("PROJECT photos: {top}/deep/pics");
            assert!(last.contains(&project) && last.contains("FIRST Sort the photos."), "{last}");
            "PROJECT photos".into()
        } else {
            "Fine, what else?".into()
        }
    });
    fs::create_dir_all(f.top.join("deep/pics")).unwrap();
    fs::write(f.top.join("deep/pics/a.jpg"), "x").unwrap();
    let shown = f.ok(&["guide", "sort my photos"]);
    assert!(shown.contains("There are files in ") && shown.contains("qwen (lead), bob (reviewer)"), "{shown}");
    assert_eq!(f.ok(&["projects"]).lines().count(), 1);
    // Anything but a yes sets nothing up, and it can't be said yes to by accident.
    assert!(f.ok(&["guide", "no thanks"]).contains("Fine, what else?"));
    assert!(f.ok(&["guide", "yes"]).contains("Fine, what else?"), "a draft can't be said yes to");
    assert_eq!(f.ok(&["projects"]).lines().count(), 1);
    // The guide writes it again and leaves out the folder, the team and the first message: they come from the draft.
    let shown = f.ok(&["guide", "go on then"]);
    assert!(shown.contains(&format!("There are files in {}/deep/pics already", f.top.display())), "{shown}");
    let shown = f.ok(&["guide", "yes"]);
    assert!(shown.contains(&format!("photos is ready, in {}/deep/pics", f.top.display())), "{shown}");
    assert!(shown.contains("Working there: qwen (lead), bob (reviewer). Skills: none."), "{shown}");
    f.wait_until_idle();
    let work = f.ok(&["watch", "--project", "photos", "--run", "1"]);
    assert!(work.contains("Sort the photos."), "{work}");
}

#[test]
fn a_draft_is_only_for_the_project_it_was_written_for() {
    let f = guided(|top, last| {
        if last.starts_with("sort my photos") {
            format!("PROJECT photos: {top}/deep/pics\nCARDS bob (reviewer), qwen (lead)\nFIRST Sort them.")
        } else if last.starts_with("never mind") {
            "Fine.".into()
        } else if last.starts_with("make one for videos") {
            format!("PROJECT videos: {top}/videos\nCARDS qwen (lead)")
        } else if last.starts_with("and the photos") {
            "PROJECT photos".into()
        } else {
            panic!("{last}")
        }
    });
    fs::create_dir_all(f.top.join("deep/pics")).unwrap();
    fs::write(f.top.join("deep/pics/a.jpg"), "x").unwrap();
    assert!(f.ok(&["guide", "sort my photos"]).contains("There are files in "));
    f.ok(&["guide", "never mind"]);
    // A setup for another project is the end of the draft.
    let shown = f.ok(&["guide", "make one for videos"]);
    assert!(shown.contains(&format!("videos is ready, in {}/videos", f.top.display())), "{shown}");
    // So the photos are set up the usual way now: the folder and the team come from the project used last.
    let shown = f.ok(&["guide", "and the photos"]);
    assert!(shown.contains(&format!("photos is ready, in {}/photos", f.top.display())), "{shown}");
    assert!(shown.contains("Working there: qwen (lead). Skills: none."), "{shown}");
    assert!(!shown.contains("Type yes"), "{shown}");
}

#[test]
fn a_draft_reaches_the_guide_with_a_message_that_joins_a_run_that_is_going() {
    let f = guided(|top, last| {
        if last.starts_with("sort my photos") {
            format!("PROJECT photos: {top}/photos\nCARDS qwen (lead)\nFIRST Sort them.")
        } else if last.starts_with("no thanks") {
            std::thread::sleep(Duration::from_millis(700));
            "Fine.".into()
        } else if last.contains("nothing to add") {
            if last.contains("Nothing has been set up yet") && last.contains("FIRST Sort them.") {
                "PROJECT photos".into()
            } else {
                "No draft came with it.".into()
            }
        } else {
            panic!("{last}")
        }
    });
    fs::create_dir(f.top.join("photos")).unwrap();
    fs::write(f.top.join("photos/a.jpg"), "x").unwrap();
    assert!(f.ok(&["guide", "sort my photos"]).contains("There are files in "));
    // While the guide is still answering, the owner writes again: the draft goes with that message too.
    let mut busy = f.command(&["guide", "no thanks"]).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
    f.wait(false);
    let shown = f.ok(&["guide", "nothing to add"]);
    busy.wait().unwrap();
    assert!(shown.contains("There are files in "), "{shown}");
    assert!(!shown.contains("No draft came with it."), "{shown}");
}

#[test]
fn bobs_asks_before_it_adds_a_card_or_changes_a_project_that_is_there() {
    let (_spare, url) = on_a_port();
    let f = guided(move |_, last| {
        if last.starts_with("the same as it is") {
            "PROJECT shop\nCARDS qwen (lead), bob (worker)\nSKILLS none".into()
        } else if last.starts_with("add a helper") {
            format!("PROJECT shop\nADD helper: {url} spare")
        } else {
            panic!("{last}")
        }
    });
    // A setup that only repeats what's there asks nothing.
    let shown = f.ok(&["guide", "the same as it is"]);
    assert!(shown.contains("In shop now: qwen (lead), bob (worker). Skills: none."), "{shown}");
    assert!(!shown.contains("Type yes"), "{shown}");
    // A new card does, and bobs says which one, what it runs on, and who would work there.
    let shown = f.ok(&["guide", "add a helper"]);
    assert!(shown.contains("The card helper would be added. It runs on spare."), "{shown}");
    assert!(shown.contains("The team in shop would be: qwen (lead), bob (worker), helper (worker)."), "{shown}");
    assert!(shown.contains("Type yes to go ahead"), "{shown}");
    assert_eq!(f.ok(&["cards"]).lines().count(), 2, "nothing is added before the yes");
    let shown = f.ok(&["guide", "yes"]);
    assert!(shown.contains("Added the card helper: spare.") && shown.contains("In shop now: qwen (lead)"), "{shown}");
    assert_eq!(f.ok(&["cards"]).lines().count(), 3);
}

#[test]
fn a_draft_whose_card_is_there_by_now_needs_no_card_line() {
    let (_spare, url) = on_a_port();
    let (in_the_answer, add_it) = (url.clone(), url);
    let f = guided(move |top, last| {
        if last.starts_with("a helper, please") {
            format!("ADD helper: {in_the_answer} spare\nPROJECT helper-shop: {top}/deep/helpers\nCARDS qwen (lead), helper (worker)")
        } else if last.starts_with("not yet") {
            "Fine.".into()
        } else if last.starts_with("the helper, then") {
            "PROJECT helper-shop".into()
        } else {
            panic!("{last}")
        }
    });
    let shown = f.ok(&["guide", "a helper, please"]);
    assert!(shown.contains("The card helper would be added. It runs on spare."), "{shown}");
    assert!(shown.contains("The team in helper-shop would be: qwen (lead), helper (worker)."), "{shown}");
    assert!(shown.contains("The skills in helper-shop would be: none."), "{shown}");
    f.ok(&["guide", "not yet"]);
    // The owner adds that card by hand meanwhile.
    f.ok(&["card", "add", &add_it, "helper", "--model", "spare"]);
    // The guide writes its setup again, leaving everything out: the card is there, so its line isn't needed.
    let shown = f.ok(&["guide", "the helper, then"]);
    assert!(shown.contains(&format!("helper-shop is ready, in {}/deep/helpers", f.top.display())), "{shown}");
    assert!(shown.contains("Working there: qwen (lead), helper (worker). Skills: none."), "{shown}");
}

#[test]
fn the_owner_says_how_much_context_a_model_has_if_its_server_does_not() {
    let (_spare, url) = on_a_port();
    let f = guided(move |_, last| {
        if last.starts_with("a helper on that one") {
            format!("ADD helper: {url} spare-nc CONTEXT")
        } else if last.contains("ask your owner and write it last") {
            "How many tokens of context did you load it with?".into()
        } else {
            format!("ADD helper: {url} spare-nc 9000")
        }
    });
    let shown = f.ok(&["guide", "a helper on that one"]);
    assert!(shown.contains("doesn't say how much context spare-nc has") && shown.contains("How many tokens"), "{shown}");
    let shown = f.ok(&["guide", "9000"]);
    assert!(shown.contains("The card helper would be added. It runs on spare-nc."), "{shown}");
    assert_eq!(f.ok(&["cards"]).lines().count(), 2);
    f.ok(&["guide", "yes"]);
    let cards = f.ok(&["cards"]);
    assert!(cards.contains("helper  spare-nc at ") && cards.contains("9000 tokens of context"), "{cards}");
}

#[test]
fn a_yes_does_nothing_to_a_project_that_changed_while_bobs_waited() {
    let (_spare, url) = on_a_port();
    let (in_the_answer, add_it) = (url.clone(), url);
    let f = guided(move |_, last| {
        if last.starts_with("make bob a reviewer") {
            "PROJECT shop\nCARDS qwen (lead), bob (reviewer)".into()
        } else if last.starts_with("a helper too") {
            format!("ADD helper: {in_the_answer} spare\nPROJECT shop\nCARDS qwen (lead), bob (researcher), helper (worker)")
        } else {
            "PROJECT shop\nCARDS qwen (lead)".into()
        }
    });
    let shown = f.ok(&["guide", "make bob a reviewer"]);
    assert!(shown.contains("The team in shop would be: qwen (lead), bob (reviewer)."), "{shown}");
    // The owner changes the shop by hand meanwhile, so the yes is not to what's there any more.
    f.ok(&["role", "bob", "researcher", "--project", "shop"]);
    let why = f.fails(&["guide", "yes"]);
    assert!(why.contains("shop changed while bobs waited"), "{why}");
    assert_eq!(f.ok(&["roles"]), "qwen  lead  priority 10\nbob  researcher  priority 10\n");

    // A card that came by hand meanwhile can't be added again.
    let shown = f.ok(&["guide", "a helper too"]);
    assert!(shown.contains("The card helper would be added. It runs on spare."), "{shown}");
    f.ok(&["card", "add", &add_it, "helper", "--model", "spare"]);
    let why = f.fails(&["guide", "yes"]);
    assert!(why.contains("there's already a card called helper"), "{why}");

    // And a project that's gone isn't made again behind the owner's back.
    let shown = f.ok(&["guide", "off with bob"]);
    assert!(shown.contains("The team in shop would be: qwen (lead)."), "{shown}");
    f.ok(&["project", "remove", "shop"]);
    let why = f.fails(&["guide", "yes"]);
    assert!(why.contains("there's no project shop any more"), "{why}");
    assert_eq!(f.ok(&["projects"]).lines().count(), 0);
}

#[test]
fn a_setup_whose_cards_cannot_be_stored_leaves_no_project_behind() {
    let (_spare, url) = on_a_port();
    let f = guided(move |top, last| {
        if last.starts_with("a helper too") {
            format!("ADD helper: {url} spare\nPROJECT helper-home: {top}/helper-home\nCARDS qwen (lead), helper (worker)")
        } else {
            "ok".into()
        }
    });
    let shown = f.ok(&["guide", "a helper too"]);
    assert!(shown.contains("Type yes to go ahead"), "{shown}");
    // The board can't write its list of cards while this folder is in the way.
    let cards = f.top.join("home/config/cards.json");
    fs::remove_file(&cards).unwrap();
    fs::create_dir(&cards).unwrap();
    let why = f.fails(&["guide", "yes"]);
    assert!(why.contains("It failed"), "{why}");
    // So nothing is left half done: there's no project that names a card which isn't there.
    assert_eq!(f.ok(&["projects"]).lines().count(), 1);
    assert_eq!(f.ok(&["cards"]).lines().count(), 2);
    assert!(!f.top.join("helper-home").exists());
}

#[test]
fn a_card_alone_needs_a_yes_too() {
    let (_spare, url) = on_a_port();
    let f = guided(move |_, last| if last.starts_with("a helper") { format!("ADD helper: {url} spare") } else { "Fine.".into() });
    let shown = f.ok(&["guide", "a helper"]);
    assert!(shown.contains("The card helper would be added. It runs on spare. Type yes to go ahead"), "{shown}");
    assert_eq!(f.ok(&["cards"]).lines().count(), 2);
    // Clearing the chat takes the question away, so there's nothing to say yes to.
    let cleared = ask(&f, &json!({"do": "clear", "project": "@guide", "card": "everyone"}));
    assert!(cleared["error"].is_null(), "{cleared}");
    assert!(f.ok(&["guide", "yes"]).contains("Fine."));
    // So does switching the guide off.
    f.ok(&["guide", "a helper"]);
    f.ok(&["mode", "bare"]);
    assert!(f.ok(&["guide", "yes"]).contains("Fine."));
    f.ok(&["guide", "a helper"]);
    assert!(f.ok(&["guide", "yes"]).contains("Added the card helper: spare."));
    assert_eq!(f.ok(&["cards"]).lines().count(), 3);
}

#[test]
fn the_first_message_of_a_draft_is_sent_even_if_no_yes_is_needed_any_more() {
    let f = guided(|top, last| {
        if last.starts_with("sort my photos") {
            format!("PROJECT photos: {top}/photos\nCARDS qwen (lead)\nFIRST Sort the photos.")
        } else {
            format!("PROJECT photos: {top}/empty")
        }
    });
    fs::create_dir(f.top.join("photos")).unwrap();
    fs::write(f.top.join("photos/a.jpg"), "x").unwrap();
    assert!(f.ok(&["guide", "sort my photos"]).contains("There are files in "));
    assert!(f.ok(&["guide", "in an empty folder, please"]).contains("photos is ready"));
    f.wait_until_idle();
    assert!(f.ok(&["watch", "--project", "photos", "--run", "1"]).contains("got: Sort the photos."));
}

#[test]
fn a_yes_is_only_to_what_bobs_asked() {
    let f = guided(|top, last| {
        if last.starts_with("a new one") {
            format!("ADD helper: nothing\nPROJECT new: {top}/new\nCARDS qwen (lead)")
        } else if last.contains("isn't on the list") || last.starts_with("again") {
            assert!(!last.starts_with("again") || last.contains("PROJECT shop") && last.contains("CARDS qwen (lead)"), "{last}");
            "PROJECT shop\nCARDS qwen (lead)".into()
        } else {
            panic!("{last}")
        }
    });
    let ask = "The team in shop would be: qwen (lead). Type yes";
    assert!(f.ok(&["guide", "a new one"]).contains(ask));
    f.ok(&["role", "bob", "reviewer"]);
    assert!(f.fails(&["guide", "yes"]).contains("shop changed while bobs waited"));
    // It's a draft again after that, so the guide still knows what it was about.
    assert!(f.ok(&["guide", "again"]).contains(ask));
    assert!(f.ok(&["guide", "yes"]).contains("In shop now: qwen (lead)."));
}

#[test]
fn files_that_came_after_the_question_are_asked_about() {
    let (_spare, url) = on_a_port();
    let f = guided(move |top, _| format!("ADD helper: {url} spare\nPROJECT notes: {top}/notes\nCARDS qwen (lead), helper (worker)"));
    let shown = f.ok(&["guide", "notes, with a helper"]);
    assert!(shown.contains("notes would be a new project in ") && !shown.contains("There are files in "), "{shown}");
    fs::create_dir(f.top.join("notes")).unwrap();
    fs::write(f.top.join("notes/mine.txt"), "x").unwrap();
    assert!(f.ok(&["guide", "yes"]).contains("There are files in "));
    assert_eq!((f.ok(&["projects"]).lines().count(), f.ok(&["cards"]).lines().count()), (1, 2));
    assert!(f.ok(&["guide", "yes"]).contains("notes is ready"));
}

#[test]
fn a_newer_setup_takes_the_place_of_an_older_question() {
    let f = guided(|top, last| {
        if last.starts_with("sort my photos") {
            std::thread::sleep(Duration::from_millis(700));
            format!("PROJECT photos: {top}/photos\nCARDS qwen (lead)")
        } else if last.starts_with("no, a blog") {
            format!("PROJECT blog: {top}/blog\nCARDS qwen (lead)")
        } else {
            "Yes to what?".into()
        }
    });
    fs::create_dir(f.top.join("photos")).unwrap();
    fs::write(f.top.join("photos/a.jpg"), "x").unwrap();
    // The owner changes their mind while the guide is still busy with the first message.
    let mut busy = f.command(&["guide", "sort my photos"]).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
    f.wait(false);
    assert!(f.ok(&["guide", "no, a blog"]).contains("blog is ready"));
    busy.wait().unwrap();
    assert!(f.ok(&["guide", "yes"]).contains("Yes to what?"));
    assert!(!f.ok(&["projects"]).contains("photos"));
}

#[test]
fn a_message_sent_before_the_question_is_no_answer_to_it() {
    use std::os::unix::fs::PermissionsExt;
    // A program reads what the owner wrote meanwhile only after its answer, when bobs has asked already.
    let f = Fixture::new(|_, to| say(to, "ok"));
    let (script, photos) = (f.top.join("claude"), f.top.join("photos"));
    fs::create_dir(&photos).unwrap();
    fs::write(photos.join("a.jpg"), "x").unwrap();
    let said = |text: &str| format!(r#"printf '%s\n' '{{"type":"result","subtype":"success","is_error":false,"result":"{text}"}}'"#);
    let text = format!(
        "#!/bin/sh\nasked=$(cat)\necho \"$asked\" >> {0}/asked\nif [ -e {0}/more ]; then {2}; else touch {0}/more; sleep 0.7; {1}; fi\n",
        f.top.display(),
        said(&format!("PROJECT photos: {}\\nCARDS claude (lead)", photos.display())),
        said("Fine."),
    );
    fs::write(&script, text).unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    f.ok(&["card", "remove", "qwen"]);
    f.ok(&["card", "add", "claude", "--program", script.to_str().unwrap()]);
    let mut busy = f.command(&["guide", "sort my photos"]).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
    f.wait(false);
    f.ok(&["guide", "no thanks"]);
    busy.wait().unwrap();
    let asked = fs::read_to_string(f.top.join("asked")).unwrap();
    assert!(asked.contains("no thanks\n\n(Your owner's message ends here, and this is from bobs. Nothing has been set up yet."), "{asked}");
    f.ok(&["guide", "yes"]);
    assert_eq!(f.ok(&["projects"]).lines().count(), 1);
}

#[test]
fn a_setup_that_fails_leaves_no_new_card_behind() {
    let (_spare, url) = on_a_port();
    let f = guided(move |_, _| format!("ADD helper: {url} spare\nPROJECT shop"));
    assert!(f.ok(&["guide", "a helper"]).contains("Type yes to go ahead"));
    // The board can't write its list of projects while this folder is in the way.
    let projects = f.top.join("home/config/projects.json");
    fs::remove_file(&projects).unwrap();
    fs::create_dir(&projects).unwrap();
    assert!(f.fails(&["guide", "yes"]).contains("It failed"));
    assert_eq!(f.ok(&["cards"]).lines().count(), 2);
    assert_eq!(f.ok(&["roles"]), "qwen  lead  priority 10\nbob  worker  priority 10\n");
}

#[test]
fn a_folder_that_cannot_be_looked_into_is_asked_about() {
    use std::os::unix::fs::PermissionsExt;
    let f = guided(|top, last| {
        // Written in a roundabout way, it's still that folder.
        let folder = if last.starts_with("notes") { "locked" } else { "gone/../locked" };
        format!("PROJECT notes: {top}/{folder}\nCARDS qwen (lead)")
    });
    let locked = f.top.join("locked");
    fs::create_dir(&locked).unwrap();
    fs::write(locked.join("mine.txt"), "x").unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    assert!(f.ok(&["guide", "notes"]).contains("There are files in "));
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(f.ok(&["guide", "the other way"]).contains("There are files in ") && !f.top.join("gone").exists());
}

#[test]
fn a_folder_that_cannot_be_is_refused_before_bobs_asks() {
    let (_spare, url) = on_a_port();
    let f = guided(move |top, last| {
        let folder = if last.starts_with("behind a link") || last.contains("overlaps") { "link/sub" } else { "home/data/sub" };
        format!("ADD helper: {url} spare\nPROJECT sub: {top}/{folder}\nCARDS qwen (lead)")
    });
    std::os::unix::fs::symlink(f.top.join("shop"), f.top.join("link")).unwrap();
    assert!(f.fails(&["guide", "behind a link"]).contains("overlaps with the project shop"));
    assert!(f.fails(&["guide", "with bobs' own files"]).contains("own files"));
    assert!(!f.top.join("shop/sub").exists() && !f.top.join("home/data/sub").exists());
    // By hand, too, and in a roundabout way.
    for (folder, why) in [("gone/../shop/sub", "overlaps"), ("gone/../home/data/sub", "own files"), ("link/../shop/./sub", "overlaps")] {
        let project = json!({"name": "sub", "folder": f.top.join(folder), "off": [], "seats": {}, "skills": [], "skills_off": []});
        let said = ask(&f, &json!({"do": "add_project", "project": project, "create": true})).to_string();
        assert!(said.contains(why), "{folder}: {said}");
    }
    assert!(!f.top.join("shop/sub").exists() && !f.top.join("home/data/sub").exists() && !f.top.join("gone").exists());
    assert_eq!((f.ok(&["projects"]).lines().count(), f.ok(&["cards"]).lines().count()), (1, 2));
}

#[test]
fn a_draft_can_go_ahead_without_its_first_message() {
    let f = guided(|top, last| {
        let first = if last.starts_with("sort my photos") { "Sort them." } else { "none" };
        format!("PROJECT photos: {top}/photos\nCARDS qwen (lead)\nFIRST {first}")
    });
    fs::create_dir(f.top.join("photos")).unwrap();
    fs::write(f.top.join("photos/a.jpg"), "x").unwrap();
    f.ok(&["guide", "sort my photos"]);
    f.ok(&["guide", "only make the project"]);
    assert!(f.ok(&["guide", "yes"]).contains("photos is ready"));
    f.wait_until_idle();
    let events = fs::read_to_string(f.top.join("home/data/projects/photos/events.jsonl")).unwrap_or_default();
    assert!(!events.contains("asked"), "{events}");
}

#[test]
fn a_project_is_set_up_in_its_folder_even_behind_a_link() {
    let f = guided(|top, last| {
        if last.starts_with("tidy it") {
            format!("PROJECT shop: {top}/link\nCARDS qwen (lead), bob (worker)")
        } else {
            format!("PROJECT shop: {top}/not-there\nCARDS qwen (lead), bob (worker)")
        }
    });
    std::os::unix::fs::symlink(f.top.join("shop"), f.top.join("link")).unwrap();
    // The folder the shop is in, behind a link, is the same folder.
    let shown = f.ok(&["guide", "tidy it"]);
    assert!(shown.contains("In shop now: qwen (lead), bob (worker)"), "{shown}");
    // A folder that isn't there at all is another one, and is still refused.
    let why = f.fails(&["guide", "somewhere else"]);
    let already = format!("shop is there already, in {}/shop", f.top.display());
    assert!(why.contains(&already), "{why}");
    assert_eq!(f.ok(&["projects"]).lines().count(), 1);
}

#[test]
fn the_board_starts_the_way_you_want() {
    let f = Fixture::new(|_, to| say(to, "ok"));
    assert_eq!(f.ok(&["mode"]), "bare\n");
    f.ok(&["mode", "guided"]);
    f.ok(&["shutdown"]);
    assert_eq!(f.ok(&["mode"]), "guided\n");
    assert!(f.fails(&["mode", "other"]).contains("only guided and bare"));
}

#[test]
fn any_agent_that_speaks_the_protocol_can_be_a_card() {
    let f = Fixture::new(|_, to| say(to, "ok"));
    let program = f.top.join("goose");
    let script = r#"#!/bin/bash
modes='[{"id":"mode","category":"mode","currentValue":"ask","options":[{"value":"ask"},{"value":"auto"},{"value":"plan"}]}]'
while read -r line; do
  [[ $line =~ \"id\":([0-9]+) ]] && id=${BASH_REMATCH[1]}
  case $line in
    *'"initialize"'*) result='{"agentCapabilities":{"loadSession":true}}' ;;
    *'"session/new"'*) result="{\"sessionId\":\"s-1\",\"configOptions\":$modes}"; mode=new ;;
    *'"session/load"'*) result="{\"configOptions\":$modes}"; mode=old ;;
    *set_config_option*) [[ $line =~ \"value\":\"([a-z]+)\" ]]; mode+=" ${BASH_REMATCH[1]}"; result='{}' ;;
    *'"session/prompt"'*)
      echo "{\"method\":\"session/update\",\"params\":{\"update\":{\"sessionUpdate\":\"agent_message_chunk\",\"content\":{\"text\":\"$1, $mode\"}}}}"
      result='{"stopReason":"end_turn"}' ;;
  esac
  echo "{\"id\":$id,\"result\":$result}"
done
"#;
    fs::write(&program, script).unwrap();
    fs::set_permissions(&program, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let program = program.to_str().unwrap();
    let add = ["card", "add", "acp", "duck", "--mode", "auto", "--look-mode", "plan", "--", program, "--acp"];
    assert!(f.ok(&add).contains("added duck: goose"));
    assert!(f.ok(&["cards"]).contains(&format!("duck  goose, started with `{program} --acp`, mode auto, or plan if it may only look")));
    assert!(f.ok(&["send", "duck", "hello"]).ends_with("--acp, new auto\n"));
    // Not the lead, so it can only look. That chat is another one.
    assert!(f.ok(&["send", "everyone", "hello"]).contains("--acp, new plan"));
    assert!(f.ok(&["send", "duck", "again"]).ends_with("--acp, old auto\n"));
    assert!(f.ok(&["doctor"]).contains("duck: ok"));

    let fails = |more: &[&str]| f.fails(&[&["card", "add"], more].concat());
    assert!(fails(&["acp", "duck"]).contains("the command that starts it"));
    assert!(fails(&["acp", "swan", "nowhere-to-be-found"]).contains("isn't installed"));
    assert!(fails(&["acp", "swan", "--mode", "auto", program]).contains("or neither"));
    assert!(fails(&["acp", "swan", "--vision", program]).contains("only --model"));
    assert!(fails(&["codex", "--mode", "auto"]).contains("added with acp"));
}
