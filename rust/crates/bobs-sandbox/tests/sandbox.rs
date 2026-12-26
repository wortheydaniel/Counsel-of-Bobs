//! These run real commands, so they need bubblewrap.

use bobs_proto::Stop;
use bobs_sandbox::{Closed, Limits, Outcome, Rules, Sandbox, selftest};
use std::fs;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt, symlink};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

struct Temp(PathBuf);

impl Temp {
    fn new() -> Self {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let n = COUNT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("bobs-sandbox-{}-{n}", std::process::id()));
        fs::create_dir_all(dir.join("project")).unwrap();
        Temp(dir)
    }

    fn sandbox(&self) -> Sandbox {
        Sandbox::new(&self.0.join("project"), &self.0.join("private"), Rules::default()).unwrap()
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const LIMITS: Limits = Limits { time: Duration::from_secs(20), keep: 1000 };

fn sh(sandbox: &Sandbox, script: &str, limits: Limits) -> Outcome {
    sandbox.run(&["bash", "-c", script], b"", limits, &Stop::new(), &mut |_| ()).unwrap()
}

#[test]
fn what_must_work_does_and_what_must_not_does_not() {
    let temp = Temp::new();
    let private = temp.0.join("board");
    fs::create_dir(&private).unwrap();
    let checks = selftest(&temp.0.join("check"), &[&private]).unwrap();
    let wrong: Vec<_> = checks.iter().filter(|c| !c.ok()).collect();
    assert!(wrong.is_empty(), "{wrong:#?}");
    assert!(checks.len() > 20);
}

#[test]
fn output_arrives_in_order_while_it_runs() {
    let temp = Temp::new();
    let sandbox = temp.sandbox();
    let (start, mut first, mut all) = (Instant::now(), None, Vec::<u8>::new());
    let script = "echo out; echo err >&2; cat; sleep 1; echo end; exit 3";
    let done = sandbox.run(&["bash", "-c", script], b"typed\n", LIMITS, &Stop::new(), &mut |data| {
        first.get_or_insert(start.elapsed());
        all.extend(data);
    });
    let done = done.unwrap();
    assert_eq!((done.code, done.text().as_str()), (Some(3), "out\nerr\ntyped\nend\n"));
    assert_eq!(all, done.start);
    assert!(first.unwrap() < Duration::from_millis(900), "it only came at the end");
}

#[test]
fn time_limits_and_stops_end_everything() {
    let temp = Temp::new();
    let sandbox = temp.sandbox();
    let short = Limits { time: Duration::from_millis(400), ..LIMITS };
    // The second closes its output, the third leaves something behind that still writes.
    for script in ["sleep 20", "exec >&- 2>&-; sleep 20", "(while sleep 0.1; do echo x >> tick; done) & sleep 20"] {
        let start = Instant::now();
        let done = sh(&sandbox, script, short);
        assert!(done.timed_out && !done.ok(), "{script}");
        assert!(start.elapsed() < Duration::from_secs(5), "{script}");
    }
    let (stop, start) = (Stop::new(), Instant::now());
    let other = stop.clone();
    let done = sandbox.run(&["bash", "-c", "echo go; sleep 20"], b"", LIMITS, &stop, &mut |_| other.stop()).unwrap();
    assert!(done.stopped && !done.timed_out && start.elapsed() < Duration::from_secs(5));
    let size = || fs::metadata(temp.0.join("project/tick")).unwrap().len();
    std::thread::sleep(Duration::from_millis(100));
    let before = size();
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(size(), before, "something is still running");
}

#[test]
fn a_command_ends_even_if_it_left_something_running() {
    let temp = Temp::new();
    let start = Instant::now();
    let done = sh(&temp.sandbox(), "sleep 15 & echo done", LIMITS);
    assert_eq!((done.code, done.text().as_str()), (Some(0), "done\n"));
    assert!(start.elapsed() < Duration::from_secs(5));
}

#[test]
fn endless_output_is_cut_and_stays_small() {
    let temp = Temp::new();
    let done = sh(&temp.sandbox(), "echo first; yes | head -c 50000000; echo last", LIMITS);
    let text = done.text();
    assert!(text.starts_with("first\n") && text.ends_with("last\n") && text.contains("[cut"), "{text}");
    assert!(text.len() < 1100);
}

#[test]
fn links_do_not_lead_out_of_the_project() {
    let temp = Temp::new();
    fs::write(temp.0.join("secret"), "secret").unwrap();
    symlink(temp.0.join("secret"), temp.0.join("project/link")).unwrap();
    symlink("/etc/hostname", temp.0.join("project/fine")).unwrap();
    let sandbox = temp.sandbox();
    assert!(!sh(&sandbox, "cat link", LIMITS).ok());
    assert!(sh(&sandbox, "cat fine", LIMITS).ok());
    sh(&sandbox, "echo x > link", LIMITS);
    assert_eq!(fs::read_to_string(temp.0.join("secret")).unwrap(), "secret");
}

#[test]
fn a_git_folder_with_links_in_it_is_read_only() {
    let temp = Temp::new();
    let project = temp.0.join("project");
    fs::create_dir_all(project.join(".git")).unwrap();
    fs::create_dir_all(project.join("my-hooks")).unwrap();
    symlink("../my-hooks", project.join(".git/hooks")).unwrap();
    let sandbox = temp.sandbox();
    assert!(!sh(&sandbox, "rm .git/hooks", LIMITS).ok());
    assert!(sh(&sandbox, "ls .git/hooks/", LIMITS).ok());
}

#[test]
fn a_new_repo_is_reported() {
    let temp = Temp::new();
    fs::create_dir_all(temp.0.join("project/.git")).unwrap();
    let sandbox = temp.sandbox();
    assert!(sandbox.new_git_folders().unwrap().is_empty());
    assert!(sh(&sandbox, "mkdir -p x/.git", LIMITS).ok());
    assert_eq!(sandbox.new_git_folders().unwrap(), [temp.0.canonicalize().unwrap().join("project/x/.git")]);
}

const CLOSED: [&str; 5] = [".bobs", ".agents", ".agent", "_agents", "_agent"];

#[test]
fn folders_that_reach_other_agents_are_there_until_the_last_run_ends() {
    let temp = Temp::new();
    let project = temp.0.join("project");
    fs::create_dir_all(project.join("_agent")).unwrap();
    let there = || CLOSED.map(|name| project.join(name).is_dir());
    let (first, second) = (Closed::new(&project).unwrap(), Closed::new(&project).unwrap());
    assert_eq!((there(), first.folders().len()), ([true; 5], 5));
    drop(first);
    assert_eq!(there(), [true; 5], "the second one still needs them");
    fs::write(project.join(".agent/mine"), "").unwrap();
    drop(second);
    assert_eq!(there(), [false, false, true, false, true], "the owner's stay, and only those");

    // One that a bobs made before it was killed goes away the next time.
    fs::DirBuilder::new().mode(0o1755).create(project.join(".agents")).unwrap();
    drop(Closed::new(&project).unwrap());
    assert_eq!(there(), [false, false, true, false, true]);
}

#[test]
fn only_a_folder_that_it_made_itself_is_removed() {
    let temp = Temp::new();
    let project = temp.0.join("project");
    let folder = project.join(".agents");
    let closed = Closed::new(&project).unwrap();
    assert_eq!(fs::metadata(&folder).unwrap().mode() & 0o7777, 0o1700, "others can write in it");
    // The owner puts another one in its place meanwhile.
    fs::remove_dir(&folder).unwrap();
    fs::DirBuilder::new().mode(0o1755).create(&folder).unwrap();
    drop(closed);
    assert!(folder.exists() && !project.join(".agent").exists());
}

#[test]
fn a_folder_that_something_else_has_locked_does_not_hold_it_up_for_ever() {
    let temp = Temp::new();
    let project = temp.0.join("project");
    fs::create_dir(project.join("_agent")).unwrap();
    let lock = fs::File::open(project.join("_agent")).unwrap();
    lock.lock().unwrap();
    let why = Closed::new(&project).unwrap_err().to_string();
    assert!(why.contains("_agent is locked"), "{why}");
    drop(lock);
    assert!(Closed::new(&project).is_ok());
}

#[test]
fn a_link_in_the_place_of_such_a_folder_is_refused() {
    for name in CLOSED {
        let temp = Temp::new();
        let project = temp.0.join("project");
        symlink("elsewhere", project.join(name)).unwrap();
        let why = Closed::new(&project).unwrap_err().to_string();
        assert!(why.contains(&format!("{name} is a link")), "{why}");
        assert_eq!(fs::read_dir(&project).unwrap().count(), 1, "something was left behind for {name}");
        assert!(Sandbox::new(&project, &temp.0.join("private"), Rules { frozen: true, ..Rules::default() }).is_ok(), "it can't even look");
    }
}

#[test]
fn nothing_can_be_put_where_other_agents_get_it_from() {
    let temp = Temp::new();
    let project = temp.0.join("project");
    fs::write(project.join(".agent"), "the owner's").unwrap();
    let (first, sandbox) = (temp.sandbox(), Sandbox::new(&project, &temp.0.join("second"), Rules::default()).unwrap());
    drop(first);
    for name in CLOSED {
        for script in ["mkdir -p X/memory && echo x > X/memory/x.md", "echo x > X/hooks.json", "rm -r X && mkdir X", "mv X moved"] {
            assert!(!sh(&sandbox, &script.replace('X', name), LIMITS).ok(), "{script} works for {name}");
        }
    }
    drop(sandbox);
    let left: Vec<_> = fs::read_dir(&project).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(left, [".agent"]);
}

#[test]
fn a_project_that_an_agent_could_open_up_is_refused() {
    let temp = Temp::new();
    let project = temp.0.join("project");
    let allow = |mode| fs::set_permissions(&project, fs::Permissions::from_mode(mode)).unwrap();
    allow(0o555); // it belongs to whoever runs the agent, so a command could change that back
    let sandbox = Sandbox::new(&project, &temp.0.join("private"), Rules::default());
    allow(0o755);
    // For root, no folder is read-only.
    if let Err(why) = sandbox {
        assert!(why.to_string().contains("read-only"), "{why}");
    } else {
        assert!(fs::metadata("/proc/self").unwrap().uid() == 0);
    }
}

#[test]
fn the_project_and_our_own_files_must_be_apart() {
    let temp = Temp::new();
    let project = temp.0.join("project");
    assert!(Sandbox::new(&project, &project.join("inside"), Rules::default()).is_err());
    assert!(Sandbox::new(&project, &temp.0, Rules::default()).is_err());
}

#[test]
fn more_folders_show_and_only_change_if_allowed() {
    let temp = Temp::new();
    for name in ["skills", "drop", "hidden"] {
        fs::create_dir(temp.0.join(name)).unwrap();
        fs::write(temp.0.join(name).join("x"), name).unwrap();
    }
    let sandbox = temp.sandbox().with(&temp.0.join("skills"), false).with(&temp.0.join("drop"), true).with(&temp.0.join("gone"), false);
    let script = "cd \"$PWD/..\"; cat skills/x drop/x; cat hidden/x || echo no; echo new > drop/y; echo new > skills/y || echo refused";
    let text = sh(&sandbox, script, LIMITS).text();
    assert!(text.starts_with("skillsdrop") && text.contains("no\n") && text.contains("refused"), "{text}");
    assert!(temp.0.join("drop/y").exists() && !temp.0.join("skills/y").exists());
}
