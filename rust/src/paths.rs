//! Where things are.
//!
//! Everything this program writes lives in `$BOBS_HOME`, or else `~/bobs`. At first start that folder is created private to the user
//! (`0700`) with bobs' own built-in files (`watcher_prompt.md`, `TEAM.md`, `templates/`, `rules/README.md`). When a newer version of bobs
//! has different built-in files, they are replaced; your own files (`settings.json`, `private/`, other `rules/*.md`, `notes/`, chats,
//! jobs) are never overwritten.

use crate::desk::Desk;
use crate::settings::Settings;
use std::fs::{self, File, TryLockError};
use std::hash::{BuildHasher, RandomState};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::thread;
use std::time::{Duration, Instant};

pub struct Places {
    /// This program's own folder (`$BOBS_HOME` or `~/bobs`).
    pub root: PathBuf,
    /// The folder that the agents are told about: `work_folder` in settings, or else this program's own folder.
    pub workspace: PathBuf,
    pub home: PathBuf,
    pub settings: Settings,
}

/// Marker file created in bobs' home folder.
const MARK: &str = "watcher_prompt.md";
const MARK_HEADER: &str = "<!-- Replaced when bobs updates.";

/// Built-in files written into bobs' folder and refreshed when a newer build differs.
const BUILTIN_FILES: [(&str, &str); 5] = [
    ("watcher_prompt.md", include_str!("../builtin/watcher_prompt.md")),
    ("TEAM.md", include_str!("../builtin/TEAM.md")),
    ("templates/job.txt", include_str!("../builtin/templates/job.txt")),
    ("templates/review_job.txt", include_str!("../builtin/templates/review_job.txt")),
    ("rules/README.md", include_str!("../builtin/rules/README.md")),
];

/// Ensure bobs' folder exists, belongs to bobs, has private permissions, and has up-to-date built-in files.
pub fn init_home() -> Result<PathBuf, String> {
    let home = std::env::home_dir().filter(|h| h.is_absolute()).unwrap_or_else(|| PathBuf::from("/"));
    let root = target_root(&home);
    ensure_home(&root, &home)?;
    Ok(root)
}

fn target_root(home: &Path) -> PathBuf {
    let real = |p: PathBuf| p.canonicalize().unwrap_or(p);
    if let Some(root) = std::env::var_os("BOBS_HOME").filter(|r| !r.is_empty()) {
        return real(root.into());
    }
    real(home.join("bobs"))
}

/// Check and initialize `root` as a bobs home folder.
pub fn ensure_home(root: &Path, home: &Path) -> Result<(), String> {
    let home_real = home.canonicalize().unwrap_or_else(|_| home.to_path_buf());
    let root_real = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    if home_real.starts_with(&root_real) {
        return Err(format!("refusing to use {} as bobs' folder (it's your home folder or a parent of it)", root.display()));
    }
    if root_real.exists() {
        let mut entries = fs::read_dir(&root_real).map_err(|e| format!("{}: {e}", root_real.display()))?;
        let is_empty = entries.next().is_none();
        if !is_empty {
            let mark = root_real.join(MARK);
            let ours = mark.is_file() && read(&mark).starts_with(MARK_HEADER);
            if !ours {
                return Err(format!(
                    "{} already exists, isn't empty, and isn't a bobs folder; move it or set BOBS_HOME to somewhere else",
                    root_real.display()
                ));
            }
        }
    } else {
        fs::DirBuilder::new().recursive(true).mode(0o700).create(&root_real).map_err(|e| format!("{}: {e}", root_real.display()))?;
    }
    let _ = fs::set_permissions(&root_real, fs::Permissions::from_mode(0o700));
    let private = root_real.join("private");
    if !private.exists() {
        fs::DirBuilder::new().mode(0o700).create(&private).map_err(|e| format!("{}: {e}", private.display()))?;
    }
    let _ = fs::set_permissions(&private, fs::Permissions::from_mode(0o700));
    let settings = root_real.join("settings.json");
    if settings.is_file() {
        let _ = fs::set_permissions(&settings, fs::Permissions::from_mode(0o600));
    }
    for (rel, content) in BUILTIN_FILES {
        let path = root_real.join(rel);
        let needs_write = match fs::read_to_string(&path) {
            Ok(existing) => existing != content,
            Err(_) => true,
        };
        if needs_write {
            replace(&path, content.as_bytes()).map_err(|e| format!("{}: {e}", path.display()))?;
        }
    }
    Ok(())
}

pub fn places() -> &'static Places {
    static PLACES: OnceLock<Places> = OnceLock::new();
    PLACES.get_or_init(|| {
        let home = std::env::home_dir().filter(|h| h.is_absolute()).unwrap_or_else(|| PathBuf::from("/"));
        let root = target_root(&home);
        let settings = Settings::load(&root);
        let workspace = work_folder(&settings.work_folder, &root, &home).unwrap_or_else(|_| root.clone());
        Places { root, workspace, home, settings }
    })
}

/// A path from the settings: `~/x`, a full path, or one that starts in this program's folder.
fn named(path: &str, root: &Path, home: &Path) -> PathBuf {
    match path.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => home.join(rest.trim_start_matches('/')),
        _ => root.join(path),
    }
}

/// The agents are told to look around in `work_folder`. It can be anywhere except the home folder (or a parent of it) or a folder that
/// contains bobs' own folder.
pub fn work_folder(path: &str, root: &Path, home: &Path) -> Result<PathBuf, String> {
    if path.is_empty() {
        return Ok(root.into());
    }
    let folder = named(path, root, home).canonicalize().map_err(|e| format!("work_folder {path}: {e}"))?;
    let home_real = home.canonicalize().unwrap_or_else(|_| home.into());
    if home_real.starts_with(&folder) {
        return Err("work_folder can't be your home folder or a parent of it, because agents look around in it".into());
    }
    let root_real = root.canonicalize().unwrap_or_else(|_| root.into());
    if root_real.starts_with(&folder) {
        return Err(format!("work_folder can't be or contain bobs' own folder ({})", root_real.display()));
    }
    Ok(folder)
}

impl Places {
    pub fn named(&self, path: &str) -> PathBuf {
        named(path, &self.root, &self.home)
    }

    /// Your standing rules, one list for the whole team: the files in the settings, and every `.md` file in the folders there.
    pub fn rules(&self) -> String {
        let mut all = Vec::new();
        for path in self.settings.rules.iter().map(|p| self.named(p)) {
            let mut files = vec![path.clone()];
            if path.is_dir() {
                files = fs::read_dir(&path).into_iter().flatten().flatten().map(|e| e.path()).collect();
                let is_rule = |p: &PathBuf| {
                    let name = p.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
                    name.ends_with(".md") && name != "readme.md" && !name.starts_with('.')
                };
                files.retain(is_rule);
                files.sort();
            }
            all.extend(files.iter().map(|f| read(f).trim().to_string()).filter(|r| !r.is_empty()));
        }
        all.join("\n\n")
    }

    /// What you want one agent to know besides its instructions: `private/<agent>.md`. It stays on your computer.
    pub fn private(&self, agent: &str) -> String {
        read(&self.root.join("private").join(format!("{agent}.md"))).trim().to_string()
    }
}

pub fn desk() -> &'static Desk {
    static DESK: OnceLock<Desk> = OnceLock::new();
    DESK.get_or_init(|| Desk::at(&places().root))
}

/// A program: from this variable, or from PATH, or from the usual places.
pub fn find_program(name: &str, variable: &str) -> Option<PathBuf> {
    if let Some(path) = std::env::var_os(variable).filter(|p| !p.is_empty()) {
        return Some(path.into());
    }
    let home = &places().home;
    std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .chain([home.join(".local/bin"), "/usr/local/bin".into(), "/usr/bin".into()])
        .map(|p| p.join(name))
        .find(|p| p.is_absolute() && p.is_file())
}

/// What's in a file, or nothing.
pub fn read(path: &Path) -> String {
    fs::read(path).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default()
}

/// Put a file in place all at once, so nobody ever reads half of it.
///
/// An agent can write in its job folder, so a link could be waiting there under the new file's name, to have this program write somewhere
/// else. A file that has to be new can't be a link, and a rename replaces a link instead of following it.
pub fn replace(path: &Path, text: impl AsRef<[u8]>) -> io::Result<()> {
    replace_with_mode(path, text, None)
}

/// Same as [`replace`], setting mode `0600` before moving into place.
pub fn replace_private(path: &Path, text: impl AsRef<[u8]>) -> io::Result<()> {
    replace_with_mode(path, text, Some(0o600))
}

fn replace_with_mode(path: &Path, text: impl AsRef<[u8]>, mode: Option<u32>) -> io::Result<()> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let mut tries = 0;
    let (new, mut file) = loop {
        let mut name = path.file_name().unwrap_or_default().to_os_string();
        name.push(format!(".{:016x}.tmp", RandomState::new().hash_one(tries)));
        let new = path.with_file_name(name);
        let mut opts = File::options();
        opts.write(true).create_new(true);
        if let Some(m) = mode {
            opts.mode(m);
        }
        match opts.open(&new) {
            Ok(file) => break (new, file),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists && tries < 20 => tries += 1,
            Err(e) => return Err(e),
        }
    };
    let done = file
        .write_all(text.as_ref())
        .and_then(|()| match mode {
            Some(m) => file.set_permissions(fs::Permissions::from_mode(m)),
            None => Ok(()),
        })
        .and_then(|()| fs::rename(&new, path));
    if done.is_err() {
        let _ = fs::remove_file(&new);
    }
    done
}

/// Write a small file that's replaced all the time. Never through a link.
pub fn overwrite(path: &Path, text: &str) -> io::Result<()> {
    File::options().write(true).create(true).truncate(true).custom_flags(libc::O_NOFOLLOW).open(path)?.write_all(text.as_bytes())
}

/// Add to the end of a file, in one write. Never through a link.
pub fn append(path: &Path, text: &str) -> io::Result<()> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    File::options().create(true).append(true).custom_flags(libc::O_NOFOLLOW).open(path)?.write_all(text.as_bytes())
}

const LOCKS: &str = ".locks";

/// Nobody else has this lock until it's dropped. Waits for it, but not for ever.
pub fn lock(root: &Path, name: &str) -> io::Result<File> {
    let start = Instant::now();
    loop {
        match try_lock(root, name)? {
            Some(file) => return Ok(file),
            None if start.elapsed() > Duration::from_secs(10) => return Err(io::Error::other(format!("{name} is in use"))),
            None => thread::sleep(Duration::from_millis(5)),
        }
    }
}

/// The same without waiting. `None` if somebody else has it.
pub fn try_lock(root: &Path, name: &str) -> io::Result<Option<File>> {
    fs::create_dir_all(root.join(LOCKS))?;
    let file = File::options().create(true).append(true).open(root.join(LOCKS).join(name))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desk::Temp;

    #[test]
    fn links_are_never_written_through() {
        let temp = Temp::new();
        let (secret, link) = (temp.0.join("bashrc"), temp.0.join("report.md"));
        fs::write(&secret, "mine").unwrap();
        std::os::unix::fs::symlink(&secret, &link).unwrap();
        assert!(append(&link, "x").is_err() && overwrite(&link, "x").is_err());
        replace(&link, "report").unwrap();
        assert_eq!((read(&secret).as_str(), read(&link).as_str(), link.is_symlink()), ("mine", "report", false));
        assert_eq!(fs::read_dir(&temp.0).unwrap().count(), 2, "nothing is left over");
    }

    #[test]
    fn work_folder_allows_anywhere_safe_and_refuses_home_or_bobs_parent() {
        let temp = Temp::new();
        let home = temp.0.join("home");
        let root = home.join("bobs");
        let project = temp.0.join("projects/team");
        let inside_home = home.join("projects/app");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&project).unwrap();
        fs::create_dir_all(&inside_home).unwrap();
        let check = |path: &str| work_folder(path, &root, &home);
        assert_eq!(check("").unwrap(), root);
        assert_eq!(check(project.to_str().unwrap()).unwrap(), project);
        assert_eq!(check("~/projects/app").unwrap(), inside_home);
        for bad in ["~", "..", "/", "~/bobs", "~/missing"] {
            assert!(check(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn ensure_home_creates_private_folder_refreshes_builtins_and_keeps_user_files() {
        let temp = Temp::new();
        let home = temp.0.join("home");
        let root = home.join("bobs");
        fs::create_dir_all(&home).unwrap();

        // Refuses home folder itself.
        assert!(ensure_home(&home, &home).is_err());

        // Creates a fresh private bobs home with built-ins.
        ensure_home(&root, &home).unwrap();
        assert_eq!(fs::metadata(&root).unwrap().permissions().mode() & 0o777, 0o700);
        assert_eq!(fs::metadata(root.join("private")).unwrap().permissions().mode() & 0o777, 0o700);
        assert!(read(&root.join("watcher_prompt.md")).starts_with(MARK_HEADER));
        assert!(root.join("TEAM.md").is_file());
        assert!(root.join("templates/job.txt").is_file());
        assert!(root.join("templates/review_job.txt").is_file());
        assert!(root.join("rules/README.md").is_file());

        // User files stay; changed built-in files are refreshed.
        fs::write(root.join("TEAM.md"), "outdated").unwrap();
        fs::write(root.join("rules/mine.md"), "my rule").unwrap();
        fs::write(root.join("private/claude.md"), "my note").unwrap();
        ensure_home(&root, &home).unwrap();
        assert_eq!(read(&root.join("TEAM.md")), include_str!("../builtin/TEAM.md"));
        assert_eq!(read(&root.join("rules/mine.md")), "my rule");
        assert_eq!(read(&root.join("private/claude.md")), "my note");

        // Refuses a non-empty folder that isn't ours.
        let foreign = temp.0.join("foreign");
        fs::create_dir_all(&foreign).unwrap();
        fs::write(foreign.join("notes.txt"), "keep").unwrap();
        assert!(ensure_home(&foreign, &home).is_err());
        assert!(!foreign.join("watcher_prompt.md").exists());
    }

    #[test]
    fn a_lock_is_for_one() {
        let temp = Temp::new();
        let mine = lock(&temp.0, "a").unwrap();
        assert!(try_lock(&temp.0, "a").unwrap().is_none() && try_lock(&temp.0, "b").unwrap().is_some());
        drop(mine);
        assert!(try_lock(&temp.0, "a").unwrap().is_some());
    }
}
