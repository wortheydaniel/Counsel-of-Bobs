//! Runs commands inside bubblewrap, so an agent can only touch its own project.
//!
//! - **can change** the project's folder, a private `/tmp` and a private home folder
//! - **can read** installed programs, a few tool folders, such as the Rust toolchain, and the shared skills
//! - **can't see** anything else in your home folder: keys, passwords, browser data, other projects, the board
//! - **git** hooks and settings can't be changed, because they'd run outside the sandbox the next time you use git
//! - **Antigravity's** hooks and servers can't be changed, because it runs those by itself, outside every sandbox
//! - **internet** works, unless [`Rules::network`] is off
//!
//! For a peer's model, whose answers decide which commands run here, turn the network off and hide secrets.
//! If the sandbox can't start, the command fails. Nothing ever falls back to running without it.

mod closed;
mod files;
mod run;
mod selftest;

pub use closed::Closed;
pub use files::git_folders;
pub use run::{Limits, Outcome};
pub use selftest::{Check, selftest};

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};

/// Tool folders in your home that commands may read. None of them holds keys.
const TOOLS: &[&str] = &[".local/lib", ".local/share/fonts", ".fonts", ".cache/ms-playwright", ".rustup", ".cargo/bin"];

#[derive(Clone, Copy, Debug)]
pub struct Rules {
    pub network: bool,
    /// Files that usually hold secrets, such as `.env`, look empty.
    pub hide_secrets: bool,
    /// The project can be read but not changed.
    pub frozen: bool,
}

impl Default for Rules {
    /// For a model on your own hardware.
    fn default() -> Self {
        Rules { network: true, hide_secrets: false, frozen: false }
    }
}

pub struct Sandbox {
    bwrap: PathBuf,
    user_home: PathBuf,
    project: PathBuf,
    /// Holds the private home, `/tmp` and an empty folder.
    private: PathBuf,
    empty: PathBuf,
    rules: Rules,
    gits: Vec<PathBuf>,
    /// Not when the project can't be changed anyway.
    closed: Option<Closed>,
    /// More folders, and whether they can be changed.
    more: Vec<(PathBuf, bool)>,
}

impl Sandbox {
    /// `private` is a folder of ours, outside the project, that belongs to this agent.
    pub fn new(project: &Path, private: &Path, rules: Rules) -> io::Result<Self> {
        let bwrap = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
            .chain(["/usr/bin".into()])
            .map(|p| p.join("bwrap"))
            .find(|p| p.is_absolute() && p.is_file())
            .ok_or_else(|| io::Error::other("bwrap isn't installed (the package is called bubblewrap)"))?;
        let user_home = std::env::home_dir().filter(|h| h.is_absolute()).ok_or_else(|| io::Error::other("HOME isn't set"))?;
        for name in ["home", "tmp", "empty"] {
            std::fs::create_dir_all(private.join(name))?;
        }
        let (project, private) = (project.canonicalize()?, private.canonicalize()?);
        if private.starts_with(&project) || project.starts_with(&private) {
            return Err(io::Error::other("the project and the sandbox's own folder must be apart"));
        }
        let gits = if rules.frozen { Vec::new() } else { files::git_folders(&project)? };
        let closed = if rules.frozen { None } else { Some(Closed::new(&project)?) };
        Ok(Sandbox { bwrap, user_home, project, empty: private.join("empty"), private, rules, gits, closed, more: Vec::new() })
    }

    /// Show one more folder, in the same place. Commands can only change it if you say so.
    #[must_use]
    pub fn with(mut self, folder: &Path, change: bool) -> Self {
        self.more.push((folder.into(), change));
        self
    }

    pub fn project(&self) -> &Path {
        &self.project
    }

    /// Git folders that weren't there at the start. Their hooks and settings weren't protected, so the owner should know.
    pub fn new_git_folders(&self) -> io::Result<Vec<PathBuf>> {
        let mut now = files::git_folders(&self.project)?;
        now.retain(|p| !self.gits.contains(p));
        Ok(now)
    }

    /// What the model needs to know about where it is.
    pub fn describe(&self) -> String {
        format!(
            "Your commands run in a sandbox. The project is in {}{}, and commands start there. /tmp is private to you. \
             Only what you write in the project reaches your owner; anything written elsewhere stays in the sandbox. {}",
            self.project.display(),
            if self.rules.frozen { " (read-only)" } else { "" },
            if self.rules.network { "The internet works." } else { "There is no internet here." }
        )
    }

    fn arguments(&self) -> io::Result<Vec<OsString>> {
        let mut a = Mounts(Vec::new());
        a.flags(&["--unshare-all", "--die-with-parent", "--new-session", "--proc", "/proc", "--dev", "/dev"]);
        a.flags(&["--ro-bind", "/usr", "/usr", "--ro-bind", "/etc", "/etc", "--ro-bind-try", "/opt", "/opt"]);
        if self.rules.network {
            a.flags(&["--share-net"]);
            if let Some(dns) = Path::new("/etc/resolv.conf").canonicalize().ok().and_then(|p| Some(p.parent()?.to_path_buf()))
                && dns.starts_with("/run")
            {
                a.mount("--ro-bind-try", &dns, &dns);
            }
        }
        for p in ["/bin", "/sbin", "/lib", "/lib64"].map(Path::new) {
            match p.read_link() {
                Ok(target) => a.mount("--symlink", &target, p),
                Err(_) if p.is_dir() => a.mount("--ro-bind", p, p),
                Err(_) => {}
            }
        }
        a.mount("--bind", &self.private.join("tmp"), Path::new("/tmp"));
        a.mount("--bind", &self.private.join("home"), &self.user_home);
        for tool in TOOLS.iter().map(|t| self.user_home.join(t)) {
            a.mount("--ro-bind-try", &tool, &tool);
        }
        a.mount(if self.rules.frozen { "--ro-bind" } else { "--bind" }, &self.project, &self.project);
        if !self.rules.frozen {
            self.protect(&mut a);
        }
        if self.rules.hide_secrets {
            for p in files::secrets(&self.project)? {
                a.mount("--ro-bind", Path::new("/dev/null"), &p);
            }
        }
        for (folder, change) in &self.more {
            a.mount(if *change { "--bind-try" } else { "--ro-bind-try" }, folder, folder);
        }
        a.0.push("--chdir".into());
        a.0.push(self.project.clone().into());
        Ok(a.0)
    }

    /// Git hooks, git settings, the project's memory and what Antigravity runs by itself can't be changed by a command.
    ///
    /// Making those read-only isn't enough: the folder around them could be renamed and a new one put in its place.
    /// A folder that is a mount of its own can't be renamed, so every folder on the way there becomes one.
    fn protect(&self, a: &mut Mounts) {
        let mut pinned: Vec<&Path> = Vec::new();
        for git in &self.gits {
            let (hooks, config) = (git.join("hooks"), git.join("config"));
            // For a peer's model, and where `.git` or something in it only points elsewhere, all of it is read-only.
            let whole = self.rules.hide_secrets || !git.is_dir() || hooks.is_symlink() || config.is_symlink();
            let mut way: Vec<&Path> = git.ancestors().take_while(|p| *p != self.project).collect();
            way.reverse();
            for p in way {
                if !pinned.contains(&p) {
                    a.mount(if whole && p == git.as_path() { "--ro-bind" } else { "--bind" }, p, p);
                    pinned.push(p);
                }
            }
            if whole {
                continue;
            }
            a.mount("--ro-bind", if hooks.is_dir() { &hooks } else { &self.empty }, &hooks);
            if config.is_file() {
                a.mount("--ro-bind", &config, &config);
            }
        }
        let ours = self.project.join(".bobs");
        if ours.is_dir() && !ours.is_symlink() {
            a.mount("--ro-bind", &ours, &ours);
        }
        for folder in self.closed.iter().flat_map(Closed::folders) {
            a.mount("--ro-bind-try", folder, folder);
        }
    }

    fn environment(&self) -> Vec<(&'static str, OsString)> {
        let home = |p: &str| self.user_home.join(p).into_os_string();
        let mut path = home(".cargo/bin");
        path.push(":");
        path.push(home(".local/bin"));
        path.push(":/usr/local/bin:/usr/bin:/bin");
        let from_you = |name| std::env::var_os(name);
        vec![
            ("HOME", self.user_home.clone().into()),
            ("PATH", path),
            ("USER", from_you("USER").unwrap_or("user".into())),
            ("LANG", from_you("LANG").unwrap_or("C.UTF-8".into())),
            ("TERM", "dumb".into()),
            ("PIP_BREAK_SYSTEM_PACKAGES", "1".into()), // it only reaches the private home
        ]
    }
}

struct Mounts(Vec<OsString>);

impl Mounts {
    fn flags(&mut self, flags: &[&str]) {
        self.0.extend(flags.iter().map(OsString::from));
    }

    fn mount(&mut self, how: &str, from: &Path, to: &Path) {
        self.0.extend([how.into(), from.into(), to.into()]);
    }
}
