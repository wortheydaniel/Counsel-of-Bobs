//! The plain command line.

use crate::client::{Client, Replies};
use crate::show::{Chat, Show};
use crate::{about, daemon, doctor, import, jobs, key, service, skills};
use bobs_proto::{
    Acp, Card, CardKind, Data, EndState, ModelOffer, ModelServer, OpenRouter, Overview, Project, ProjectState, Reply, Request, Role, Seat,
    Subscription, What, has_secret, printable, short_name,
};
use bobs_store::Paths;
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;

const HELP: &str = "\
bobs - AI agents that work on your projects

  bobs [PROJECT]                     open the board (in a project's folder: that project)

  bobs guide WHAT...                 say what you want to work on, and an agent suggests a setup. If bobs asks: bobs guide yes
  bobs mode [guided|bare]            how the board starts: with the guide, or with only the list of projects

  bobs project add FOLDER [NAME]     add a project
       [--skills A,B]                skills to use in it; none are on otherwise
  bobs project remove NAME           forget it; its files and history stay
  bobs projects                      list them
  bobs card add claude [NAME]        add Claude Code, on your own plan
  bobs card add codex [NAME]         add Codex, on your own plan
  bobs card add antigravity [NAME]   add Google's Antigravity CLI (agy), on your own plan
       [--model M] [--program PATH]
  bobs card add openrouter [NAME]    add a model at OpenRouter, paid from your credits
       --model M [--providers A,B]   only these providers may run it
       [--may-keep | --may-train]    let them keep your work, or also train on it, instead of only
                                     asking those that count as keeping nothing
       [--effort E] [--context N] [--vision] [--max-tokens N] [--program PATH]
  bobs card add acp NAME COMMAND...  add any other agent that speaks the Agent Client Protocol, as you set it up:
                                     bobs card add acp goose -- goose acp
       [--model M] [--mode M --look-mode M]   by its own names; look-mode is for when it may only look
  bobs card add URL [NAME]           add a model server, such as http://127.0.0.1:8001/v1
       [--model M] [--context N] [--vision]
       [--max-tokens N]              cut answers off there, instead of watching for repeats
  bobs card on|off NAME              have it work in a project or not
       [--project P]
  bobs card remove NAME
  bobs model CARD [MODEL]            the models it can have, or swap to one; 'default' is the agent's own
       [--context N] [--vision]      for a model server's or OpenRouter's
       [--may-keep | --may-train | --keep-nothing]   for OpenRouter's
  bobs cards                         list them
  bobs key openrouter                save your OpenRouter key; --clear removes it
  bobs roles [--project P]           what each card does in a project
  bobs role CARD ROLE[,ROLE]         change that: lead, worker, researcher, reviewer
       [--priority N] [--project P]  the lowest number gets the lead's work first

  bobs job new WHAT...               the lead plans it, the cards do it, and another card checks it
       [--project P] [--detach]
  bobs jobs                          list them
  bobs job show|watch|stop N
  bobs job answer N TEXT...          answer its question; it goes on with that
  bobs job resume N [TEXT...]        go on with one that stopped or failed
  bobs memory [--all]                what the agents know about a project; --all with what was retired
  bobs memory add TEXT...            [--kind fact|decision|convention|lesson]
  bobs memory edit NAME TEXT...
  bobs memory pin|unpin|retire|restore NAME

  bobs skills                        the skills that all agents share, and those that wait for you
  bobs skill show NAME               read one
  bobs skill add PLACE [NAME...]     add from 'installed', a folder or a git address; without names: list them
  bobs skill approve NAME            read one that waits, and share it with all projects
  bobs skill reject NAME             throw one away that waits
  bobs skill remove NAME             take one away from all agents
  bobs skill on|off NAME...          use skills in a project or not; none are on at first
       [--project P]
  bobs skill folder [PATH]           where they are, or keep them somewhere else

  bobs send CARD MESSAGE...          give a card something to do, and watch; 'everyone' asks all of them
       [--project P] [--fresh] [--detach]
  bobs watch [--run N] [--all]       watch a project
       [--project P]
  bobs stop [CARD] [--project P]     stop a card, or everything in the project
  bobs status                        what's working now
  bobs about [TEXT...]               what all agents are told about you; --clear removes it
  bobs service [on|off]              start bobs when you log in, or not
  bobs import [FOLDER]               bring cards, roles, lessons and history over from the Python version
       [--project P]
  bobs doctor                        check that everything works
  bobs shutdown                      stop everything, and the daemon

Without --project, it's the project whose folder you're in. Ctrl-C only stops watching; the work goes on.
Put -- before a message that starts with --. To have a skill used, name it in the message, such as /research.";

type Done = Result<ExitCode, String>;

pub fn run(arguments: &[String]) -> Done {
    let paths = Paths::from_env()?;
    let (command, rest) = arguments.split_first().map_or(("", &[][..]), |(c, r)| (c.as_str(), r));
    match (command, rest.first().map(String::as_str)) {
        ("help" | "--help" | "-h", _) => println!("{HELP}"),
        ("--version" | "version", _) => println!("bobs {}", env!("CARGO_PKG_VERSION")),
        ("daemon", None) => daemon::run(&paths)?,
        ("doctor", None) => return Ok(if doctor::run(&paths)? { ExitCode::SUCCESS } else { ExitCode::FAILURE }),
        ("about", _) => about::run(&paths, rest)?,
        ("key", _) => key::run(&paths, rest)?,
        ("service", None) => service::show(),
        ("service", Some("on")) => service::on(&paths)?,
        ("service", Some("off")) => service::off()?,
        ("import", _) => import::run(paths, rest)?,
        ("guide", _) => return guide(paths, rest),
        ("mode", _) => mode(paths, rest)?,
        ("project", Some("add")) => add_project(paths, &rest[1..])?,
        ("project", Some("remove")) => simple(paths, &rest[1..], |project| Request::RemoveProject { project })?,
        ("card", Some("add")) => add_card(paths, &rest[1..])?,
        ("card", Some("on" | "off")) => switch_card(paths, rest)?,
        ("card", Some("remove")) => simple(paths, &rest[1..], |card| Request::RemoveCard { card })?,
        ("model", _) => model(paths, rest)?,
        ("roles", _) => roles(paths, rest)?,
        ("role", _) => role(paths, rest)?,
        ("projects", None) => {
            for p in overview(&Client::start(paths)?)?.projects {
                println!("{}  {}", p.project.name, printable(&p.project.folder));
            }
        }
        ("cards", None) => {
            for c in overview(&Client::start(paths)?)?.cards {
                let limit = |most: Option<u64>| most.map_or(String::new(), |most| format!(", answers cut off at {most}"));
                let place = match &c.card.kind {
                    CardKind::ModelServer(s) => format!(" at {}, {} tokens of context{}", s.url, s.context, limit(s.max_tokens)),
                    CardKind::OpenRouter(s) => {
                        let only =
                            if s.providers.is_empty() { String::new() } else { format!(", only from {}", s.providers.join(" and ")) };
                        let effort = s.effort.as_ref().map_or(String::new(), |e| format!(", effort {e}"));
                        format!(", {} tokens of context{}{only}{effort}", s.context, limit(s.max_tokens))
                    }
                    CardKind::Acp(s) => {
                        let modes = s.mode.as_ref().zip(s.look_mode.as_ref());
                        let modes = modes.map_or(String::new(), |(work, look)| format!(", mode {work}, or {look} if it may only look"));
                        format!(", started with `{}`{modes}", s.command.join(" "))
                    }
                    CardKind::ClaudeCode(_) | CardKind::Codex(_) | CardKind::Antigravity(_) => String::new(),
                };
                println!("{}  {}{}", c.card.name, printable(&c.card.runs_on()), printable(&place));
            }
        }
        ("jobs", _) => jobs::list(paths, rest)?,
        ("job", _) => return jobs::run(paths, rest),
        ("memory", _) => jobs::memory(paths, rest)?,
        ("skills", None) => skills::list(paths)?,
        ("skill", _) => skills::run(paths, rest)?,
        ("status", None) => status(paths)?,
        ("send", _) => return send(paths, rest),
        ("watch", _) => return watch(paths, rest),
        ("stop", _) => {
            let given = Given::read(rest, &["project"], &[])?;
            given.no_more(1)?;
            let client = Client::start(paths)?;
            let project = given.project(&client)?;
            client.ask(&Request::Stop { project, card: given.rest.first().cloned() })?;
            println!("stopping");
        }
        ("shutdown", None) => match Client::existing(paths)? {
            Some(client) => {
                client.ask(&Request::Shutdown)?;
                println!("stopped");
            }
            None => println!("it isn't running"),
        },
        (project, None) => {
            let own = paths.clone();
            let client = Client::start(paths)?;
            let known = overview(&client)?.projects;
            let open = if project.is_empty() {
                here(&known)
            } else if known.iter().any(|p| p.project.name == project) {
                Some(project.to_string())
            } else {
                return Err(format!("no such command or project: {}. Try `bobs help`", shown(project)));
            };
            bobs_tui::run(Arc::new(client), open, offer(&own))?;
        }
        _ => {
            let words: Vec<_> = arguments.iter().map(|a| shown(a)).collect();
            return Err(format!("no such command: {}. Try `bobs help`", words.join(" ")));
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// The folder you're in, if it could be a project.
fn offer(paths: &Paths) -> Option<String> {
    let folder = std::env::current_dir().ok().and_then(|d| bobs_engine::can_be_project(paths, &d).ok());
    folder.and_then(|f| f.into_os_string().into_string().ok())
}

/// A word that was typed, unless it's a key, such as after a misspelled `bobs key`. That must not come back in what's printed.
fn shown(word: &str) -> &str {
    if has_secret(word) { "(a key)" } else { word }
}

impl bobs_tui::Daemon for Client {
    fn ask(&self, request: &Request) -> Result<Reply, String> {
        Client::ask(self, request)
    }

    fn stream(&self, request: &Request) -> Result<Box<dyn Iterator<Item = Result<Reply, String>>>, String> {
        Ok(Box::new(Client::stream(self, request)?))
    }
}

/// What came after a command: `--name value`, `--flag` and the rest.
pub struct Given {
    values: Vec<(String, String)>,
    flags: Vec<String>,
    pub rest: Vec<String>,
}

impl Given {
    pub fn read(arguments: &[String], values: &[&str], flags: &[&str]) -> Result<Self, String> {
        let mut given = Given { values: Vec::new(), flags: Vec::new(), rest: Vec::new() };
        let mut all = arguments.iter();
        while let Some(argument) = all.next() {
            match argument.strip_prefix("--") {
                Some("") => given.rest.extend(all.by_ref().cloned()),
                Some(name) if flags.contains(&name) => given.flags.push(name.into()),
                Some(name) if values.contains(&name) => {
                    given.values.push((name.into(), all.next().ok_or(format!("--{name} needs a value"))?.clone()));
                }
                Some(_) => return Err(format!("{argument} isn't an option here")),
                None => given.rest.push(argument.clone()),
            }
        }
        Ok(given)
    }

    pub fn flag(&self, name: &str) -> bool {
        self.flags.iter().any(|f| f == name)
    }

    pub fn value(&self, name: &str) -> Option<&str> {
        self.values.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
    }

    fn number(&self, name: &str) -> Result<Option<u64>, String> {
        self.value(name).map(|v| v.parse().map_err(|_| format!("--{name} must be a number"))).transpose()
    }

    /// What providers at OpenRouter may do with the work, if the owner says so.
    fn data(&self) -> Result<Option<Data>, String> {
        let mut all = self.flags.iter().filter_map(|f| Data::parse(f));
        let data = all.next();
        if all.next().is_some() { Err("choose one of --may-keep, --may-train and --keep-nothing".into()) } else { Ok(data) }
    }

    pub fn no_more(&self, most: usize) -> Result<(), String> {
        self.rest.get(most).map_or(Ok(()), |extra| Err(format!("what's \"{extra}\" for? Try `bobs help`")))
    }

    /// The project that was named, or the one this folder is in.
    pub fn project(&self, client: &Client) -> Result<String, String> {
        if let Some(name) = self.value("project") {
            return Ok(name.into());
        }
        here(&overview(client)?.projects).ok_or("this folder isn't in a project; use --project, or `bobs project add .`".into())
    }
}

/// The project that the current folder is in.
pub fn here(projects: &[ProjectState]) -> Option<String> {
    let here = std::env::current_dir().and_then(|d| d.canonicalize()).ok()?;
    projects.iter().find(|p| here.starts_with(&p.project.folder)).map(|p| p.project.name.clone())
}

pub fn overview(client: &Client) -> Result<Overview, String> {
    match client.ask(&Request::Overview { follow: false })? {
        Reply::Overview(overview) => Ok(overview),
        _ => Err("the daemon gave a strange answer".into()),
    }
}

fn roles(paths: Paths, arguments: &[String]) -> Result<(), String> {
    let given = Given::read(arguments, &["project"], &[])?;
    given.no_more(0)?;
    let client = Client::start(paths)?;
    let (name, all) = (given.project(&client)?, overview(&client)?);
    let project = all.projects.iter().find(|p| p.project.name == name).ok_or(format!("there's no project called {name}"))?;
    for c in &all.cards {
        let seat = project.project.seat(&c.card);
        let off = if project.project.off.contains(&c.card.name) { "  (off)" } else { "" };
        println!("{}  {}  priority {}{off}", c.card.name, seat.names(), seat.priority);
    }
    Ok(())
}

/// List the models a card can have, or give it one.
fn model(paths: Paths, arguments: &[String]) -> Result<(), String> {
    let given = Given::read(arguments, &["context"], &["vision", "may-keep", "may-train", "keep-nothing"])?;
    given.no_more(2)?;
    let name = given.rest.first().ok_or("which card? `bobs cards` lists them")?;
    let client = Client::start(paths)?;
    let all = overview(&client)?;
    let card = &all.cards.iter().find(|c| c.card.name == *name).ok_or(format!("there's no card called {name}"))?.card;
    let (server, router) = (matches!(card.kind, CardKind::ModelServer(_)), matches!(card.kind, CardKind::OpenRouter(_)));
    if !server && !router && (given.flag("vision") || given.value("context").is_some()) {
        return Err("--context and --vision are for model servers and OpenRouter".into());
    }
    let data = given.data()?;
    if data.is_some() && !router {
        return Err("what providers may do with your work can only be chosen for a card at OpenRouter".into());
    }
    if data.is_some() && given.rest.len() < 2 {
        return Err(format!("say the model too, also if it stays the same: bobs model {name} MODEL and then the option"));
    }
    let offers = || match client.ask(&Request::CardModels { card: name.clone() })? {
        Reply::CardModels { offers } => Ok(offers),
        _ => Err("the daemon gave a strange answer".to_string()),
    };
    let Some(wanted) = given.rest.get(1) else {
        println!("{name} runs on {}. It could have:", printable(&card.runs_on()));
        for o in offers()? {
            let size = o.context.map(|c| format!("{c} tokens of context")).unwrap_or_default();
            let shown = if o.model.as_ref() == Some(&o.name) { "" } else { &o.name };
            let about: Vec<_> =
                [shown, &o.about, o.url.as_deref().unwrap_or_default(), &size].into_iter().filter(|t| !t.is_empty()).collect();
            println!("  {}  {}", printable(o.model.as_deref().unwrap_or("default")), printable(&about.join(", ")));
        }
        return Ok(());
    };
    let mut offer = if server {
        let found = offers()?.into_iter().find(|o| o.model.as_ref() == Some(wanted));
        found.ok_or(format!("no server here has {wanted}; `bobs model {name}` lists what there is"))?
    } else {
        // The agent itself says if it doesn't know this one. New ones aren't always listed.
        ModelOffer { model: Some(wanted.clone()).filter(|m| m != "default"), ..ModelOffer::default() }
    };
    offer.context = given.number("context")?.or(offer.context);
    let mut kind = card.kind.with_model(&offer)?;
    match &mut kind {
        CardKind::ModelServer(s) => s.vision |= given.flag("vision"),
        CardKind::OpenRouter(s) => {
            s.vision |= given.flag("vision");
            s.data = data.unwrap_or(s.data);
        }
        CardKind::ClaudeCode(_) | CardKind::Codex(_) | CardKind::Antigravity(_) | CardKind::Acp(_) => {}
    }
    client.ask(&Request::ChangeCard { card: name.clone(), kind: kind.clone() })?;
    println!("{name} now runs on {}", printable(&Card { kind, ..card.clone() }.runs_on()));
    Ok(())
}

fn role(paths: Paths, arguments: &[String]) -> Result<(), String> {
    let given = Given::read(arguments, &["project", "priority"], &[])?;
    given.no_more(2)?;
    let [card, roles] = &given.rest[..] else { return Err("give a card and its roles, such as `bobs role qwen worker,reviewer`".into()) };
    let parse = |r: &str| Role::parse(r.trim()).ok_or(format!("{r} isn't a role; there are lead, worker, researcher and reviewer"));
    let roles = roles.split(',').map(parse).collect::<Result<Vec<_>, _>>()?;
    let client = Client::start(paths)?;
    let (name, all) = (given.project(&client)?, overview(&client)?);
    let project = all.projects.iter().find(|p| p.project.name == name).ok_or(format!("there's no project called {name}"))?;
    let old = all.cards.iter().find(|c| c.card.name == *card).ok_or(format!("there's no card called {card}"))?;
    let priority = match given.number("priority")? {
        Some(n) => u32::try_from(n).map_err(|_| "the priority must be from 1 to 99")?,
        None => project.project.seat(&old.card).priority,
    };
    client.ask(&Request::SetSeat { project: name, card: card.clone(), seat: Seat { roles, priority } })?;
    println!("ok");
    Ok(())
}

fn switch_card(paths: Paths, arguments: &[String]) -> Result<(), String> {
    let given = Given::read(arguments, &["project"], &[])?;
    let [what, card] = &given.rest[..] else { return Err("give one card, such as `bobs card off qwen`".into()) };
    let client = Client::start(paths)?;
    let project = given.project(&client)?;
    client.ask(&Request::SwitchCard { project: project.clone(), card: card.clone(), on: what == "on" })?;
    println!("switched {what} in {project}");
    Ok(())
}

/// A command with one name.
fn simple(paths: Paths, arguments: &[String], request: impl Fn(String) -> Request) -> Result<(), String> {
    let [name] = arguments else { return Err("give one name".into()) };
    Client::start(paths)?.ask(&request(name.clone()))?;
    println!("ok");
    Ok(())
}

fn add_project(paths: Paths, arguments: &[String]) -> Result<(), String> {
    let given = Given::read(arguments, &["skills"], &[])?;
    given.no_more(2)?;
    let folder = given.rest.first().ok_or("which folder?")?;
    let folder = Path::new(folder).canonicalize().map_err(|e| format!("{folder}: {e}"))?;
    let name = match given.rest.get(1) {
        Some(name) => name.clone(),
        None => folder.file_name().unwrap_or_default().to_string_lossy().to_lowercase().replace([' ', '.'], "-"),
    };
    let mut project = Project {
        name,
        folder: folder.to_str().ok_or("the folder's name isn't valid text")?.into(),
        off: Vec::new(),
        seats: Default::default(),
        skills: Vec::new(),
        skills_off: Vec::new(),
    };
    let client = Client::start(paths)?;
    if let Some(wanted) = given.value("skills") {
        let wanted: Vec<_> = wanted.split(',').map(str::trim).filter(|s| !matches!(*s, "" | "none")).collect();
        let all: Vec<_> = overview(&client)?.skills.into_iter().filter(|s| s.waiting.is_none()).map(|s| s.name).collect();
        if let Some(name) = wanted.iter().find(|w| !all.iter().any(|s| s == *w)) {
            return Err(format!("there's no shared skill {name}"));
        }
        project.skills = all.into_iter().filter(|s| wanted.contains(&s.as_str())).collect();
    }
    client.ask(&Request::AddProject { project: project.clone(), create: false })?;
    println!("added {}", project.name);
    Ok(())
}

fn add_card(paths: Paths, arguments: &[String]) -> Result<(), String> {
    let options = ["model", "context", "max-tokens", "program", "providers", "effort", "mode", "look-mode"];
    let given = Given::read(arguments, &options, &["vision", "may-keep", "may-train", "keep-nothing"])?;
    let what = given.rest.first().ok_or("add what? claude, codex, antigravity, openrouter, acp or a server's address")?;
    // The rest is the command that starts it.
    let acp = what == "acp";
    if !acp {
        given.no_more(2)?;
    }
    let (mode, look_mode) = (given.value("mode"), given.value("look-mode"));
    if !acp && (mode.is_some() || look_mode.is_some()) {
        return Err("--mode and --look-mode are for cards that are added with acp".into());
    }
    let data = given.data()?;
    // Whoever says who may see the work must not be ignored.
    if what != "openrouter" && (data.is_some() || given.value("providers").is_some() || given.value("effort").is_some()) {
        return Err("--providers, --effort, --may-keep, --may-train and --keep-nothing are for cards at OpenRouter".into());
    }
    let client = Client::start(paths)?;
    let own = || Subscription { model: given.value("model").map(Into::into), program: given.value("program").map(Into::into) };
    let (name, kind) = match what.as_str() {
        "claude" => ("claude".into(), CardKind::ClaudeCode(own())),
        "codex" => ("codex".into(), CardKind::Codex(own())),
        "antigravity" | "agy" => ("antigravity".into(), CardKind::Antigravity(own())),
        "openrouter" => {
            let model = given.value("model").ok_or("say which model: --model deepseek/deepseek-v4.1-flash-1214")?;
            // As OpenRouter writes them. An empty list would mean all of them.
            let name = |p: &str| Some(p.trim().trim_end_matches('/').to_lowercase()).filter(|p| !p.is_empty());
            let providers: Vec<_> = given.value("providers").unwrap_or_default().split(',').filter_map(name).collect();
            if given.value("providers").is_some() && providers.is_empty() {
                return Err("which providers? Such as --providers fireworks,together/us".into());
            }
            let settings = OpenRouter {
                model: model.into(),
                context: given.number("context")?.unwrap_or(0),
                vision: given.flag("vision"),
                max_tokens: given.number("max-tokens")?,
                data: data.unwrap_or_default(),
                providers,
                effort: given.value("effort").map(Into::into),
                program: given.value("program").map(Into::into),
            };
            (short_name(model), CardKind::OpenRouter(Box::new(settings)))
        }
        "acp" => {
            let command = given.rest.get(2..).filter(|c| !c.is_empty());
            let command = command.ok_or("give it a name, and the command that starts it: bobs card add acp goose -- goose acp")?;
            if ["program", "context", "max-tokens"].iter().any(|o| given.value(o).is_some()) || given.flag("vision") {
                return Err("for a card that's added with acp there are only --model, --mode and --look-mode".into());
            }
            let own = |value: Option<&str>| value.map(Into::into);
            let settings = Acp { command: command.to_vec(), model: own(given.value("model")), mode: own(mode), look_mode: own(look_mode) };
            (String::new(), CardKind::Acp(settings)) // the name was given
        }
        url => {
            let Reply::Models { models } = client.ask(&Request::Models { url: url.into() })? else {
                return Err("the daemon gave a strange answer".into());
            };
            let mut server = ModelServer::choose(url, &models, given.value("model"), given.number("context")?)?;
            server.vision = given.flag("vision");
            server.max_tokens = given.number("max-tokens")?;
            (server.short_name(), CardKind::ModelServer(server))
        }
    };
    let card = Card { name: given.rest.get(1).cloned().unwrap_or(name), lead: false, kind };
    client.ask(&Request::AddCard { card: card.clone() })?;
    println!("added {}: {}", card.name, printable(&card.runs_on()));
    Ok(())
}

fn status(paths: Paths) -> Result<(), String> {
    let Some(client) = Client::existing(paths)? else {
        println!("the daemon isn't running");
        return Ok(());
    };
    if let Reply::Status { running, .. } = client.ask(&Request::Status)? {
        if running.is_empty() {
            println!("nothing is working");
        }
        for r in running {
            println!(
                "{}  {} is working{} (run {})",
                r.project,
                r.agent,
                r.job.map_or(if r.everyone { " for everyone" } else { "" }.to_string(), |j| format!(" on job {j}")),
                r.run
            );
        }
    }
    Ok(())
}

fn send(paths: Paths, arguments: &[String]) -> Done {
    let given = Given::read(arguments, &["project"], &["fresh", "detach"])?;
    let (card, words) = given.rest.split_first().ok_or("send it to which card?")?;
    let client = Client::start(paths)?;
    let request = Request::Send {
        project: given.project(&client)?,
        card: card.clone(),
        text: words.join(" "),
        fresh: given.flag("fresh"),
        follow: !given.flag("detach"),
    };
    let mut replies = client.stream(&request)?;
    let runs = match replies.next() {
        Some(Ok(Reply::Started { runs })) => runs,
        Some(Err(why)) => return Err(why),
        _ => return Err("the daemon gave a strange answer".into()),
    };
    for r in &runs {
        if r.joined {
            eprintln!("{} is already working (run {}) and gets this as soon as it can.", r.card, r.run);
        } else if given.flag("detach") {
            println!("run {} ({})", r.run, r.card);
        }
    }
    if given.flag("detach") { Ok(ExitCode::SUCCESS) } else { follow(replies, if runs.len() > 1 { Chat::Several } else { Chat::One }) }
}

fn guide(paths: Paths, arguments: &[String]) -> Done {
    let given = Given::read(arguments, &[], &[])?;
    let folder = offer(&paths);
    let client = Client::start(paths)?;
    // In a project's folder, there's nothing new to offer.
    let folder = folder.filter(|_| here(&overview(&client).map(|o| o.projects).unwrap_or_default()).is_none());
    let mut replies = client.stream(&Request::Guide { text: given.rest.join(" "), folder, follow: true })?;
    match replies.next() {
        Some(Ok(Reply::Started { .. })) => follow(replies, Chat::Guide),
        Some(Err(why)) => Err(why),
        _ => Err("the daemon gave a strange answer".into()),
    }
}

fn mode(paths: Paths, arguments: &[String]) -> Result<(), String> {
    let given = Given::read(arguments, &[], &[])?;
    given.no_more(1)?;
    let client = Client::start(paths)?;
    let Some(word) = given.rest.first() else {
        println!("{}", if overview(&client)?.guide.on { "guided" } else { "bare" });
        return Ok(());
    };
    client.ask(&Request::Guided { on: mode_of(word)? })?;
    println!("ok");
    Ok(())
}

/// The mode that a word means.
fn mode_of(word: &str) -> Result<bool, String> {
    match word {
        "guided" => Ok(true),
        "bare" => Ok(false),
        other => Err(format!("there's no mode {}, only guided and bare", shown(other))),
    }
}

fn watch(paths: Paths, arguments: &[String]) -> Done {
    let given = Given::read(arguments, &["project", "run"], &["all"])?;
    given.no_more(0)?;
    let client = Client::start(paths)?;
    let run = given.number("run")?;
    let after = (run.is_some() || given.flag("all")).then_some(0);
    let replies = client.stream(&Request::Watch { project: given.project(&client)?, run, after, recent: None })?;
    follow(replies, Chat::Several)
}

/// Show events until there are no more. The exit code says how it ended; for more than one run, the worst counts.
fn follow(replies: Replies, chat: Chat) -> Done {
    let (mut show, mut worst) = (Show::new(chat), None);
    for reply in replies {
        if let Reply::Event { event } = reply? {
            if show.event(&event).is_err() {
                return Ok(ExitCode::SUCCESS); // whoever was reading has gone, as with `| head`
            }
            if let What::Ended { state, .. } = event.what {
                let code = match state {
                    EndState::Done => 0,
                    EndState::Stopped | EndState::Error => 1,
                    EndState::Blocked => 2,
                };
                worst = worst.max(Some(code));
            }
        }
    }
    worst.map(ExitCode::from).ok_or("the daemon stopped".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mode_that_was_meant_to_be_a_key_isnt_shown() {
        // Put together here, so that this file has nothing in it that looks like a key.
        let key = format!("sk-proj-{}", "a1b2c3d4e5f6g7h8i9j0k1l2m3n4o5p6");
        assert_eq!(mode_of(&key).unwrap_err(), "there's no mode (a key), only guided and bare");
        assert_eq!(mode_of("guided"), Ok(true));
        assert_eq!(mode_of("bare"), Ok(false));
        assert_eq!(mode_of("loud").unwrap_err(), "there's no mode loud, only guided and bare");
    }
}
