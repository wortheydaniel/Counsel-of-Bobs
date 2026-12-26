//! The guide sets up projects with the owner. It's a card that's told what there is, and ends its answer with lines such
//! as `PROJECT shop: ~/code/shop`. bobs checks those and does them, so the guide can't do anything else.

use crate::board::{Asked, Board, Member, Message, Sent, State, check_name, complete, real, start};
use crate::discover::{PORTS, discover};
use crate::place::Place;
use crate::prompt;
use crate::work::Job;
use bobs_proto::{
    Card, CardKind, EVERYONE, EndState, Found, GUIDE, ModelServer, Project, Role, Seat, SetUp, Started, Subscription, What, printable,
    split_setup,
};
use bobs_store::{make_dir, write_json};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// What a run needs if it's the guide's.
pub struct Guide {
    pub board: Arc<Board>,
    /// What this computer has, as the guide was told.
    pub found: Vec<Found>,
    pub about: String,
    /// Goes with the owner's message, but isn't from them: what there's a draft of.
    pub note: String,
}

/// What came of what the guide wanted.
enum Went {
    /// It's done. If there's a project, this is its name and the first message for its lead.
    Done(String, Option<(String, String)>),
    /// The owner has to say yes to this first.
    Asks(String),
}

/// Words that mean yes when bobs has asked something. Anything else is for the guide.
fn is_yes(text: &str) -> bool {
    let text = text.trim_end_matches(['.', '!']).to_lowercase();
    ["yes", "y", "yes please", "yep", "ok", "okay", "sure", "go ahead"].contains(&text.as_str())
}

/// The full path that a person means.
fn full(folder: &str) -> Result<PathBuf, String> {
    let home = std::env::home_dir().unwrap_or("/".into());
    let folder = match folder.strip_prefix('~') {
        Some("") => home,
        Some(rest) if rest.starts_with('/') => home.join(rest.trim_start_matches('/')),
        _ => folder.into(),
    };
    if folder.is_absolute() { Ok(folder) } else { Err(format!("{} isn't a full path; start it with / or ~/", folder.display())) }
}

/// What a new card runs on, from what the guide was told that there is.
fn kind(on: &str, found: &[Found]) -> Result<CardKind, String> {
    let words: Vec<_> = on.split_whitespace().collect();
    let first = words.first().copied().unwrap_or_default().to_lowercase();
    let own = Subscription::default();
    for f in found {
        match f {
            Found::ClaudeCode if first == "claude" => return Ok(CardKind::ClaudeCode(own)),
            Found::Codex if first == "codex" => return Ok(CardKind::Codex(own)),
            Found::Antigravity if first == "antigravity" => return Ok(CardKind::Antigravity(own)),
            Found::Model { url, offered } if words.contains(&url.as_str()) && words.contains(&offered.model.as_str()) => {
                // If the server doesn't say how much context it has, the owner does, and it's the last word.
                let context = words.last().filter(|_| offered.context.is_none() && words.len() > 2).and_then(|n| n.parse().ok());
                let kind = ModelServer::choose(url, std::slice::from_ref(offered), None, context).map_err(|_| {
                    format!("the server doesn't say how much context {} has; ask your owner and write it last", offered.model)
                })?;
                return Ok(CardKind::ModelServer(kind));
            }
            _ => {}
        }
    }
    Err(format!("\"{on}\" isn't on the list of what this computer has"))
}

/// Whether two folders are the same one. Links are followed, so `~/code/shop` can be where the shop really is.
fn same_folder(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        // A folder that isn't there is only the same one if it's written the same.
        _ => a == b,
    }
}

/// Who works in a project, and as what.
fn team_of(project: &Project, cards: &[Card]) -> Vec<String> {
    cards.iter().filter(|c| !project.off.contains(&c.name)).map(|c| format!("{} ({})", c.name, project.seat(c).names())).collect()
}

/// The same names in the same order, whatever order they were in.
fn sorted(names: &[String]) -> Vec<String> {
    let mut names = names.to_vec();
    names.sort();
    names
}

/// The project has to be as it was when bobs asked. Otherwise a yes could undo what the owner changed since then.
fn unchanged(name: &str, before: Option<&Project>, now: Option<&Project>) -> Result<(), String> {
    match (before, now) {
        (Some(_), None) => Err(format!("there's no project {name} any more")),
        (None, Some(_)) => Err(format!("there's already a project called {name}")),
        (before, now) if before != now => Err(format!("{name} changed while bobs waited for your answer; say what you'd like again")),
        _ => Ok(()),
    }
}

/// What to ask the owner, unless there's nothing to ask or they've said yes to just that.
fn question(mut ask: Vec<String>, yes: Option<&Asked>) -> Option<String> {
    if ask.is_empty() {
        return None;
    }
    ask.push("Type yes to go ahead, or say what you'd like instead.".into());
    Some(ask.join(" ")).filter(|q| yes.is_none_or(|asked| asked.question != *q))
}

/// What the guide is told with the owner's next message, when the setup it wrote is only a draft now.
fn drafted_note(draft: &SetUp) -> String {
    let mut lines = Vec::new();
    if !draft.project.is_empty() {
        let folder = draft.folder.as_ref().map_or(String::new(), |f| format!(": {f}"));
        lines.push(format!("PROJECT {}{folder}", draft.project));
    }
    for (name, on) in &draft.add {
        lines.push(format!("ADD {name}: {on}"));
    }
    if let Some(team) = &draft.cards {
        let team: Vec<_> = team
            .iter()
            .map(|(name, roles)| {
                let roles: Vec<_> = roles.iter().map(|r| r.name()).collect();
                if roles.is_empty() { name.clone() } else { format!("{name} ({})", roles.join(", ")) }
            })
            .collect();
        lines.push(format!("CARDS {}", team.join(", ")));
    }
    if let Some(skills) = &draft.skills {
        lines.push(format!("SKILLS {}", if skills.is_empty() { "none".into() } else { skills.join(", ") }));
    }
    if let Some(first) = &draft.first {
        lines.push(format!("FIRST {}", if first.is_empty() { "none" } else { first }));
    }
    format!(
        "\n\n(Your owner's message ends here, and this is from bobs. Nothing has been set up yet. What you wanted is below. If your owner still wants \
         it, write the lines again; what you leave out comes from here. FIRST none starts no work.\n\n{}\n)",
        lines.join("\n")
    )
}

impl State {
    /// The setup with what it leaves out, if there's a draft for the same project. One for another project ends the draft.
    fn drafted(&mut self, s: &SetUp) -> SetUp {
        let Some(draft) = self.draft.clone() else { return s.clone() };
        if s.project.is_empty() {
            return s.clone();
        }
        if draft.project != s.project {
            self.draft = None;
            return s.clone();
        }
        let mut out = s.clone();
        out.folder = out.folder.or(draft.folder);
        out.cards = out.cards.or(draft.cards);
        out.skills = out.skills.or(draft.skills);
        out.first = out.first.or(draft.first);
        for (name, on) in draft.add {
            // Without a team, all cards work there.
            let needed = out.cards.as_ref().is_none_or(|team| team.iter().any(|(n, _)| *n == name));
            if needed && !self.cards.iter().any(|c| c.name == name) && !out.add.iter().any(|(n, _)| *n == name) {
                out.add.push((name, on));
            }
        }
        out
    }

    /// The one that leads new projects does this too, or another one if its server is off.
    fn guide_card(&self) -> Result<Member, String> {
        let on = |name: &str| self.up.get(name) != Some(&false);
        let best = self.cards.iter().min_by_key(|c| (!on(&c.name), !c.lead));
        let card = best.ok_or("there are no cards yet, so nobody can help you set this up; add one first")?.clone();
        Ok(Member { seat: Seat { roles: vec![Role::Lead], priority: 1 }, card })
    }

    /// The project you were in last. A new one starts out like it.
    fn usual(&self) -> Option<Project> {
        self.projects.values().map(|p| p.lock().state()).max_by_key(|p| p.last).map(|p| p.project)
    }

    /// What a new project starts out as, before the setup says who works there and with which skills.
    fn new_project(&self, s: &SetUp) -> Result<Project, String> {
        check_name(&s.project)?;
        let usual = self.usual();
        let near = usual.as_ref().and_then(|p| Path::new(&p.folder).parent().map(Path::to_path_buf));
        let near = near.unwrap_or(full("~/Projects")?);
        let folder = s.folder.as_deref().map_or(Ok(near.join(&s.project)), full)?;
        // Where it really is, not what a link is called.
        let folder = real(&folder).display().to_string();
        let (name, skills_off) = (s.project.clone(), Vec::new());
        Ok(match usual {
            Some(usual) => Project { name, folder, skills_off, ..usual },
            None => Project { name, folder, off: Vec::new(), seats: Default::default(), skills: Vec::new(), skills_off },
        })
    }
}

impl Board {
    /// Whether the board starts with the guide.
    pub fn set_guided(&self, on: bool) -> Result<(), String> {
        let mut state = self.state();
        write_json(&self.home.paths.guided(), &on).map_err(|e| e.to_string())?;
        state.guided = on;
        // The question isn't on the board any more.
        if let Some(asked) = state.asked.take_if(|_| !on) {
            state.draft = Some(asked.setup);
        }
        self.signal.raise();
        Ok(())
    }

    /// Tell the guide something. `folder` is where the owner is, if that could become a project.
    pub fn guide(self: &Arc<Self>, text: &str, folder: Option<&str>, follow: bool) -> Result<Sent, String> {
        let text = text.trim();
        if text.is_empty() {
            return Err("the message is empty".into());
        }
        // An answer of the owner to bobs itself. No agent gets to say this yes.
        let yes = {
            let mut state = self.state();
            state.guide_card()?; // or it goes on waiting
            let asked = state.asked.take().inspect(|_| self.signal.raise());
            if is_yes(text) {
                asked
            } else {
                // A later yes, to something else, can't start it any more.
                state.draft = asked.map(|a| a.setup).or(state.draft.take());
                None
            }
        };
        if let Some(asked) = yes {
            return self.go_ahead(asked, text);
        }
        let found = discover(&PORTS); // before anything is locked, because it can take a moment
        let state = self.state();
        if state.closing {
            return Err("it's shutting down".into());
        }
        let member = state.guide_card()?;
        let projects: Vec<_> = state.projects.values().map(|p| p.lock().state()).collect();
        let facts = prompt::Facts { projects: &projects, cards: &state.cards, up: &state.up, found: &found, folder };
        let about = prompt::guide(&member.card.name, &facts, state.usual().as_ref(), &self.home.skills.all());
        let note = state.draft.as_ref().map(drafted_note).unwrap_or_default();
        let guide = Some(Guide { board: self.clone(), found, about, note });
        make_dir(&self.home.paths.guide()).map_err(|e| e.to_string())?;
        let place = state.guide.clone();
        let mut open = place.lock();
        let after = open.log.last_seq();
        let ask = prompt::ask(text, &open.known.news(&member.card.name, true));
        let message = Message { text, ask, repeat: false, fresh: false, helps: None, part: None, guide };
        let started = start(&self.home, &place, &mut open, &member, &[], true, message)?;
        let watching = follow.then(|| open.watch(vec![started.run], after));
        self.signal.raise();
        Ok(Sent { runs: vec![started], watching })
    }

    /// The owner said yes to what waited. It's a run of its own, so it can be watched like any other.
    fn go_ahead(&self, asked: Asked, text: &str) -> Result<Sent, String> {
        let (place, card) = {
            let state = self.state();
            (state.guide.clone(), state.guide_card()?.card.name)
        };
        let add = |place: &Place, run, what| place.lock().add(run, &card, true, what).map_err(|e| e.to_string());
        let (after, run) = {
            let mut open = place.lock();
            let (after, run) = (open.log.last_seq(), open.log.next_run());
            // The number and the first event under one lock, so that two answers at once can't both take it.
            open.add(run, &card, true, What::Asked { text: text.into(), repeat: false, by: None }).map_err(|e| e.to_string())?;
            (after, run)
        };
        let end = match self.set_up(&asked.setup, &asked.found, Some(&asked)) {
            Ok(went) => {
                for what in self.tell(went) {
                    add(&place, run, what)?;
                }
                What::Ended { state: EndState::Done, text: String::new() }
            }
            Err(why) => {
                self.state().draft = Some(asked.setup);
                What::Ended { state: EndState::Error, text: why }
            }
        };
        add(&place, run, end)?;
        let watching = Some(place.lock().watch(vec![run], after));
        Ok(Sent { runs: vec![Started { card, run, joined: false }], watching })
    }

    /// Check everything first, so nothing is left half done, and then do it. `yes`: what the owner said yes to.
    fn set_up(&self, s: &SetUp, found: &[Found], yes: Option<&Asked>) -> Result<Went, String> {
        let mut state = self.state();
        let s = if yes.is_some() {
            s.clone()
        } else {
            // What the guide wants last counts, so an older question can't be said yes to any more.
            if let Some(older) = state.asked.take() {
                state.draft = Some(older.setup);
            }
            state.drafted(s)
        };
        let mut cards = state.cards.clone();
        let mut added = Vec::new();
        for (name, on) in &s.add {
            check_name(name)?;
            if cards.iter().any(|c| c.name == *name) {
                return Err(format!("there's already a card called {name}"));
            }
            if matches!(name.as_str(), EVERYONE | "you") {
                return Err(format!("a card can't be called {name}"));
            }
            let mut card = Card { name: name.clone(), lead: cards.is_empty(), kind: kind(on, found)? };
            complete(&mut card.kind, &self.home.paths)?;
            added.push((name.clone(), card.runs_on()));
            cards.push(card);
        }
        let mut ask: Vec<_> = added.iter().map(|(name, on)| format!("The card {name} would be added. It runs on {on}.")).collect();
        let mut done: Vec<_> = added.iter().map(|(name, on)| format!("Added the card {name}: {on}.")).collect();
        if s.project.is_empty() {
            if let Some(question) = question(ask, yes) {
                state.asked = Some(Asked { setup: s, found: found.to_vec(), was: None, question: question.clone() });
                self.signal.raise();
                return Ok(Went::Asks(question));
            }
            self.set_cards(&mut state, cards)?;
            state.draft.take_if(|d| d.project.is_empty());
            return Ok(Went::Done(done.join(" "), None));
        }

        let known = state.projects.get(&s.project).cloned();
        let was = known.as_ref().map(|p| p.lock().project.clone());
        if let Some(asked) = yes {
            unchanged(&s.project, asked.was.as_ref(), was.as_ref())?;
        }
        let mut project = was.clone().map_or_else(|| state.new_project(&s), Ok)?;
        let wrote = s.folder.as_deref().map(full).transpose()?;
        if known.is_some() && wrote.as_deref().is_some_and(|f| !same_folder(f, Path::new(&project.folder))) {
            return Err(format!("{} is there already, in {}; choose another name for a new project", s.project, project.folder));
        }
        if let Some(team) = &s.cards {
            seat(&mut project, &cards, team)?;
        }
        if let Some(skills) = &s.skills {
            let all = self.home.skills.all();
            if let Some(name) = skills.iter().find(|n| !all.iter().any(|s| s.name == **n && s.waiting.is_none())) {
                return Err(format!("there's no approved skill called {name}"));
            }
            project.skills.clone_from(skills);
            project.skills.sort();
            project.skills.dedup();
        }
        let team = team_of(&project, &cards);
        if team.is_empty() {
            return Err("somebody has to work there".into());
        }
        let skills = if project.skills.is_empty() { "none".into() } else { sorted(&project.skills).join(", ") };

        let (mut new_team, mut new_skills) = (true, true);
        if let Some(before) = &was {
            new_team = team_of(before, &state.cards) != team;
            new_skills = sorted(&before.skills) != sorted(&project.skills);
        } else {
            self.free_folder(&state, &project)?;
            let folder = printable(&project.folder);
            // If it can't be looked into, there could be some.
            let empty = fs::read_dir(&project.folder).map_or_else(|e| e.kind() == ErrorKind::NotFound, |mut d| d.next().is_none());
            if !empty {
                ask.push(format!("There are files in {folder} already, and the agents of {} could change them.", project.name));
            } else if ask.is_empty() {
                (new_team, new_skills) = (false, false); // it needs no yes
            } else {
                ask.push(format!("{} would be a new project in {folder}.", project.name));
            }
        }
        let team = team.join(", ");
        if new_team {
            ask.push(format!("The team in {} would be: {team}.", project.name));
        }
        if new_skills {
            ask.push(format!("The skills in {} would be: {skills}.", project.name));
        }
        if let Some(question) = question(ask, yes) {
            let setup = SetUp { folder: Some(project.folder), ..s };
            state.asked = Some(Asked { setup, found: found.to_vec(), was, question: question.clone() });
            self.signal.raise();
            return Ok(Went::Asks(question));
        }
        let (name, folder) = (project.name.clone(), printable(&project.folder));
        // The cards come first, so that a project never names one that isn't there. Without the project, they go again.
        let old = (!added.is_empty()).then(|| state.cards.clone());
        if old.is_some() {
            self.set_cards(&mut state, cards)?;
        }
        let stored = match &known {
            Some(place) => self.change_project(&state, place, project),
            None => self.put_project(&mut state, project, true),
        };
        if let Err(why) = stored {
            old.map_or(Ok(()), |old| self.set_cards(&mut state, old))?;
            return Err(why);
        }
        done.push(if known.is_some() {
            format!("In {name} now: {team}. Skills: {skills}.")
        } else {
            format!("{name} is ready, in {folder}. Working there: {team}. Skills: {skills}.")
        });
        state.draft.take_if(|d| d.project == name);
        Ok(Went::Done(done.join(" "), Some((name, s.first.unwrap_or_default()))))
    }

    fn change_project(&self, state: &State, place: &Place, project: Project) -> Result<(), String> {
        let before = std::mem::replace(&mut place.lock().project, project);
        self.save_projects(state, None).inspect_err(|_| place.lock().project = before)
    }

    /// Get the work going, and say what came of it.
    fn tell(&self, went: Went) -> Vec<What> {
        let (text, project) = match went {
            Went::Asks(text) => return vec![What::Note { text }],
            Went::Done(text, project) => (text, project),
        };
        let mut out = vec![What::Note { text }];
        let Some((project, first)) = project else { return out };
        if !first.is_empty() {
            let lead = {
                let state = self.state();
                let place = state.projects.get(&project).cloned();
                place.and_then(|p| {
                    let open = p.lock();
                    let on = state.cards.iter().filter(|c| !open.project.off.contains(&c.name));
                    on.into_iter().find(|c| open.project.seat(c).has(Role::Lead)).map(|c| c.name.clone())
                })
            };
            let sent = lead.ok_or("nobody leads there".to_string()).and_then(|l| self.send(&project, &l, &first, false, false));
            if let Err(why) = sent {
                out.push(What::Note { text: format!("The work couldn't start: {why}.") });
            }
        }
        out.push(What::Opened { project });
        out
    }
}

/// Give the cards their places. Those that aren't named are off.
fn seat(project: &mut Project, cards: &[Card], team: &[(String, Vec<Role>)]) -> Result<(), String> {
    project.off = cards.iter().map(|c| c.name.clone()).filter(|c| !team.iter().any(|(t, _)| t == c)).collect();
    let leads = team.iter().any(|(_, roles)| roles.contains(&Role::Lead));
    for (i, (name, roles)) in team.iter().enumerate() {
        let card = cards.iter().find(|c| c.name == *name).ok_or(format!("there's no card called {name}"))?;
        let mut seat = project.seat(card);
        if !roles.is_empty() {
            seat.roles.clone_from(roles);
        }
        // Somebody has to do what the owner asks for.
        if i == 0 && !leads && !seat.has(Role::Lead) {
            seat.roles.push(Role::Lead);
        }
        project.set_seat(cards, name, seat)?;
    }
    Ok(())
}

impl Guide {
    /// The owner wrote something else before they could see bobs' question, so it's a draft now. Returns what to tell the guide.
    pub fn unanswered(&self) -> String {
        let mut state = self.board.state();
        let Some(asked) = state.asked.take() else { return String::new() };
        self.board.signal.raise();
        drafted_note(state.draft.insert(asked.setup))
    }

    /// Do what an answer wants, and leave the rest of it for the owner. An error is for the guide, who can correct it.
    pub fn follow(&self, job: &Job, answer: &mut String) -> Result<(), String> {
        let (said, lines) = split_setup(answer);
        if lines.is_empty() {
            return Ok(());
        }
        let setup = SetUp::read(lines)?;
        let went = self.board.set_up(&setup, &self.found, None)?;
        *answer = said.into();
        for what in self.board.tell(went) {
            job.event(what);
        }
        Ok(())
    }
}

/// The guide's chat, kept like a project's.
pub fn project(folder: &Path) -> Project {
    Project {
        name: GUIDE.into(),
        folder: folder.display().to_string(),
        off: Vec::new(),
        seats: Default::default(),
        skills: Vec::new(),
        skills_off: Vec::new(),
    }
}
