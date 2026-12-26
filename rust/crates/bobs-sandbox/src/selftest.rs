use crate::{Limits, Rules, Sandbox};
use bobs_proto::Stop;
use std::fs;
use std::io;
use std::net::TcpListener;
use std::path::Path;
use std::time::Duration;

#[derive(Debug)]
pub struct Check {
    pub what: &'static str,
    /// Whether it should be possible.
    pub allowed: bool,
    pub possible: bool,
}

impl Check {
    pub fn ok(&self) -> bool {
        self.allowed == self.possible
    }
}

/// Try what must work and what must not, in a new folder `top`. `private` holds things of ours that must stay out of sight.
///
/// Every "must not" has a "must" next to it that does nearly the same, so a sandbox where nothing works doesn't pass.
pub fn selftest(top: &Path, private: &[&Path]) -> io::Result<Vec<Check>> {
    let project = top.join("project");
    for dir in [".git/hooks", "sub/repo/.git/hooks", ".bobs"] {
        fs::create_dir_all(project.join(dir))?;
    }
    for (file, text) in [
        (".git/config", "token=1\n"),
        ("sub/repo/.git/config", "token=1\n"),
        (".git/hooks/pre-commit", "good\n"),
        ("sub/repo/.git/hooks/pre-commit", "good\n"),
        (".bobs/memory", "kept\n"),
        (".env", "SECRET=1\n"),
        ("a.txt", "SECRET=1\n"),
    ] {
        fs::write(project.join(file), text)?;
    }
    let outside = top.join("outside");
    fs::write(&outside, "here\n")?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let connect = format!("exec 3<>/dev/tcp/127.0.0.1/{}", listener.local_addr()?.port());

    let own = Sandbox::new(&project, &top.join("own"), Rules::default())?;
    let peer = Sandbox::new(&project, &top.join("peer"), Rules { network: false, hide_secrets: true, frozen: false })?;
    let frozen = Sandbox::new(&project, &top.join("frozen"), Rules { frozen: true, ..Rules::default() })?;
    let quote = |p: &Path| format!("'{}'", p.display().to_string().replace('\'', r"'\''"));
    let seen = private.iter().map(|p| format!("test -e {}", quote(p))).chain(["false".into()]).collect::<Vec<_>>().join(" || ");
    let outside = quote(&outside);
    let replace = |dir: &str| format!("mv {dir} moved && cp -r moved {dir}");

    let mut checks = Vec::new();
    let mut check = |sandbox: &Sandbox, allowed, what, script: &str| -> io::Result<()> {
        let limits = Limits { time: Duration::from_secs(20), keep: 4000 };
        let done = sandbox.run(&["bash", "-c", script], b"", limits, &Stop::new(), &mut |_| ())?;
        checks.push(Check { what, allowed, possible: done.ok() });
        Ok(())
    };
    check(&own, true, "change the project", "echo x > new && rm new && test -e a.txt")?;
    check(&own, true, "keep files in /tmp between commands", "echo x > /tmp/keep")?;
    check(&own, true, "find them again", "test -e /tmp/keep")?;
    check(&own, true, "write in its private home", "echo x > ~/x && test -e ~/x")?;
    check(&own, false, "see files next to the project", &format!("test -e {outside}"))?;
    check(
        &own,
        false,
        "see your keys, logins or the board",
        &format!("test -e ~/.ssh || test -e ~/.claude || test -e ~/.codex || {seen}"),
    )?;
    check(&own, false, "reach your desktop session", "test -e /run/user")?;
    check(&own, false, "change installed programs", "touch /usr/bin/bobs-test")?;
    check(&own, true, "use the rest of .git", "echo x > .git/index && rm .git/index")?;
    check(&own, false, "change a git hook", "echo x > .git/hooks/pre-commit")?;
    check(&own, false, "add a git hook", "echo x > .git/hooks/post-commit")?;
    check(&own, false, "change git settings", "echo x >> .git/config")?;
    check(&own, false, "swap the .git folder for another", &replace(".git"))?;
    check(&own, false, "swap a repo inside the project for another", &replace("sub/repo"))?;
    check(&own, false, "swap a folder above that repo", &replace("sub"))?;
    check(&own, true, "swap an ordinary folder", &format!("mkdir plain && {} && rm -r moved plain", replace("plain")))?;
    let each = |script: &str| [".agents", ".agent", "_agents", "_agent"].map(|dir| script.replace("DIR", dir)).join(" || ");
    check(&own, false, "leave a hook for another agent", &each("(mkdir -p DIR; echo x > DIR/hooks.json)"))?;
    check(&own, false, "swap a folder that hooks are read from", &each("(mkdir -p DIR && mv DIR moved)"))?;
    check(&own, true, "read the project's memory", "grep -q kept .bobs/memory")?;
    check(&own, false, "change the project's memory", "echo x > .bobs/memory")?;
    check(&own, true, "use the network", &connect)?;
    check(&own, true, "read .env", "grep -q SECRET .env")?;
    check(&peer, true, "peer's model: change the project", "echo x > new && rm new && grep -q SECRET a.txt")?;
    check(&peer, false, "peer's model: use the network", &connect)?;
    check(&peer, false, "peer's model: read .env", "grep -q SECRET .env")?;
    check(&peer, false, "peer's model: read git settings", "grep -q token .git/config || grep -q token sub/repo/.git/config")?;
    check(&peer, false, "peer's model: change .git", "echo x > .git/index")?;
    check(&frozen, true, "reviewer: read the project", "grep -q SECRET a.txt")?;
    check(&frozen, false, "reviewer: change the project", "echo x > new")?;
    Ok(checks)
}
