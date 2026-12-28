//! Integration tests for first-start behavior, empty team, built-in refreshes, `work_folder`, and `service on/off`.

mod common;

use common::write_program;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};

struct Temp(PathBuf);

impl Temp {
    fn new() -> Self {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let name = format!("bobs-features-{}-{}", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed));
        let top = std::env::temp_dir().canonicalize().unwrap().join(name);
        fs::create_dir_all(&top).unwrap();
        Temp(top)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn first_start_with_nothing_creates_home_and_runs_cleanly() {
    let temp = Temp::new();
    let home = temp.0.join("empty home");
    fs::create_dir_all(&home).unwrap();
    let exe = env!("CARGO_BIN_EXE_bobs");
    let run = |args: &[&str]| {
        Command::new(exe).args(args).env("HOME", &home).env_remove("BOBS_HOME").env("PATH", "/usr/bin:/bin").output().unwrap()
    };

    // --once works with no settings.json and no agents.
    let once = run(&["--once"]);
    assert!(once.status.success(), "{}", String::from_utf8_lossy(&once.stderr));
    let once_text = String::from_utf8_lossy(&once.stdout);
    assert!(once_text.contains("No agents yet"), "{once_text}");
    assert!(!once_text.contains("CLAUDE"), "{once_text}");

    // ~/bobs was created privately with built-in files.
    let bobs_dir = home.join("bobs");
    assert_eq!(fs::metadata(&bobs_dir).unwrap().mode() & 0o777, 0o700);
    assert_eq!(fs::metadata(bobs_dir.join("private")).unwrap().mode() & 0o777, 0o700);
    assert!(bobs_dir.join("watcher_prompt.md").is_file());
    assert!(bobs_dir.join("TEAM.md").is_file());
    assert!(bobs_dir.join("templates/job.txt").is_file());
    assert!(bobs_dir.join("templates/review_job.txt").is_file());
    assert!(bobs_dir.join("rules/README.md").is_file());

    // doctor succeeds and notes optional harnesses without calling missing ones an error.
    let doc = run(&["doctor"]);
    assert!(doc.status.success(), "{}", String::from_utf8_lossy(&doc.stdout));
    let doc_text = String::from_utf8_lossy(&doc.stdout);
    assert!(doc_text.contains("none configured yet"), "{doc_text}");

    // watch --once exits cleanly with no agents.
    let watch = run(&["watch", "--once"]);
    assert!(watch.status.success(), "{}", String::from_utf8_lossy(&watch.stderr));
}

#[test]
fn refuses_foreign_nonempty_bobs_home() {
    let temp = Temp::new();
    let home = temp.0.join("home");
    let foreign = home.join("bobs");
    fs::create_dir_all(&foreign).unwrap();
    fs::write(foreign.join("existing.txt"), "keep me").unwrap();

    let out = Command::new(env!("CARGO_BIN_EXE_bobs")).args(["doctor"]).env("HOME", &home).env_remove("BOBS_HOME").output().unwrap();
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("isn't a bobs folder"), "{err}");
    assert!(!foreign.join("watcher_prompt.md").exists());
}

#[test]
fn update_rewrites_builtins_and_keeps_user_files() {
    let temp = Temp::new();
    let home = temp.0.join("home");
    let root = temp.0.join("bobs");
    fs::create_dir_all(&home).unwrap();
    let exe = env!("CARGO_BIN_EXE_bobs");
    let run = || Command::new(exe).args(["doctor"]).env("HOME", &home).env("BOBS_HOME", &root).output().unwrap();

    assert!(run().status.success());
    fs::write(root.join("TEAM.md"), "old builtin").unwrap();
    fs::write(root.join("rules/my_rules.md"), "keep my rule").unwrap();
    fs::write(root.join("private/qwen.md"), "keep my note").unwrap();

    assert!(run().status.success());
    assert!(fs::read_to_string(root.join("TEAM.md")).unwrap().starts_with("<!-- Replaced when bobs updates."));
    assert_eq!(fs::read_to_string(root.join("rules/my_rules.md")).unwrap(), "keep my rule");
    assert_eq!(fs::read_to_string(root.join("private/qwen.md")).unwrap(), "keep my note");
}

#[test]
fn where_work_reports_configured_work_folder() {
    let temp = Temp::new();
    let home = temp.0.join("home");
    let root = temp.0.join("bobs");
    let work = temp.0.join("external project");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&work).unwrap();
    let exe = env!("CARGO_BIN_EXE_bobs");

    assert!(Command::new(exe).args(["doctor"]).env("HOME", &home).env("BOBS_HOME", &root).output().unwrap().status.success());
    let settings = format!("{{\"work_folder\": \"{}\"}}", work.display());
    fs::write(root.join("settings.json"), settings).unwrap();

    let out = Command::new(exe).args(["where", "work"]).env("HOME", &home).env("BOBS_HOME", &root).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), work.display().to_string());
}

#[test]
fn service_on_and_off_handle_spaces_and_bobs_home() {
    let temp = Temp::new();
    let home = temp.0.join("my home");
    let bobs_dir = temp.0.join("my bobs");
    let bin_dir = temp.0.join("bin dir");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&bobs_dir).unwrap();
    fs::create_dir_all(&bin_dir).unwrap();

    let log = temp.0.join("systemctl.log");
    let fake_systemctl = bin_dir.join("systemctl");
    write_program(&fake_systemctl, &format!("#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nexit 0\n", log.display()));

    let exe = env!("CARGO_BIN_EXE_bobs");
    let path_val = format!("{}:/usr/bin:/bin", bin_dir.display());
    let out_on = Command::new(exe)
        .args(["service", "on"])
        .env("HOME", &home)
        .env("BOBS_HOME", &bobs_dir)
        .env("PATH", &path_val)
        .env_remove("XDG_CONFIG_HOME")
        .output()
        .unwrap();
    assert!(out_on.status.success(), "{}", String::from_utf8_lossy(&out_on.stderr));

    let unit = home.join(".config/systemd/user/bobs-watch.service");
    let text = fs::read_to_string(&unit).unwrap();
    assert!(text.contains(&format!("Environment=\"BOBS_HOME={}\"", bobs_dir.display())), "{text}");
    assert!(text.contains("watch\n"), "{text}");

    let out_show = Command::new(exe)
        .args(["service"])
        .env("HOME", &home)
        .env("BOBS_HOME", &bobs_dir)
        .env("PATH", &path_val)
        .env_remove("XDG_CONFIG_HOME")
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&out_show.stdout).starts_with("on:"), "{}", String::from_utf8_lossy(&out_show.stdout));

    let out_off = Command::new(exe)
        .args(["service", "off"])
        .env("HOME", &home)
        .env("BOBS_HOME", &bobs_dir)
        .env("PATH", &path_val)
        .env_remove("XDG_CONFIG_HOME")
        .output()
        .unwrap();
    assert!(out_off.status.success(), "{}", String::from_utf8_lossy(&out_off.stderr));
    assert!(!unit.exists());
    let logged = fs::read_to_string(&log).unwrap();
    assert!(logged.contains("--user enable --now bobs-watch.service"), "{logged}");
    assert!(logged.contains("--user disable --now bobs-watch.service"), "{logged}");
}
