//! A team of AI agents in one program: the board, the watcher that answers your messages, and the jobs. Each agent runs in a harness of its
//! own, such as Hermes, Antigravity or Claude Code.

mod agents;
mod agy_quota;
mod board;
mod clock;
mod credit;
mod desk;
mod harness;
mod jobs;
mod models;
mod net;
mod notes;
mod paths;
mod process;
mod review;
mod service;
mod settings;
mod system;
mod text;
mod ui;
mod watch;

use agents::Agent;
use desk::{News, STATES};
use notes::Notes;
use paths::{desk, places};
use std::path::Path;
use std::process::ExitCode;

const HELP: &str = r#"bobs: your AI agents on one board

  bobs                                      the board
  bobs --once                               everything once, as plain text

Messages
  bobs send <agent|group> "text"            the same as writing it on the board
  bobs take <agent>                         print new messages and mark them as read
  bobs clear <agent|group>                  move that chat to the archive

Jobs (exit codes: 0 done, 2 paused, 3 blocked)
  bobs <agent> <job>                        start a job with the task.txt or task.md in <agent>/jobs/<job>, or go on with it
  bobs <agent> <job> <file>                 start a job with that task, or answer one that stopped
  bobs <agent> <job> -                      go on with a job
  bobs review <finished job> [--focus "..."] [--name NAME]
                                            make a review job for the reviewer

Status and lessons
  bobs stat <agent> <STATE> [--job NAME] [--chunk N] [--of TOTAL] [--eta MINUTES] [--note TEXT] [--log FILE] [--model TEXT]
                                            STATE: RUNNING, WAITING, BLOCKED, ERROR, DONE or IDLE
  bobs notes add <agent> "lesson" [--job NAME]
  bobs notes for <agent> | fix <ID> "how" | promote <ID> "where" | tidy | status

Behind the scenes
  bobs watch                                answer messages (the service bobs-watch runs this)
  bobs service [on|off]                     start bobs-watch when you log in (systemd)
  bobs doctor                               check the settings, folders, and every agent's harness
  bobs where <folder | work>                print where one of its folders is
"#;

fn main() -> ExitCode {
    let all: Vec<String> = std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned()).collect();
    let args: Vec<&str> = all.iter().map(String::as_str).collect();
    match command(&args) {
        Ok(code) => code.into(),
        Err(why) => {
            eprintln!("{why}");
            ExitCode::FAILURE
        }
    }
}

fn command(args: &[&str]) -> Result<u8, String> {
    match args {
        ["-h" | "--help" | "help"] => {
            print!("{HELP}");
            return Ok(0);
        }
        ["-V" | "--version"] => {
            println!("bobs {}", env!("CARGO_PKG_VERSION"));
            return Ok(0);
        }
        _ => {}
    }
    paths::init_home()?;
    let done = |result: std::io::Result<()>| result.map(|()| 0).map_err(|e| e.to_string());
    match args {
        [] => board::run().map(|()| 0),
        ["--once"] => {
            let width = std::env::var("COLUMNS").ok().and_then(|c| c.parse().ok()).filter(|c| *c > 0);
            board::print_once(width.or_else(terminal_width).unwrap_or(100));
            Ok(0)
        }
        ["send", to, text @ ..] if !text.is_empty() => done(desk().send(&desk::name(to)?, &text.join(" "))),
        ["take", agent] => {
            for message in desk().take(&desk::name(agent)?).map_err(|e| e.to_string())? {
                println!("{message}");
            }
            Ok(0)
        }
        ["clear", chat] => {
            let lead = agents::lead().map_or("", |a| a.name.as_str());
            println!("{}", desk().clear(&desk::name(chat)?, lead).map_err(|e| e.to_string())?.display());
            Ok(0)
        }
        ["stat", agent, state, rest @ ..] => stat(agent, state, rest),
        ["review", job, rest @ ..] => {
            let [focus, name] = options(rest, ["--focus", "--name"])?;
            println!("{}", review::new(job, focus.unwrap_or(""), name)?);
            Ok(0)
        }
        ["notes", rest @ ..] => lessons(rest),
        ["watch"] => watch::run(false).map(|()| 0),
        ["watch", "--once"] => watch::run(true).map(|()| 0),
        ["service"] => {
            service::show();
            Ok(0)
        }
        ["service", "on"] => service::on().map(|()| 0),
        ["service", "off"] => service::off().map(|()| 0),
        ["doctor"] => doctor(),
        ["where", what] => {
            let here = places();
            let folder = match *what {
                "folder" => here.root.clone(),
                "work" => here.workspace.clone(),
                other => return Err(format!("use: bobs where <folder | work>, not {other}")),
            };
            println!("{}", folder.display());
            Ok(0)
        }
        [agent, job, task @ ..] if task.len() < 2 && agents::named(agent).is_some() => {
            job_for(agents::named(agent).ok_or("there's no such agent")?, job, task.first().copied())
        }
        _ => Err(format!("that isn't something bobs can do. This is:\n\n{HELP}")),
    }
}

/// The values of these options, each `--name value` or `--name=value`.
fn options<'a, const N: usize>(args: &[&'a str], names: [&str; N]) -> Result<[Option<&'a str>; N], String> {
    let (mut found, mut args) = ([None; N], args.iter());
    while let Some(arg) = args.next() {
        let (name, value) = arg.split_once('=').map_or((*arg, None), |(n, v)| (n, Some(v)));
        let at = names.iter().position(|n| *n == name).ok_or(format!("there's no option {arg}"))?;
        found[at] = Some(value.or_else(|| args.next().copied()).ok_or(format!("{name} needs a value"))?);
    }
    Ok(found)
}

fn stat(agent: &str, state: &str, rest: &[&str]) -> Result<u8, String> {
    let state = state.to_uppercase();
    if !STATES.contains(&state.as_str()) {
        return Err(format!("the state has to be one of {}", STATES.join(", ")));
    }
    let [job, chunk, of, eta, note, log, model] = options(rest, ["--job", "--chunk", "--of", "--eta", "--note", "--log", "--model"])?;
    let news = News {
        job,
        chunk: chunk.map(str::to_string),
        note: note.unwrap_or(""),
        log: log.map(Path::new),
        of: of.map(|n| n.parse().map_err(|_| "--of has to be a whole number")).transpose()?,
        eta: eta.map(|n| n.parse().ok().filter(|m: &f64| m.is_finite()).ok_or("--eta has to be a number of minutes")).transpose()?,
    };
    let name = desk::name(agent)?;
    if let Some(model) = model {
        desk().set_model(&name, model).map_err(|e| e.to_string())?;
    }
    // A path that isn't absolute is in our folder.
    let log = log.map(|l| places().root.join(l));
    desk().report(&name, &state, &News { log: log.as_deref(), ..news }).map(|_| 0).map_err(|e| e.to_string())
}

fn job_for(agent: &'static Agent, job: &str, task: Option<&str>) -> Result<u8, String> {
    let folder = jobs::folder(&agent.name, job);
    let task = match task {
        Some(task) => task,
        // One that already started continues with `-`; a new one starts from its task file.
        None if folder.join(format!("{}_session.txt", agent.name)).exists() => "-",
        None if !folder.is_dir() => return Err(format!("there's no job {}", folder.display())),
        None => {
            let there = ["task.txt", "task.md"].into_iter().find(|f| folder.join(f).is_file());
            there.ok_or(format!("there's no task.txt in {}", folder.display()))?
        }
    };
    if task == "-" {
        return jobs::run(agent, job, None);
    }
    let own = places().root.join(&agent.name);
    let file = [task.into(), folder.join(task), own.join(task)].into_iter().find(|p| p.is_file());
    let file = file.ok_or(format!("there's no task file {task}, here or in {}", folder.display()))?;
    let text = std::fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?;
    if text.trim().is_empty() {
        return Err(format!("{} is empty", file.display()));
    }
    jobs::run(agent, job, Some(&text))
}

fn lessons(args: &[&str]) -> Result<u8, String> {
    let notes = Notes::at(&places().root);
    let error = |e: std::io::Error| e.to_string();
    match args {
        ["add", agent, text @ ..] if !text.is_empty() => {
            let at = text.iter().position(|t| *t == "--job");
            let job = at.and_then(|i| text.get(i + 1)).copied().unwrap_or("");
            let words: Vec<&str> =
                text.iter().enumerate().filter(|(i, _)| at.is_none_or(|a| *i != a && *i != a + 1)).map(|(_, t)| *t).collect();
            notes.add(agent, &words.join(" "), job).map_err(error)?;
            println!("noted");
        }
        ["for", agent] => {
            let mine = notes.for_agent(&agent.to_lowercase());
            println!("{}", if mine.is_empty() { "(no lessons yet)" } else { &mine });
        }
        ["fix", id, why @ ..] if !why.is_empty() => println!("retired {}", notes.retire(id, &format!("fixed: {}", why.join(" ")))?),
        ["promote", id, place @ ..] if !place.is_empty() => {
            println!("retired {}", notes.retire(id, &format!("now in {}", place.join(" ")))?)
        }
        ["tidy"] => println!("{}", notes.tidy(&watch::ask_reviewer).map_err(error)?),
        ["status"] => {
            let (active, new) = notes.status();
            println!("{active} active lessons, {new} new notes waiting");
        }
        _ => {
            return Err(
                "use: bobs notes add <agent> \"lesson\" | for <agent> | fix <ID> \"how\" | promote <ID> \"where\" | tidy | status".into()
            );
        }
    }
    Ok(0)
}

/// Whether everything's there. No model is asked anything, so it costs nothing.
fn doctor() -> Result<u8, String> {
    let mut good = true;
    let mut line = |ok: bool, what: &str, about: &str| {
        good &= ok;
        println!("{} {what}{}{about}", if ok { "✓" } else { "✗" }, if about.is_empty() { "" } else { ": " });
    };
    let info = |what: &str, about: &str| {
        println!("- {what}{}{about}", if about.is_empty() { "" } else { ": " });
    };
    line(true, "folder", &places().root.display().to_string());
    let settings = settings::Settings::read(&places().root);
    line(settings.is_ok(), "settings", settings.as_ref().err().map_or("", String::as_str));
    if !places().settings.work_folder.is_empty() {
        let work = paths::work_folder(&places().settings.work_folder, &places().root, &places().home);
        line(work.is_ok(), "work folder", &work.map_or_else(|e| e, |p| p.display().to_string()));
    }
    let rules = places().rules().lines().filter(|l| !l.trim().is_empty()).count();
    line(true, "standing rules", &if rules == 0 { "none yet".into() } else { format!("{rules} lines") });
    if agents::all().is_empty() {
        info("agents", "none configured yet (run `bobs` to add your first agent)");
    } else {
        for agent in agents::all() {
            let found = harness::check(agent);
            line(found.is_ok(), &agent.title(), &found.unwrap_or_else(|e| e));
            for note in agent.notes.iter().map(|n| places().named(n)).filter(|n| !n.is_file()) {
                line(false, &format!("  {}'s notes", agent.title()), &format!("there's no {}", note.display()));
            }
        }
    }
    let missing: Vec<&str> = ["claude", "agy", "hermes", "codex-acp", "opencode"]
        .into_iter()
        .filter(|bin| {
            let var = format!("{}_BIN", bin.to_uppercase().replace('-', "_"));
            paths::find_program(bin, &var).is_none()
        })
        .collect();
    if !missing.is_empty() {
        info("not installed (optional)", &missing.join(", "));
    }
    if !places().settings.model_server.is_empty() {
        let models = models::loaded_models();
        let is_up = models.is_ok();
        let (label, text) = match models {
            Ok((is_lm, m)) => {
                (if is_lm { "LM Studio" } else { "model server" }, if m.is_empty() { "no model loaded".into() } else { m.join(", ") })
            }
            Err(e) => ("model server", e),
        };
        line(is_up, label, &text);
    }
    if let Some(credit) = credit::credit() {
        let money = credit.as_ref().map(|c| c.spendable().map_or(String::new(), |s| format!("${s:.2} to spend")));
        line(credit.is_ok(), "OpenRouter", &money.unwrap_or_else(Clone::clone));
    }
    Ok(u8::from(!good))
}

fn terminal_width() -> Option<usize> {
    let mut size = libc::winsize { ws_row: 0, ws_col: 0, ws_xpixel: 0, ws_ypixel: 0 };
    // SAFETY: TIOCGWINSZ writes one winsize, and `size` lives until after the call.
    unsafe { libc::ioctl(1, libc::TIOCGWINSZ, &raw mut size) };
    Some(size.ws_col.into()).filter(|w| *w > 0)
}
