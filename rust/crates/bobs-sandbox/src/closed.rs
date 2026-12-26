//! Folders in a project that a command-line agent runs programs from by itself, outside every sandbox.
//!
//! A sandbox can only close a folder that's there. So these are made for as long as an agent works in the project, and those that
//! are still empty go away after that.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// Antigravity starts the hooks and servers that it finds in these, in the folder that it works in.
const RUNS_FROM: [&str; 4] = [".agents", ".agent", "_agents", "_agent"];

/// The folders that were made, and how many runs need each. Agents work side by side, and without its folder a sandbox is open.
static MADE: Mutex<BTreeMap<PathBuf, usize>> = Mutex::new(BTreeMap::new());

fn made() -> MutexGuard<'static, BTreeMap<PathBuf, usize>> {
    MADE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Keeps those folders there until it's dropped. Whoever runs the agent has to close them.
#[derive(Debug)]
pub struct Closed {
    folders: Vec<PathBuf>,
    made: Vec<PathBuf>,
}

impl Closed {
    pub fn new(project: &Path) -> io::Result<Self> {
        let project = project.canonicalize()?;
        let mut closed = Closed { folders: RUNS_FROM.iter().map(|name| project.join(name)).collect(), made: Vec::new() };
        // An agent could put a folder of its own in the place of a link, whatever is done about where it points to.
        if let Some(link) = closed.folders.iter().find(|p| p.is_symlink()) {
            let why = "is a link. Agents run things from there, and a link can't be protected, so they can look here but not work";
            return Err(io::Error::other(format!("{} {why}", link.display())));
        }
        for folder in &closed.folders {
            let mut made = made();
            match fs::create_dir(folder) {
                Ok(()) => {}
                Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                    if !made.contains_key(folder) {
                        continue; // the owner's
                    }
                }
                // What we can't make here, an agent can't either.
                Err(e) if matches!(e.kind(), ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem) => continue,
                Err(e) => return Err(io::Error::new(e.kind(), format!("{}: {e}", folder.display()))),
            }
            *made.entry(folder.clone()).or_default() += 1;
            closed.made.push(folder.clone());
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
        let mut made = made();
        for folder in &self.made {
            let Some(runs) = made.get_mut(folder) else { continue };
            *runs -= 1;
            if *runs == 0 {
                made.remove(folder);
                // This leaves it alone if the owner put something in it.
                let _ = fs::remove_dir(folder);
            }
        }
    }
}
