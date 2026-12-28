//! Makes a review job for the reviewer from a finished job folder of any agent.

use crate::agents;
use crate::paths::{places, read};
use std::fs;
use std::path::{Path, PathBuf};

const SKIP_DIRS: [&str; 4] = ["target", "node_modules", "__pycache__", "vendor"];

/// The folders that a finished job can be in: each agent's, here and in `work_folder`.
fn find(target: &str) -> Result<PathBuf, String> {
    let places = places();
    let names: Vec<&str> = agents::all().iter().map(|a| a.name.as_str()).collect();
    let folders = [&places.root, &places.workspace].into_iter().flat_map(|top| names.iter().map(move |a| top.join(a)));
    let known = folders.flat_map(|a| [a.join(target), a.join("jobs").join(target)]);
    let found = [PathBuf::from(target), places.root.join(target)].into_iter().chain(known).find(|p| p.is_dir());
    found.and_then(|p| p.canonicalize().ok()).ok_or(format!("not a folder: {target}"))
}

/// Everything that the job made, in all folders of `work/`, skipping hidden entries and build/dependency folders.
pub(crate) fn made(folder: &Path, found: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let (path, name) = (entry.path(), entry.file_name());
        if name.as_encoded_bytes().starts_with(b".") {
            continue;
        }
        if path.is_dir() && !path.is_symlink() {
            if !name.to_str().is_some_and(|n| SKIP_DIRS.contains(&n)) {
                made(&path, found);
            }
        } else if name != "progress.md" {
            found.push(path);
        }
    }
}

pub fn new(target: &str, focus: &str, name: Option<&str>) -> Result<String, String> {
    let reviewer = agents::reviewer().ok_or("there's no reviewer in the settings")?;
    let target = find(target)?;
    let there = |names: &[&str]| {
        let found = names.iter().map(|n| target.join(n)).find(|p| p.exists());
        found.map_or("(none found)".to_string(), |p| p.display().to_string())
    };
    let mut files = Vec::new();
    made(&target.join("work"), &mut files);
    files.sort();
    let files: Vec<String> = files.iter().map(|f| format!("- {}", f.display())).collect();
    let none = "- (none in work/: check the instructions for where outputs were saved)";
    let name = name.map_or_else(|| format!("review_{}", target.file_name().unwrap_or_default().display()), str::to_string);
    if name.is_empty() || name.contains('/') || name.starts_with('.') {
        return Err(format!("{name:?} can't be a job's name"));
    }
    // Your own checklist, if you wrote one.
    let own = read(&places().root.join("private/review_job.txt"));
    let template = if own.trim().is_empty() { read(&places().root.join("templates/review_job.txt")) } else { own };
    if template.is_empty() {
        return Err("templates/review_job.txt is missing".into());
    }
    let reports: Vec<String> =
        agents::all().iter().map(|a| format!("{}_report.md", a.name)).chain(["report.md".into(), "work/progress.md".into()]).collect();
    let fill = [
        ("{target}", target.display().to_string()),
        ("{focus}", if focus.is_empty() { String::new() } else { format!("Look hardest at: {focus}") }),
        ("{task_file}", there(&["task.txt", "task.md"])),
        ("{report_file}", there(&reports.iter().map(String::as_str).collect::<Vec<_>>())),
        ("{files}", if files.is_empty() { none.into() } else { files.join("\n") }),
    ];
    let job = places().root.join(&reviewer.name).join("jobs").join(&name);
    fs::create_dir_all(&job).and_then(|()| fs::write(job.join("task.txt"), filled(&template, &fill))).map_err(|e| e.to_string())?;
    Ok(format!("{}\nrun: bobs {} {name} task.txt", job.display(), reviewer.name))
}

/// In one go, so that a file's name with `{files}` in it isn't filled in too.
fn filled(template: &str, fill: &[(&str, String)]) -> String {
    let (mut out, mut rest) = (String::new(), template);
    while let Some(at) = rest.find('{') {
        out += &rest[..at];
        rest = &rest[at..];
        match fill.iter().find(|(mark, _)| rest.starts_with(mark)) {
            Some((mark, text)) => {
                out += text;
                rest = &rest[mark.len()..];
            }
            None => {
                out.push('{');
                rest = &rest[1..];
            }
        }
    }
    out + rest
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desk::Temp;

    #[test]
    fn marks_are_filled_in_once() {
        let fill = [("{a}", "{b}".to_string()), ("{b}", "x".to_string())];
        assert_eq!(filled("1 {a} 2 {b} 3 {c} {", &fill), "1 {b} 2 x 3 {c} {");
    }

    #[test]
    fn lists_all_work_files_except_hidden_and_build_dirs() {
        let temp = Temp::new();
        let work = temp.0.join("work");
        let write = |rel: &str| {
            let p = work.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, "x").unwrap();
        };
        for rel in [
            "main.rs",
            "notes.txt",
            "sub/data.json",
            "progress.md",
            ".hidden",
            ".venv/lib/x.py",
            "target/debug/bobs",
            "node_modules/pkg/index.js",
            "__pycache__/mod.pyc",
            "vendor/crate/lib.rs",
        ] {
            write(rel);
        }
        let mut found = Vec::new();
        made(&work, &mut found);
        found.sort();
        let rels: Vec<String> = found.iter().map(|p| p.strip_prefix(&work).unwrap().display().to_string()).collect();
        assert_eq!(rels, ["main.rs", "notes.txt", "sub/data.json"]);
    }
}
