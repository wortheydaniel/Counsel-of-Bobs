//! Runs the program itself, with a pretend ACP harness (`fake_acp`) and a pretend Claude Code, in a folder of its own.

mod common;

use common::write_program;
use serde_json::{Value, json};
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread;
use std::time::{Duration, Instant};

struct Desk {
    top: PathBuf,
    act: String,
}

impl Drop for Desk {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.top);
    }
}

fn ensure_fake_acp() -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    if let Some(found) = exe.ancestors().find_map(|p| {
        let cand = p.join("examples/fake_acp");
        cand.is_file().then_some(cand)
    }) {
        return found;
    }
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let target_dir = exe.ancestors().find(|p| p.file_name().is_some_and(|n| n == "target")).unwrap_or(&manifest);
    let bin = target_dir.join("debug/examples/fake_acp");
    if bin.is_file() {
        return bin;
    }
    let status = Command::new(env!("CARGO"))
        .args(["build", "--example", "fake_acp", "--offline", "--locked"])
        .current_dir(&manifest)
        .status()
        .unwrap();
    assert!(status.success(), "failed to build fake_acp example");
    bin
}

/// A pretend Claude Code that writes down how it was started, and what came through the pipe.
const CLAUDE: &str = r#"set -- "$@" "$(cat)"; printf '%s\n' "$@" >> "$HOME/claude_args"; echo ---- >> "$HOME/claude_args"
case "$*" in *"--resume old"*) echo "No conversation found with session ID: old" >&2; exit 1 ;; esac
case "$*" in *"be quiet"*) said=PASS ;; *) said="Done, boss." ;; esac
echo '{"type":"system","subtype":"init","model":"claude-test-1"}'
echo "{\"type\":\"result\",\"is_error\":false,\"result\":\"$said\",\"session_id\":\"s1\"}""#;

impl Desk {
    fn new(act: &str) -> Self {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let name = format!("bobs-program-{}-{}", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed));
        let desk = Desk { top: std::env::temp_dir().canonicalize().unwrap().join(name), act: act.into() };
        let fake_acp = ensure_fake_acp();
        for name in ["hermes", "agy"] {
            if name == "hermes" {
                desk.program(name, &format!("#!/bin/sh\nexec '{}' \"$@\"\n", fake_acp.display()));
            } else {
                desk.program(name, &format!("#!/bin/sh\nFAKE_ACP_WHO='{name}' exec '{}' \"$@\"\n", fake_acp.display()));
            }
        }
        desk.program("claude", &format!("#!/bin/sh\n{CLAUDE}\n"));
        desk.write("ws/bobs/watcher_prompt.md", include_str!("../builtin/watcher_prompt.md"));
        desk.write("ws/bobs/rules/mine.md", "RULE: dates are written out");
        desk.settings(json!({}));
        desk
    }

    fn settings(&self, qwen: Value) {
        let mut agent = json!({"name": "qwen", "harness": "hermes", "profile": "qwen", "role": "files"});
        agent.as_object_mut().unwrap().extend(qwen.as_object().unwrap().clone());
        let settings = json!({
            "owner": "Alex",
            "reviewer": "checker",
            "agents": [
                {"name": "claude", "harness": "claude"},
                agent,
                {"name": "antigravity", "harness": "agy", "mode": ""},
                {"name": "checker", "harness": "hermes", "profile": "checker"}
            ]
        });
        self.write("ws/bobs/settings.json", &settings.to_string());
    }

    fn path(&self, name: &str) -> PathBuf {
        self.top.join(name)
    }

    fn root(&self, name: &str) -> PathBuf {
        self.path("ws/bobs").join(name)
    }

    fn write(&self, name: &str, text: &str) {
        fs::create_dir_all(self.path(name).parent().unwrap()).unwrap();
        fs::write(self.path(name), text).unwrap();
    }

    fn program(&self, name: &str, script: &str) {
        fs::create_dir_all(self.path("home/bin")).unwrap();
        write_program(&self.path(&format!("home/bin/{name}")), script);
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_bobs"));
        command
            .env("HOME", self.path("home"))
            .env("BOBS_HOME", self.root(""))
            .env("FAKE_ACP_ACT", &self.act)
            .env("PATH", format!("{}:/usr/bin:/bin", self.path("home/bin").display()))
            .env_remove("OPENROUTER_API_KEY")
            .current_dir(&self.top);
        command
    }

    fn run(&self, args: &[&str]) -> (i32, String) {
        let Output { status, stdout, stderr } = self.command().args(args).output().unwrap();
        (status.code().unwrap_or(-1), String::from_utf8_lossy(&stdout).into_owned() + &String::from_utf8_lossy(&stderr))
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.root(name)).unwrap_or_default()
    }

    fn card(&self, agent: &str, key: &str) -> String {
        let card = self.read(&format!("dashboard/status/{agent}.txt"));
        card.lines().find_map(|l| l.strip_prefix(&format!("{key}="))).unwrap_or("").to_string()
    }

    fn asked(&self) -> Vec<Value> {
        let all = fs::read_to_string(self.path("home/asked.jsonl")).unwrap_or_default();
        all.lines().map(|l| serde_json::from_str(l).unwrap()).collect()
    }

    fn prompt(&self, n: usize) -> String {
        self.asked()[n]["prompt"].as_str().unwrap().to_string()
    }

    fn claude_args(&self) -> String {
        fs::read_to_string(self.path("home/claude_args")).unwrap_or_default()
    }

    fn meanwhile(&self, args: &[&str], ready: impl Fn() -> bool, act: impl FnOnce()) -> (i32, String) {
        let child = self.command().args(args).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        wait_for(ready);
        act();
        let start = Instant::now();
        let done = child.wait_with_output().unwrap();
        assert!(start.elapsed().as_secs() < 25, "it reacts within seconds");
        (done.status.code().unwrap_or(-1), String::from_utf8_lossy(&done.stdout).into_owned() + &String::from_utf8_lossy(&done.stderr))
    }
}

fn wait_for(ready: impl Fn() -> bool) {
    let start = Instant::now();
    while !ready() {
        assert!(start.elapsed().as_secs() < 30, "it never got that far");
        thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn a_job_goes_from_start_to_finish() {
    let desk = Desk::new("job_fill");
    desk.settings(json!({"model": "model-b", "notes": ["../qwen_notes.md", "missing.md"], "about": "You like lists."}));
    desk.write("ws/qwen_notes.md", "NOTE: the printer is upstairs");
    desk.write("ws/bobs/private/qwen.md", "Only Qwen knows this");
    desk.write("ws/bobs/qwen/jobs/fill/task.txt", "Fill the table");
    let (code, out) = desk.run(&["qwen", "fill"]);
    assert_eq!((code, out.as_str()), (0, "DONE\nAll steps are done.\nLESSON: check the totals twice\n"));
    assert_eq!(desk.read("qwen/jobs/fill/work/out.txt"), "made\n");
    assert_eq!(
        (desk.card("qwen", "state"), desk.card("qwen", "job"), desk.card("qwen", "chunk")),
        ("DONE".into(), "fill".into(), "1".into())
    );
    assert_eq!(desk.card("qwen", "log"), "qwen/jobs/fill/qwen_log.md");
    let log = desk.read("qwen/jobs/fill/qwen_log.md");
    for part in [
        "Fill the table",
        "**Qwen:** I'll make it.",
        "```bash\necho made > out.txt; echo printed\n```",
        "```\nprinted\n```",
        "asked to go on",
    ] {
        assert!(log.contains(part), "{part} isn't in {log}");
    }
    assert_eq!(desk.read("qwen/jobs/fill/qwen_context.txt"), "1001 tokens used of 200000\n");
    assert_eq!(desk.read("dashboard/status/qwen.model"), "own:model-b in Hermes\n");
    let stream = desk.read("dashboard/stream/qwen.log");
    for part in ["· job: fill ---", "  hm", "▸ $ echo made > out.txt; echo printed"] {
        assert!(stream.contains(part), "{part} isn't in {stream}");
    }
    assert!(!stream.contains("The file is there."), "what it answers is in the log: {stream}");
    assert!(desk.read("notes/inbox.md").contains("\tqwen\tfill\tcheck the totals twice"));
    let (first, second) = (desk.prompt(0), desk.prompt(1));
    for part in [
        "You are Qwen, Alex's helper. You like lists.",
        "RULE: dates",
        "NOTE: the printer",
        "Only Qwen knows",
        "- Checker",
        "Runs on model-b in Hermes.",
        "# The job\n\nFill",
    ] {
        assert!(first.contains(part), "{part} isn't in {first}");
    }
    assert!(second.starts_with("You stopped without DONE") && !second.contains("RULE"), "it knows the rest: {second}");
    let asked = desk.asked();
    assert_eq!((&asked[0]["model"], &asked[0]["mode"], &asked[0]["who"]), (&json!("own:model-b"), &json!("session"), &json!("qwen")));
    assert!(asked[0]["folder"].as_str().unwrap().ends_with("qwen/jobs/fill/work") && asked[0]["session"] == asked[1]["session"]);
    assert_eq!(desk.run(&["qwen", "fill", "-"]), (0, "already done\n".into()));
    desk.run(&["send", "qwen", "one more row"]);
    assert_eq!(desk.run(&["qwen", "fill"]).0, 0);
    assert!(desk.prompt(2).ends_with("one more row") && desk.card("qwen", "chunk") == "2");
    desk.write("more.txt", "And a title");
    assert_eq!(desk.run(&["qwen", "fill", "more.txt"]).1, "DONE\nAdded it.\n");
    assert_eq!(desk.prompt(3), "And a title");
    assert_eq!(desk.asked().len(), 4);
}

#[test]
fn a_job_can_be_blocked_and_answered() {
    let desk = Desk::new("blocked_map");
    desk.write("task.txt", "Draw it");
    assert_eq!(desk.run(&["checker", "map", "task.txt"]).0, 3);
    assert_eq!((desk.card("checker", "state"), desk.card("checker", "note")), ("BLOCKED".into(), "BLOCKED - which map?".into()));
    assert_eq!(desk.run(&["checker", "map", "-"]).0, 3);
    desk.run(&["send", "checker", "the south one"]);
    desk.run(&["watch", "--once"]);
    wait_for(|| desk.read("dashboard/inbox/checker.job").contains("south"));
    wait_for(|| desk.card("checker", "state") == "BLOCKED");
    assert_eq!(desk.run(&["checker", "map", "-"]).0, 0);
    assert!(desk.asked().last().unwrap()["prompt"].as_str().unwrap().contains("the south one"));
}

#[test]
fn going_in_circles_ends_a_job() {
    let desk = Desk::new("loop_stuck");
    desk.write("task.txt", "x");
    for (who, why) in [("qwen", "it kept doing the same thing: $ echo same"), ("checker", "it kept repeating the same words")] {
        let (code, out) = desk.run(&[who, "x", "task.txt"]);
        assert!(code == 3 && out.contains(why), "{code} {out}");
    }
    let asked = desk.asked();
    assert_eq!(asked.len(), 6, "each was told twice");
    assert!(desk.prompt(1).contains("do something different"));
    let desk = Desk::new("empty");
    desk.write("task.txt", "x");
    let (code, out) = desk.run(&["qwen", "x", "task.txt"]);
    assert!(code == 3 && out.contains("keeps sending empty replies"), "{code} {out}");
}

#[test]
fn you_are_asked_before_something_dangerous() {
    for (said, want) in [("yes, go on", "allowed: true"), ("no", "allowed: false")] {
        let desk = Desk::new("may_rm");
        desk.write("task.txt", "Clean up");
        let asks = || desk.card("qwen", "note").starts_with("ASKS YOU");
        let (code, out) = desk.meanwhile(&["qwen", "clean", "task.txt"], asks, || {
            assert!(desk.run(&["--once"]).1.contains("ASKS YOU: may I do this? yes or no: $ rm -rf old"));
            desk.run(&["send", "qwen", said]);
        });
        assert!(code == 0 && out.contains(want), "{code} {out}");
        assert!(desk.read("dashboard/chat/qwen.md").contains("Qwen: May I do this?\n$ rm -rf old"));
    }
    for (approve, want) in [("yes", "allowed: true"), ("no", "allowed: false")] {
        let desk = Desk::new("may_rm");
        desk.settings(json!({"approve": approve}));
        desk.write("task.txt", "Clean up");
        assert!(desk.run(&["qwen", "clean", "task.txt"]).1.contains(want));
    }
}

#[test]
fn a_yes_is_only_for_once_and_nothing_you_write_meanwhile_is_lost() {
    let desk = Desk::new("may_rm_remember");
    desk.write("task.txt", "Clean up");
    let mut command = desk.command();
    let child = command.args(["qwen", "clean", "task.txt"]).env("AGENT_FEATURES", "always").stdout(Stdio::piped()).spawn().unwrap();
    wait_for(|| desk.card("qwen", "note").starts_with("ASKS YOU"));
    desk.run(&["send", "qwen", "the title"]);
    desk.run(&["send", "qwen", "yes"]);
    let out = String::from_utf8(child.wait_with_output().unwrap().stdout).unwrap();
    assert!(out.contains("allowed: false"), "the harness only offered to allow it for ever: {out}");
    assert_eq!(desk.run(&["take", "qwen"]).1.trim(), "the title");
}

#[test]
fn an_agent_does_one_job_at_a_time() {
    let desk = Desk::new("wait_and_stop");
    desk.write("task.txt", "Wait");
    let on = || desk.root("claude/jobs/a/work/on").exists();
    let settings = json!({"agents": [{"name": "claude", "harness": "acp", "command": ["hermes"]}]});
    desk.write("ws/bobs/settings.json", &settings.to_string());
    let (code, _) = desk.meanwhile(&["claude", "a", "task.txt"], on, || {
        let (code, out) = desk.run(&["claude", "b", "task.txt"]);
        assert!(code == 1 && out.contains("Claude is already working on a"), "{out}");
        desk.run(&["send", "claude", "/stop"]);
        desk.run(&["watch", "--once"]);
    });
    assert_eq!((code, desk.asked().len()), (2, 1));
}

#[test]
fn a_message_reaches_an_agent_in_the_middle_of_a_job() {
    for (features, prompts) in [("steer resume", 1), ("resume", 2), ("steer refuse resume", 2)] {
        let desk = Desk::new("steer_wait");
        desk.write("task.txt", "Wait");
        let mut command = desk.command();
        let child = command.args(["qwen", "wait", "task.txt"]).env("AGENT_FEATURES", features).stdout(Stdio::piped()).spawn().unwrap();
        wait_for(|| desk.root("qwen/jobs/wait/work/on").exists());
        desk.run(&["send", "qwen", "use blue"]);
        let out = String::from_utf8(child.wait_with_output().unwrap().stdout).unwrap();
        assert!(out.starts_with("DONE\nheard") && out.contains("use blue"), "{out}");
        assert_eq!(desk.asked().len(), prompts);
        assert_eq!(desk.run(&["take", "qwen"]).1, "");
    }
}

#[test]
fn a_lost_conversation_starts_again_with_the_task() {
    let desk = Desk::new("lost_session");
    desk.write("task.txt", "Draw it");
    assert_eq!(desk.run(&["qwen", "map", "task.txt"]).0, 3);
    fs::remove_dir_all(desk.path("home/sessions")).unwrap();
    desk.write("answer.txt", "here");
    assert_eq!(desk.run(&["qwen", "map", "answer.txt"]).0, 0);
    let prompt = desk.prompt(1);
    assert!(
        prompt.contains("# The job\n\nDraw it\n\nhere") && prompt.contains("RULE: dates") && prompt.contains("qwen_log.md"),
        "{prompt}"
    );
}

#[test]
fn hermes_goes_on_after_the_computer_went_down() {
    let desk = Desk::new("discard_recovery");
    desk.write("task.txt", "x");
    let (code, out) = desk.run(&["qwen", "x", "task.txt"]);
    assert!(code == 0 && out.contains("without [\"a-1\", \"a-2\"]"), "{code} {out}");
}

#[test]
fn a_harness_that_fails_pauses_the_job_and_says_why() {
    let desk = Desk::new("fail_no_server");
    desk.write("task.txt", "x");
    let (code, out) = desk.run(&["qwen", "x", "task.txt"]);
    assert!(code == 2 && out.contains("hermes: Internal error: no model server; go on with -"), "{code} {out}");
    assert_eq!(desk.card("qwen", "state"), "WAITING");
    desk.settings(json!({"model": "model-z"}));
    let (_, out) = desk.run(&["qwen", "x", "-"]);
    assert!(out.contains("hermes has no model called model-z, or more than one. It has: own:model-a, own:model-b"), "{out}");
    desk.program("hermes", "#!/bin/sh\necho 'out of order' >&2; exit 1\n");
    assert!(desk.run(&["qwen", "x", "-"]).1.contains("hermes ended: out of order"));
    fs::remove_file(desk.path("home/bin/hermes")).unwrap();
    assert!(desk.run(&["qwen", "x", "-"]).1.contains("hermes isn't installed"));
}

#[test]
fn an_agent_that_you_add_needs_nothing_else() {
    let desk = Desk::new("kim_hello");
    let fake_acp = ensure_fake_acp();
    desk.program("kim-cli", &format!("#!/bin/sh\nFAKE_ACP_WHO='kim-cli' exec '{}' \"$@\"\n", fake_acp.display()));
    let settings = json!({"agents": [{"name": "kim", "harness": "acp", "command": ["kim-cli", "--acp"], "role": "everything"}]});
    desk.write("ws/bobs/settings.json", &settings.to_string());
    desk.write("task.txt", "x");
    assert_eq!(desk.run(&["kim", "x", "task.txt"]), (0, "DONE\nkim-cli here\n".into()));
    // First agent leads even without explicit `lead` in settings.
    desk.run(&["send", "group", "hello all"]);
    assert_eq!(desk.run(&["watch", "--once"]).0, 0);
    assert!(desk.read("dashboard/chat/group.md").contains("Kim: kim-cli here"));
    assert!(desk.prompt(1).contains("The bobs watcher started you"));
    let (code, out) = desk.run(&["doctor"]);
    assert!(code == 0 && out.contains("✓ Kim: pretend 9, model own:model-a, mode ask"), "{out}");
}

#[test]
fn claude_gets_long_text_whole() {
    let desk = Desk::new("");
    desk.write("ws/bobs/claude/jobs/a/task.txt", "build it");
    assert_eq!(desk.run(&["claude", "a", "task.txt"]).0, 0);
    let fixes = format!("- first {}the end", "word ".repeat(60_000));
    desk.write("ws/bobs/claude/jobs/a/fixes.txt", &fixes);
    let (code, out) = desk.run(&["claude", "a", "fixes.txt"]);
    assert_eq!(code, 0, "{out}");
    assert!(desk.claude_args().contains(&format!("\n{fixes}\n----\n")));
    desk.program("claude", "#!/bin/sh\necho 'please sign in' >&2; exit 1\n");
    let (_, out) = desk.run(&["claude", "a", "fixes.txt"]);
    assert!(out.contains("please sign in"), "{out}");
}

#[test]
fn the_lead_answers_in_one_conversation() {
    let desk = Desk::new("");
    desk.write("ws/bobs/dashboard/chat/claude_session.txt", "old");
    desk.run(&["send", "claude", "check the deck"]);
    let (code, out) = desk.run(&["watch", "--once"]);
    assert_eq!(code, 0, "{out}");
    assert!(desk.read("dashboard/chat/claude.md").contains("Claude: Done, boss."));
    assert_eq!((desk.read("dashboard/chat/claude_session.txt").as_str(), desk.card("claude", "state").as_str()), ("s1", "IDLE"));
    assert_eq!(desk.read("dashboard/status/claude.model"), "claude-test-1 in Claude Code\n");
    assert_eq!(desk.read("dashboard/chat/.pending.json"), "{}");
    desk.run(&["send", "claude", "and now?"]);
    desk.run(&["watch", "--once"]);
    let args = desk.claude_args();
    assert_eq!((args.matches("----\n").count(), args.matches("--resume\ns1").count()), (3, 1), "a lost conversation is started again");
    assert!(args.contains("The bobs watcher started you") && args.contains("- Qwen: files. Runs on Hermes."));
    assert!(args.contains("--thinking-display\nsummarized\n"), "without it, its thoughts are empty");
    desk.run(&["send", "claude", "/new"]);
    desk.run(&["watch", "--once"]);
    assert_eq!(desk.read("dashboard/chat/claude_session.txt"), "");
}

#[test]
fn everyone_can_work_in_their_own_chat() {
    let desk = Desk::new("chat_lines");
    for n in 1..=2 {
        desk.run(&["send", "antigravity", "add a line"]);
        desk.run(&["watch", "--once"]);
        wait_for(|| desk.read("dashboard/chat/antigravity.md").contains(&format!("Antigravity: agy has {n}")));
        wait_for(|| desk.card("antigravity", "state") == "IDLE");
    }
    let asked = desk.asked();
    assert_eq!(asked[0]["session"], asked[1]["session"], "it remembers");
    assert!(desk.prompt(0).contains("You are Antigravity, Alex's helper") && desk.prompt(1).starts_with("Message from Alex"));
    assert!(asked[0]["folder"].as_str().unwrap().ends_with("antigravity/chat"));
    desk.run(&["clear", "antigravity"]);
    desk.run(&["send", "antigravity", "again"]);
    desk.run(&["watch", "--once"]);
    wait_for(|| desk.asked().len() == 3);
    assert_ne!(desk.asked()[2]["session"], asked[0]["session"], "a fresh one after the chat was cleared");
}

#[test]
fn the_group_answers_and_quiet_ones_stay_quiet() {
    let desk = Desk::new("group_sound_off");
    desk.run(&["send", "group", "sound off, but Claude be quiet"]);
    desk.run(&["stat", "claude", "WAITING", "--job", "other_job", "--note", "mine", "--of", "4"]);
    let before = desk.read("dashboard/status/claude.txt");
    let (code, out) = desk.run(&["watch", "--once"]);
    assert_eq!(code, 0, "{out}");
    let chat = desk.read("dashboard/chat/group.md");
    assert!(chat.contains("Checker: <b>checker</b> here") && chat.contains("Antigravity: <b>agy</b> here"), "{chat}");
    assert!(!chat.contains("Qwen:") && !chat.contains("Claude:"), "{chat}");
    assert_eq!(desk.read("dashboard/status/claude.txt"), before);
    assert!(desk.claude_args().contains("Qwen replied: (nothing to report, stayed quiet)\nAntigravity replied: <b>agy</b> here"));
    desk.run(&["send", "group", "thanks"]);
    desk.run(&["watch", "--once"]);
    let later = desk.asked().into_iter().skip(3).map(|a| a["prompt"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    assert!(later.len() == 3 && later.iter().all(|p| p.contains("You: thanks") && !p.contains("sound off, but")), "{later:?}");
}

#[test]
fn a_restart_loses_nothing() {
    let desk = Desk::new("restart_hello");
    desk.write(
        "ws/bobs/dashboard/chat/.pending.json",
        r#"{"claude": {"msgs": ["first"], "tries": 1}, "group_now": {"msgs": ["second"], "replies": {}, "tries": 2}, "group_asking": ["third"], "qwen": {"msgs": ["fourth"], "tries": 1}}"#,
    );
    let (code, out) = desk.run(&["watch", "--once"]);
    assert_eq!(code, 0, "{out}");
    let args = desk.claude_args();
    assert!(args.contains("(The watcher or the desktop restarted") && args.contains("first") && args.contains("third"));
    assert!(!args.contains("second"), "it was interrupted twice");
    assert!(
        desk.read("dashboard/chat/group.md").contains("I was interrupted twice while working on this, so I stopped trying: \"second\"")
    );
    assert!(desk.prompt(0).contains("fourth") && desk.read("dashboard/chat/qwen.md").contains("Qwen: qwen here"));
    assert_eq!(desk.read("dashboard/chat/.pending.json"), "{}");
}

#[test]
fn a_restart_puts_the_right_card_back() {
    for other in [true, false] {
        let desk = Desk::new("");
        let report = r#""$BOBS" stat claude RUNNING --job hillside --note working"#;
        let down = r#"[ -e "$HOME/up" ] || { touch "$HOME/up"; kill -9 $PPID; exit; }"#;
        desk.program("claude", &format!("#!/bin/sh\n{report}\n{down}\n{CLAUDE}\n"));
        if other {
            desk.run(&["stat", "claude", "WAITING", "--job", "other_job", "--note", "mine"]);
        }
        let before = desk.read("dashboard/status/claude.txt");
        desk.run(&["send", "claude", "check the deck"]);
        let watch = || desk.command().env("BOBS", env!("CARGO_BIN_EXE_bobs")).args(["watch", "--once"]).output().unwrap();
        assert_eq!(watch().status.code(), None, "it was killed");
        assert!(watch().status.success());
        assert!(desk.read("dashboard/chat/claude.md").contains("Claude: Done, boss."));
        if other {
            assert_eq!(desk.read("dashboard/status/claude.txt"), before);
        } else {
            assert_eq!((desk.card("claude", "state"), desk.card("claude", "job")), ("IDLE".into(), String::new()));
        }
    }
}

#[test]
fn work_is_never_done_twice() {
    let desk = Desk::new("");
    desk.program(
        "claude",
        r#"#!/bin/sh
echo x >> "$HOME/runs"; echo '{"type":"assistant","message":{"content":[{"type":"text","text":"Session 5 not found"}]}}'
echo '{"type":"result","is_error":true,"result":"usage limit reached, session not found"}'; exit 1
"#,
    );
    desk.write("ws/bobs/dashboard/chat/claude_session.txt", "s1");
    desk.run(&["send", "claude", "do it"]);
    desk.run(&["watch", "--once"]);
    assert_eq!(fs::read_to_string(desk.path("home/runs")).unwrap(), "x\n");
    assert!(desk.read("dashboard/chat/claude.md").contains("usage limit reached") && desk.card("claude", "state") == "ERROR");
}

#[test]
fn you_can_stop_everyone() {
    let desk = Desk::new("stop_cmd_loop");
    desk.write("task.txt", "Wait");
    let (code, out) = desk.meanwhile(
        &["qwen", "wait", "task.txt"],
        || desk.root("qwen/jobs/wait/work/on").exists(),
        || {
            desk.run(&["send", "qwen", "/stop"]);
        },
    );
    assert_eq!((code, out.as_str(), desk.card("qwen", "state")), (2, "PAUSED: you stopped it; go on with -\n", "WAITING".to_string()));
    assert_eq!(desk.run(&["qwen", "wait", "-"]).0, 0);
    assert!(desk.prompt(1).starts_with("You were stopped in the middle of the job"));

    let desk = Desk::new("stop_cmd_loop");
    desk.write("task.txt", "Wait");
    let (code, _) = desk.meanwhile(
        &["qwen", "wait", "task.txt"],
        || desk.root("qwen/jobs/wait/work/on").exists(),
        || {
            desk.run(&["send", "group", "/stop"]);
            desk.run(&["watch", "--once"]);
        },
    );
    assert_eq!(code, 2);
    assert!(desk.read("dashboard/chat/group.md").contains("Told everyone who's working to stop."));
    assert_eq!(desk.asked().len(), 1, "nobody was asked for an opinion");

    let desk = Desk::new("sleep_late");
    desk.run(&["send", "group", "hello all"]);
    let (_, out) = desk.meanwhile(
        &["watch", "--once"],
        || desk.asked().len() == 3,
        || {
            desk.run(&["send", "group", "/stop"]);
        },
    );
    let chat = desk.read("dashboard/chat/group.md");
    assert!(chat.contains("Told everyone") && !chat.contains("late") && !chat.contains("didn't answer"), "{chat} {out}");
    assert_eq!(desk.claude_args(), "");

    let desk = Desk::new("stop_chat");
    desk.run(&["send", "antigravity", "wait"]);
    let (_, out) = desk.meanwhile(
        &["watch", "--once"],
        || desk.asked().len() == 1,
        || {
            desk.run(&["send", "group", "/stop"]);
            desk.run(&["send", "group", "and now?"]);
        },
    );
    let chat = desk.read("dashboard/chat/group.md");
    assert!(chat.contains("Antigravity: agy heard") && chat.contains("Claude: Done, boss."), "{chat} {out}");
    assert!(desk.read("dashboard/chat/antigravity.md").contains("Antigravity: Stopped."));

    let desk = Desk::new("tail_echo");
    for text in ["this", "/stop", "that"] {
        desk.run(&["send", "qwen", text]);
    }
    desk.run(&["watch", "--once"]);
    wait_for(|| desk.read("dashboard/chat/qwen.md").contains("Qwen: did that"));
    assert!(desk.read("dashboard/chat/qwen.md").contains("Qwen: I didn't start on this: this") && desk.asked().len() == 1);

    let desk = Desk::new("");
    desk.program("claude", "#!/bin/sh\nenv | grep -E 'BASH_|CLAUDE_CODE_' | sort > \"$HOME/limits\"; sleep 300 & wait\n");
    desk.run(&["send", "claude", "build it"]);
    let (_, out) = desk.meanwhile(
        &["watch", "--once"],
        || desk.path("home/limits").exists(),
        || {
            desk.run(&["send", "claude", "also do the lids"]);
            desk.run(&["send", "claude", "/stop"]);
        },
    );
    let chat = desk.read("dashboard/chat/claude.md");
    assert!(chat.contains("Claude: Stopped.") && chat.contains("I didn't start on this: also do the lids"), "{chat} {out}");
    assert_eq!(desk.card("claude", "state"), "IDLE");
    let limits = fs::read_to_string(desk.path("home/limits")).unwrap();
    assert!(limits.contains("BASH_MAX_TIMEOUT_MS=604800000") && limits.contains("CLAUDE_CODE_PRINT_BG_WAIT_CEILING_MS=0"));

    desk.run(&["send", "qwen", "/stop"]);
    desk.run(&["send", "claude", "/stop"]);
    desk.run(&["watch", "--once"]);
    wait_for(|| desk.read("dashboard/chat/qwen.md").contains("Nothing of mine is running now."));
    assert!(desk.asked().is_empty());
}

#[test]
fn the_command_line_says_what_is_wrong() {
    let desk = Desk::new("");
    fs::create_dir_all(desk.root("qwen/jobs/empty")).unwrap();
    for (args, want) in [
        (&["nope"][..], "that isn't something"),
        (&["stat", "qwen", "BUSY"], "the state has to be one of"),
        (&["stat", "../x", "IDLE"], "can't be an agent's name"),
        (&["stat", "qwen", "IDLE", "--nots", "x"], "there's no option"),
        (&["qwen", "x", "missing.txt"], "there's no task file"),
        (&["qwen", "nothing"], "there's no job"),
        (&["qwen", "empty"], "there's no task.txt"),
        (&["review", "nowhere"], "not a folder"),
        (&["notes", "fix", "L9", "x"], "no active lesson"),
    ] {
        let (code, out) = desk.run(args);
        assert!(code == 1 && out.contains(want), "{args:?}: {code} {out}");
    }
    assert!(desk.run(&["--version"]).1.starts_with("bobs 0.2.0-preview"));
    desk.run(&["stat", "Codex", "running", "--job=x", "--note", "going"]);
    assert_eq!((desk.card("codex", "state"), desk.card("codex", "note")), ("RUNNING".into(), "going".into()));
    assert!(desk.run(&["--once"]).1.contains("CODEX"));
    assert_eq!(desk.run(&["stat", "claude", "IDLE", "--model", "External app"]).0, 0);
    assert_eq!(desk.read("dashboard/status/claude.model"), "External app\n");
    assert!(desk.run(&["--once"]).1.contains("model: External app"));
}

#[test]
fn a_review_job_names_all_work_files() {
    let desk = Desk::new("");
    desk.write("ws/bobs/private/review_job.txt", "Review {target}\n{focus}\n{task_file}\n{report_file}\n{files}");
    desk.write("ws/bobs/antigravity/jobs/map/task.txt", "x");
    desk.write("ws/bobs/antigravity/jobs/map/antigravity_report.md", "x");
    desk.write("ws/bobs/antigravity/jobs/map/work/src/main.rs", "x");
    desk.write("ws/bobs/antigravity/jobs/map/work/out/a.png", "x");
    desk.write("ws/bobs/antigravity/jobs/map/work/.venv/b.png", "x");
    desk.write("ws/bobs/antigravity/jobs/map/work/target/debug/bin", "x");
    desk.write("ws/bobs/antigravity/jobs/map/work/node_modules/pkg/index.js", "x");
    desk.write("ws/bobs/antigravity/jobs/map/work/vendor/lib/lib.rs", "x");
    let (code, out) = desk.run(&["review", "map", "--focus", "the tests"]);
    assert!(code == 0 && out.contains("run: bobs checker review_map task.txt"), "{out}");
    let task = desk.read("checker/jobs/review_map/task.txt");
    for part in ["Look hardest at: the tests", "map/task.txt", "map/antigravity_report.md", "work/src/main.rs", "work/out/a.png"] {
        assert!(task.contains(part), "{part} isn't in {task}");
    }
    for skip in [".venv", "target", "node_modules", "vendor"] {
        assert!(!task.contains(skip), "{skip} shouldn't be in {task}");
    }
}
