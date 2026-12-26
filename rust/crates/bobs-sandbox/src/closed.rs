//! Folders in a project that reach other agents: some of them run programs from there by themselves, outside every sandbox.
//!
//! A sandbox can only close a folder that's there. So these are made for as long as an agent works in the project, and those that
//! are still empty go away after that.

use std::fs::{self, DirBuilder, File, Metadata, TryLockError};
use std::io::{self, ErrorKind};
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

/// The project's memory goes to every agent. Antigravity starts the hooks and servers that it finds in the others.
const FOLDERS: [&str; 5] = [".bobs", ".agents", ".agent", "_agents", "_agent"];

/// Marks the ones that we made, also for the next bobs if this one is killed. It's the sticky bit, which changes nothing in a
/// folder that only its owner can write in.
const OURS: u32 = 0o1000;

/// How long to wait for a lock. Another bobs only has it to itself while it removes the folder, so anything longer isn't one.
const WAIT: Duration = Duration::from_secs(2);

/// What an agent that works in the project has to know about them.
pub const CLOSED: &str = "In the project, .bobs, .agents, .agent, _agents and _agent are closed: you can't change, move or remove \
them or what's in them. The empty ones are only there while you work, so ignore them. If a tool wants an empty folder, let it work \
in a new one and move the result. If git can't update a file in them, don't commit that as a change: say so in your report.";

/// Keeps those folders there until it's dropped. Whoever runs the agent has to close them.
#[derive(Debug)]
pub struct Closed {
    folders: Vec<PathBuf>,
    /// Open and locked, so that another run or another bobs doesn't remove one that this run needs.
    held: Vec<(PathBuf, File)>,
}

impl Closed {
    pub fn new(project: &Path) -> io::Result<Self> {
        let project = project.canonicalize()?;
        let mut closed = Closed { folders: FOLDERS.iter().map(|name| project.join(name)).collect(), held: Vec::new() };
        for folder in &closed.folders {
            let held = hold(&project, folder).map_err(|e| io::Error::new(e.kind(), format!("{} {e}", folder.display())))?;
            closed.held.extend(held.map(|file| (folder.clone(), file)));
        }
        Ok(closed)
    }

    /// Where the agent can't be allowed to write.
    pub fn folders(&self) -> &[PathBuf] {
        &self.folders
    }
}

impl Drop for Closed {
    fn drop(&mut self) {
        for (folder, file) in &self.held {
            // Some file systems have no locks. There, two bobs in one project can't know about each other.
            let needed = matches!(file.unlock().map(|()| file.try_lock()), Ok(Err(TryLockError::WouldBlock)));
            let ours = file.metadata().is_ok_and(|m| m.mode() & OURS != 0 && is_at(&m, folder));
            if ours && !needed {
                let _ = fs::remove_dir(folder); // this leaves it alone if there's something in it
            }
        }
    }
}

/// Whether that's still what is there, and not something that took its place.
fn is_at(folder: &Metadata, path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|now| (now.dev(), now.ino()) == (folder.dev(), folder.ino()))
}

/// Make the folder if it isn't there, and keep it there. None if there's no need to.
fn hold(project: &Path, folder: &Path) -> io::Result<Option<File>> {
    let end = Instant::now() + WAIT;
    loop {
        match DirBuilder::new().mode(OURS | 0o700).create(folder) {
            Err(e) if e.kind() == ErrorKind::ReadOnlyFilesystem => return Ok(None), // an agent can't make it either
            Err(e) if e.kind() == ErrorKind::PermissionDenied => {
                if fs::metadata(project)?.uid() != fs::metadata("/proc/self")?.uid() {
                    return Ok(None);
                }
                // It's the owner's folder, so an agent could change that and then make it.
                return Err(io::Error::other("can't be protected, because the project's folder is read-only"));
            }
            Err(e) if e.kind() != ErrorKind::AlreadyExists => return Err(io::Error::new(e.kind(), format!("can't be made: {e}"))),
            _ => {}
        }
        // Another bobs may remove it at any moment, until it's locked.
        let gone = |e: &io::Error| matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory);
        let there = match fs::symlink_metadata(folder) {
            Err(e) if gone(&e) => continue,
            other => other?,
        };
        if there.is_symlink() {
            // An agent could put a folder of its own in the place of a link, whatever is done about where it points to.
            let why = "is a link. That can't be protected, so agents can look at this project but not work in it";
            return Err(io::Error::other(why));
        }
        if !there.is_dir() {
            return Ok(None); // a file can be closed as it is
        }
        // With the dot it can only be a folder. Opening a pipe, for example, would wait for ever.
        let file = match File::open(folder.join(".")) {
            Err(e) if gone(&e) => continue,
            other => other?,
        };
        if let Err(TryLockError::WouldBlock) = file.try_lock_shared() {
            if Instant::now() > end {
                return Err(io::Error::other("is locked by another program, so bobs can't keep it there"));
            }
            thread::sleep(Duration::from_millis(1));
        } else if is_at(&file.metadata()?, folder) {
            return Ok(Some(file));
        }
    }
}
