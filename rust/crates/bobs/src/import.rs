//! Brings things over from the Python version. It only reads there, and asks before it takes anything.

use crate::client::Client;
use crate::commands::{Given, here, overview};
use bobs_proto::json::{self, Value};
use bobs_proto::{
    Card, CardKind, MemoryChange, MemoryKind, ModelServer, Overview, Project, Reply, Request, Role, Seat, Subscription, printable,
};
use bobs_store::{Paths, make_dir, write_whole};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// What a job's folder can have a lot of and nobody misses.
const SKIP: &[&str] = &["tmp", ".git", "node_modules", "__pycache__", "target", ".venv", "venv"];

/// Ask something. What's typed, in small letters; nothing at the end of the input.
fn ask(question: &str) -> Option<String> {
    print!("{question} ");
    let _ = io::stdout().flush();
    let mut line = String::new();
    let some = io::stdin().read_line(&mut line).is_ok_and(|n| n > 0);
    some.then(|| line.trim().to_lowercase())
}

fn yes(question: &str) -> bool {
    ask(&format!("{question} [y/n]")).is_some_and(|a| a == "y" || a == "yes")
}

fn read(path: &Path) -> Option<Value> {
    json::from_slice(&fs::read(path).ok()?).ok()
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

/// The JSON files in a folder with their names, in order.
fn files(folder: &Path) -> Vec<(String, Value)> {
    let all = fs::read_dir(folder).into_iter().flatten().flatten();
    let one = |e: fs::DirEntry| Some((e.file_name().to_str()?.strip_suffix(".json")?.to_string(), read(&e.path())?));
    let mut found: Vec<_> = all.filter_map(one).collect();
    found.sort_by(|a, b| a.0.cmp(&b.0));
    found
}

/// The folder that the `agents` command runs from.
fn installed() -> Option<PathBuf> {
    let script = fs::read_to_string(PathBuf::from(std::env::var_os("HOME")?).join(".local/bin/agents")).ok()?;
    let path = script.split('"').find(|p| p.ends_with("/agents.py"))?;
    Path::new(path).parent().map(Into::into)
}

pub fn run(paths: Paths, arguments: &[String]) -> Result<(), String> {
    let given = Given::read(arguments, &["project"], &[])?;
    given.no_more(1)?;
    let from = match given.rest.first() {
        Some(folder) => PathBuf::from(folder),
        None => installed().ok_or("where's the Python version? Give its folder: bobs import FOLDER")?,
    };
    if !from.join("cards").is_dir() && !from.join("data").is_dir() {
        return Err(format!("{} has no cards or data folder, so it isn't where the Python version keeps its things", from.display()));
    }
    println!("From {}. Nothing there is changed.", from.display());
    let import = Import { client: Client::start(paths.clone())?, paths, from };
    import.projects()?;
    import.cards()?;
    import.owner()?;
    let all = overview(&import.client)?;
    let project = given.value("project").map(Into::into).or_else(|| here(&all.projects));
    match project {
        Some(name) if !all.projects.iter().any(|p| p.project.name == name) => return Err(format!("there's no project called {name}")),
        Some(name) => {
            import.roles(&all, &name)?;
            import.lessons(&name)?;
        }
        None => {
            println!(
                "\nRoles and lessons belong to a project. To bring those over too, run this in a project's folder, or with --project NAME."
            );
        }
    }
    import.history()?;
    for (file, what) in [("my-packs", "your own job packs"), ("my-rules.md", "your own rules")] {
        if import.from.join(file).exists() {
            println!("\nNot brought over: {what} ({file}). You can turn them into a skill; ask an agent to do it.");
        }
    }
    println!("\nDone. You can run this again; what's already here is left alone.");
    Ok(())
}

struct Import {
    client: Client,
    paths: Paths,
    from: PathBuf,
}

/// The same card for this version, or why there isn't one.
fn card(client: &Client, name: &str, old: &Value) -> Result<CardKind, String> {
    let some = |key: &str| Some(text(old, key)).filter(|t| !t.is_empty()).map(String::from);
    let own = Subscription { model: some("model"), program: some("program") };
    match text(old, "harness") {
        "claude_code" if some("settings").is_some() => {
            Err(format!("it reaches its model through Claude Code. Add the model itself: bobs card add http://ADDRESS/v1 {name}"))
        }
        "claude_code" => Ok(CardKind::ClaudeCode(own)),
        "codex" => Ok(CardKind::Codex(own)),
        "antigravity" => Ok(CardKind::Antigravity(own)),
        "openai_api" if text(old, "url").starts_with("https://openrouter.ai/") => {
            let number = |key: &str, option: &str| old[key].as_u64().map_or(String::new(), |n| format!(" --{option} {n}"));
            let vision = if old["vision"].as_bool() == Some(true) { " --vision" } else { "" };
            let more = number("context", "context") + vision + &number("max_tokens", "max-tokens");
            let model = text(old, "model");
            Err(format!("save your key with `bobs key openrouter`, then: bobs card add openrouter {name} --model {model}{more}"))
        }
        "openai_api" if some("key_name").is_some() || !text(old, "url").starts_with("http://") => {
            Err("servers that need a key or https:// don't work yet".into())
        }
        "openai_api" => {
            let url = text(old, "url").trim_end_matches('/').to_string();
            let Reply::Models { models } = client.ask(&Request::Models { url: url.clone() })? else {
                return Err("the daemon gave a strange answer".into());
            };
            let mut server = ModelServer::choose(&url, &models, some("model").as_deref(), old["context"].as_u64())?;
            server.vision = old["vision"].as_bool().unwrap_or(false);
            server.max_tokens = old["max_tokens"].as_u64();
            Ok(CardKind::ModelServer(server))
        }
        other => Err(format!("this version has no cards of the kind \"{other}\"")),
    }
}

fn seat(old: &Value) -> Option<Seat> {
    let roles: Vec<_> = old["roles"].as_array()?.iter().filter_map(|r| Role::parse(r.as_str()?)).collect();
    let priority = old["priority"].as_u64().and_then(|n| u32::try_from(n).ok()).filter(|n| (1..=99).contains(n)).unwrap_or(50);
    Some(Seat { roles, priority })
}

/// The lessons in the Python version's list, without what's around them.
fn lessons(list: &str) -> Vec<String> {
    let one = |line: &str| {
        let rest = line.strip_prefix("- L")?;
        let (_, text) = rest.split_once("(seen ")?.1.split_once(") ")?;
        Some(text.trim().to_string())
    };
    list.lines().filter_map(one).filter(|t| !t.is_empty()).collect()
}

/// A job as something to read.
fn report(job: &Value) -> String {
    let mut out = format!("# {}\n\n{}, {}\n\n{}\n", text(job, "title"), text(job, "state"), text(job, "created"), text(job, "asked"));
    for step in job["steps"].as_array().into_iter().flatten() {
        out += &format!("\n## {} ({})\n\n{}\n", text(step, "title"), text(step, "card"), text(step, "report"));
    }
    out
}

/// Copy the ordinary files of a folder. Links are left out: they can lead anywhere.
fn copy(from: &Path, to: &Path) -> io::Result<usize> {
    make_dir(to)?;
    let mut count = 0;
    for entry in fs::read_dir(from)?.flatten() {
        let kind = entry.file_type()?;
        let target = to.join(entry.file_name());
        if kind.is_file() {
            fs::copy(entry.path(), target)?;
            count += 1;
        } else if kind.is_dir() && !SKIP.iter().any(|s| entry.file_name() == *s) {
            count += copy(&entry.path(), &target)?;
        }
    }
    Ok(count)
}

impl Import {
    fn projects(&self) -> Result<(), String> {
        let known = overview(&self.client)?.projects;
        for (name, old) in files(&self.from.join("data/projects")) {
            let folder = text(&old, "folder");
            if known.iter().any(|p| p.project.folder == folder || p.project.name == name) {
                continue;
            }
            if yes(&format!("\nProject {name} in {}. Add it?", printable(folder))) {
                let project =
                    Project { name, folder: folder.into(), off: vec![], seats: Default::default(), skills: vec![], skills_off: vec![] };
                self.tell(&Request::AddProject { project, create: false });
            }
        }
        Ok(())
    }

    /// Do it, and say so if that fails. The rest can still come over.
    fn tell(&self, request: &Request) -> bool {
        self.client.ask(request).inspect_err(|why| println!("  That didn't work: {}", printable(why))).is_ok()
    }

    fn cards(&self) -> Result<(), String> {
        let have = overview(&self.client)?.cards;
        println!("\nCards");
        for (name, old) in files(&self.from.join("cards")) {
            if have.iter().any(|c| c.card.name == name) {
                println!("  {name}: you have a card with that name already");
                continue;
            }
            match card(&self.client, &name, &old) {
                Err(why) => println!("  {name}: not brought over. {}", printable(&why)),
                Ok(kind) => {
                    let card = Card { name, lead: false, kind };
                    if yes(&format!("  {}: {}. Add it?", card.name, printable(&card.runs_on()))) {
                        self.tell(&Request::AddCard { card });
                    }
                }
            }
        }
        Ok(())
    }

    /// What the agents know about their owner.
    fn owner(&self) -> Result<(), String> {
        let config = read(&self.from.join("config.json")).unwrap_or_default();
        let (name, about) = (text(&config, "owner").trim(), text(&config, "about_owner").trim());
        let file = self.paths.about_you();
        if name.is_empty() && about.is_empty() || file.exists() {
            return Ok(());
        }
        let name = if name.is_empty() { String::new() } else { format!("Your owner's name is {name}. ") };
        let about = format!("{name}{about}").trim().to_string();
        println!("\nAbout you\n  {}", printable(&about));
        if yes("  Tell this to all agents, those of Anthropic and OpenAI too?") {
            crate::about::write(&self.paths, &about)?;
        }
        Ok(())
    }

    fn roles(&self, all: &Overview, name: &str) -> Result<(), String> {
        let Some(project) = all.projects.iter().find(|p| p.project.name == name) else { return Ok(()) };
        let mut change: Vec<(String, Seat)> = Vec::new();
        for (card, old) in files(&self.from.join("cards")) {
            let (Some(here), Some(seat)) = (all.cards.iter().find(|c| c.card.name == card), seat(&old)) else { continue };
            let now = project.project.seat(&here.card);
            let same = now.priority == seat.priority && now.roles.len() == seat.roles.len() && seat.roles.iter().all(|r| now.has(*r));
            if !same {
                if change.is_empty() {
                    println!("\nRoles in {name}");
                }
                println!("  {card}: {} (priority {}), now {} (priority {})", seat.names(), seat.priority, now.names(), now.priority);
                change.push((card, seat));
            }
        }
        if !change.is_empty() && yes("  Use the old roles in this project?") {
            // The lead last, so that nobody else's change takes it away again.
            change.sort_by_key(|(_, s)| s.has(Role::Lead));
            for (card, seat) in change {
                self.tell(&Request::SetSeat { project: name.into(), card, seat });
            }
        }
        Ok(())
    }

    fn lessons(&self, project: &str) -> Result<(), String> {
        let list = fs::read_to_string(self.from.join("data/lessons/LESSONS.md")).unwrap_or_default();
        let Reply::Memory { entries } = self.client.ask(&Request::Memory { project: project.into(), change: None })? else {
            return Err("the daemon gave a strange answer".into());
        };
        // Those that were retired here too.
        let new: Vec<_> = lessons(&list).into_iter().filter(|l| !entries.iter().any(|e| e.text == *l)).collect();
        if new.is_empty() {
            return Ok(());
        }
        println!("\n{} lessons. Which should the agents in {project} know? y: yes, n: no, a: this and all others, q: no more", new.len());
        let (mut all, mut taken) = (false, 0);
        for (i, lesson) in new.iter().enumerate() {
            println!("\n  {}. {}", i + 1, printable(lesson));
            let answer = if all { "y".into() } else { ask("  [y/n/a/q]").unwrap_or("q".into()) };
            all |= answer == "a";
            match answer.as_str() {
                "y" | "yes" | "a" => {
                    let change = MemoryChange::Add { kind: MemoryKind::Lesson, text: lesson.clone() };
                    taken += usize::from(self.tell(&Request::Memory { project: project.into(), change: Some(change) }));
                }
                "q" => break,
                _ => {}
            }
        }
        println!("  {taken} taken over");
        Ok(())
    }

    /// Chats and jobs, as files to read.
    fn history(&self) -> Result<(), String> {
        let to = self.paths.data.join("from-python");
        let (chats, jobs) = (self.from.join("data/chat"), self.from.join("data/jobs"));
        let count = |folder: &Path| fs::read_dir(folder).into_iter().flatten().count();
        let (c, j) = (count(&chats), count(&jobs));
        if c + j == 0 || to.exists() {
            return Ok(());
        }
        println!("\n{c} chats and {j} jobs. The agents start afresh, but you can keep these to read, in\n  {}", to.display());
        if !yes("  Copy them?") {
            return Ok(());
        }
        let copied = self.copy_history(&chats, &jobs, &to);
        if copied.is_err() {
            let _ = fs::remove_dir_all(&to); // so that it can be tried again
        }
        println!("  {} files copied", copied.map_err(|e| format!("couldn't copy the history: {e}"))?);
        Ok(())
    }

    fn copy_history(&self, chats: &Path, jobs: &Path, to: &Path) -> io::Result<usize> {
        let mut files = if chats.is_dir() { copy(chats, &to.join("chats"))? } else { make_dir(to).map(|()| 0)? };
        for entry in fs::read_dir(jobs).into_iter().flatten().flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_dir())) {
            let (from, to) = (entry.path(), to.join("jobs").join(entry.file_name()));
            make_dir(&to)?;
            if let Some(job) = read(&from.join("job.json")) {
                write_whole(&to.join("report.md"), report(&job).as_bytes())?;
                files += 1;
            }
            if from.join("work").is_dir() {
                files += copy(&from.join("work"), &to.join("files"))?;
            }
        }
        Ok(files)
    }
}

#[test]
fn lessons_are_read_from_the_list() {
    let list = "# Team lessons\n\n- L1 [claude] {code (x)} (seen 1x, last 2026-12-24) Check (twice) first.\n- L2 broken\n- L10 [all] {any} (seen 3x, last 2026-01-31) B";
    assert_eq!(lessons(list), ["Check (twice) first.", "B"]);
}
