//! The guide sets up projects with the owner. It's a card that's told what there is, and ends its answer with lines such
//! as `PROJECT shop: ~/code/shop`. bobs checks those and does them, so the guide can't do anything else.

use crate::board::{Board, Member, Message, Sent, State, check_name, complete, start};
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
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// What a run needs if it's the guide's.
pub struct Guide {
    pub board: Arc<Board>,
    /// What this computer has, as the guide was told.
    pub found: Vec<Found>,
    pub about: String,
}

/// What came of what the guide wanted.
enum Went {
    /// It's done, and this is the project if there is one.
    Done(String, Option<String>),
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
                return ModelServer::choose(url, std::slice::from_ref(offered), None, None).map(CardKind::ModelServer);
            }
            _ => {}
        }
    }
    Err(format!("\"{on}\" isn't on the list of what this computer has"))
}

impl State {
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
}

impl Board {
    /// Whether the board starts with the guide.
    pub fn set_guided(&self, on: bool) -> Result<(), String> {
        let mut state = self.state();
        write_json(&self.home.paths.guided(), &on).map_err(|e| e.to_string())?;
        state.guided = on;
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
        let asked = self.state().asked.take();
        if let Some((setup, found)) = asked {
            self.signal.raise();
            if is_yes(text) {
                return self.go_ahead(&setup, &found, text);
            }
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
        let guide = Some(Guide { board: self.clone(), found, about });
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
    fn go_ahead(&self, setup: &SetUp, found: &[Found], text: &str) -> Result<Sent, String> {
        let (place, card) = {
            let state = self.state();
            (state.guide.clone(), state.guide_card()?.card.name)
        };
        let add = |place: &Place, run, what| place.lock().add(run, &card, true, what).map_err(|e| e.to_string());
        let (after, run) = {
            let open = place.lock();
            (open.log.last_seq(), open.log.next_run())
        };
        add(&place, run, What::Asked { text: text.into(), repeat: false, by: None })?;
        let end = match self.set_up(setup, found, true) {
            Ok(went) => {
                for what in self.tell(went, setup) {
                    add(&place, run, what)?;
                }
                What::Ended { state: EndState::Done, text: String::new() }
            }
            Err(why) => What::Ended { state: EndState::Error, text: why },
        };
        add(&place, run, end)?;
        let watching = Some(place.lock().watch(vec![run], after));
        Ok(Sent { runs: vec![Started { card, run, joined: false }], watching })
    }

    /// Check everything first, so nothing is left half done, and then do it. `sure`: the owner said yes.
    fn set_up(&self, s: &SetUp, found: &[Found], sure: bool) -> Result<Went, String> {
        let mut state = self.state();
        let mut cards = state.cards.clone();
        let mut done = Vec::new();
        for (name, on) in &s.add {
            check_name(name)?;
            if cards.iter().any(|c| c.name == *name) || matches!(name.as_str(), EVERYONE | "you") {
                return Err(format!("a new card can't be called {name}"));
            }
            let mut card = Card { name: name.clone(), lead: cards.is_empty(), kind: kind(on, found)? };
            complete(&mut card.kind, &self.home.paths)?;
            done.push(format!("Added the card {name}: {}.", card.runs_on()));
            cards.push(card);
        }
        if s.project.is_empty() {
            self.set_cards(&mut state, cards)?;
            return Ok(Went::Done(done.join(" "), None));
        }

        let known = state.projects.get(&s.project).cloned();
        let usual = state.usual();
        let mut project = match &known {
            Some(place) => place.lock().project.clone(),
            None => {
                let near = usual.as_ref().and_then(|p| Path::new(&p.folder).parent().map(Path::to_path_buf));
                let near = near.unwrap_or(full("~/Projects")?);
                let folder = s.folder.as_deref().map_or(Ok(near.join(&s.project)), full)?;
                let like = usual.unwrap_or(Project {
                    name: String::new(),
                    folder: String::new(),
                    off: Vec::new(),
                    seats: Default::default(),
                    skills: Vec::new(),
                    skills_off: Vec::new(),
                });
                check_name(&s.project)?;
                Project { name: s.project.clone(), folder: folder.display().to_string(), skills_off: Vec::new(), ..like }
            }
        };
        if known.is_some() && s.folder.as_deref().map(full).transpose()?.is_some_and(|f| f != Path::new(&project.folder)) {
            return Err(format!("{} is there already, in {}; choose another name for a new project", s.project, project.folder));
        }
        if let Some(team) = &s.cards {
            seat(&mut project, &cards, team)?;
        }
        if let Some(skills) = &s.skills {
            let all = self.home.skills.all();
            if let Some(name) = skills.iter().find(|n| !all.iter().any(|s| s.name == **n && s.waiting.is_none())) {
                return Err(format!("there's no skill {name} that the owner has approved"));
            }
            project.skills.clone_from(skills);
            project.skills.sort();
        }
        let here: Vec<_> = cards.iter().filter(|c| !project.off.contains(&c.name)).collect();
        let team = here.iter().map(|c| format!("{} ({})", c.name, project.seat(c).names())).collect::<Vec<_>>().join(", ");
        if here.is_empty() {
            return Err("somebody has to work there".into());
        }

        if known.is_none() && !sure && fs::read_dir(&project.folder).is_ok_and(|mut d| d.next().is_some()) {
            // Where it really is, not what a link is called.
            let real = Path::new(&project.folder).canonicalize().map_err(|e| e.to_string())?;
            let folder = Some(real.display().to_string());
            state.asked = Some((SetUp { folder, ..s.clone() }, found.to_vec()));
            self.signal.raise();
            return Ok(Went::Asks(format!(
                "There are files in {} already, and {team} would work on them. Type yes to go ahead, or say what you'd like instead.",
                printable(&real.display().to_string())
            )));
        }
        let skills = if project.skills.is_empty() { "none".into() } else { project.skills.join(", ") };
        let (name, folder) = (project.name.clone(), printable(&project.folder));
        if known.is_none() {
            self.put_project(&mut state, project, true)?;
            done.push(format!("{name} is ready, in {folder}. Working there: {team}. Skills: {skills}."));
        } else {
            if let Some(place) = known {
                place.lock().project = project;
            }
            self.save_projects(&state, None)?;
            done.push(format!("In {name} now: {team}. Skills: {skills}."));
        }
        if !s.add.is_empty() {
            self.set_cards(&mut state, cards)?;
        }
        Ok(Went::Done(done.join(" "), Some(name)))
    }

    /// Get the work going, and say what came of it.
    fn tell(&self, went: Went, setup: &SetUp) -> Vec<What> {
        let (text, project) = match went {
            Went::Asks(text) => return vec![What::Note { text }],
            Went::Done(text, project) => (text, project),
        };
        let mut out = vec![What::Note { text }];
        let Some(project) = project else { return out };
        if !setup.first.is_empty() {
            let lead = {
                let state = self.state();
                let place = state.projects.get(&project).cloned();
                place.and_then(|p| {
                    let open = p.lock();
                    let on = state.cards.iter().filter(|c| !open.project.off.contains(&c.name));
                    on.into_iter().find(|c| open.project.seat(c).has(Role::Lead)).map(|c| c.name.clone())
                })
            };
            let sent = lead.ok_or("nobody leads there".to_string()).and_then(|l| self.send(&project, &l, &setup.first, false, false));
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
    /// Do what an answer wants, and leave the rest of it for the owner. An error is for the guide, who can correct it.
    pub fn follow(&self, job: &Job, answer: &mut String) -> Result<(), String> {
        let (said, lines) = split_setup(answer);
        if lines.is_empty() {
            return Ok(());
        }
        let setup = SetUp::read(lines)?;
        let went = self.board.set_up(&setup, &self.found, false)?;
        *answer = said.into();
        for what in self.board.tell(went, &setup) {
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
