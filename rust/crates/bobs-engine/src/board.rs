use crate::discover::{PORTS, can_chat, discover};
use crate::guide::{self, Guide};
use crate::jobs::Part;
use crate::place::{Active, Open, Place, Watching, mark};
use crate::{Signal, jobs, plan, prompt, work};
use bobs_agents::{OpenRouter, Turn, find, program_at};
use bobs_memory::Memory;
use bobs_models::OpenAiServer;
use bobs_proto::{
    Card, CardKind, CardState, EVERYONE, EndState, Event, Found, GUIDE, Job, JobId, JobState, MemoryChange, MemoryEntry, ModelOffer,
    Offered, Overview, Project, Role, RunId, Running, Seat, SetUp, Started, StepKind, Stop, What, json, printable, valid_name,
};
use bobs_skills::Library;
use bobs_store::{Paths, make_dir, read_json, write_json};
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::mem::discriminant;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

/// Where everything is kept, for the board and all its runs.
pub struct Home {
    pub paths: Paths,
    pub skills: Library,
    /// The same list as the board's, for jobs that are going on.
    cards: Mutex<Vec<Card>>,
    pub signal: Arc<Signal>,
}

impl Home {
    pub fn cards(&self) -> MutexGuard<'_, Vec<Card>> {
        self.cards.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The cards that are switched on in a project, as things are now.
    pub fn team(&self, place: &Place) -> Vec<Member> {
        let cards = self.cards().clone();
        let open = place.lock();
        let member = |c: Card| Member { seat: open.project.seat(&c), card: c };
        cards.into_iter().filter(|c| !open.project.off.contains(&c.name)).map(member).collect()
    }
}

pub struct Board {
    pub home: Arc<Home>,
    state: Mutex<State>,
    /// Raised when the overview changes.
    pub signal: Arc<Signal>,
}

pub struct State {
    pub cards: Vec<Card>,
    /// Whether each card's model server answered the last time.
    pub up: BTreeMap<String, bool>,
    pub projects: BTreeMap<String, Arc<Place>>,
    /// The chat with the guide.
    pub guide: Arc<Place>,
    pub guided: bool,
    /// What the guide wants to set up, while it waits for the owner's yes.
    pub asked: Option<Asked>,
    /// What waited, if the owner said something else than yes. The guide is told about it, and what it leaves out when it
    /// tries again comes from here.
    pub draft: Option<SetUp>,
    pub closing: bool,
}

/// A setup that waits for the owner's yes, and what there was when bobs asked.
pub struct Asked {
    pub setup: SetUp,
    /// What this computer has, as the guide was told.
    pub found: Vec<Found>,
    /// The project as it was, if it was there already.
    pub was: Option<Project>,
    pub question: String,
}

pub struct Sent {
    pub runs: Vec<Started>,
    pub watching: Option<Watching>,
}

impl State {
    fn card(&self, name: &str) -> Result<&Card, String> {
        self.cards.iter().find(|c| c.name == name).ok_or_else(|| format!("there's no card called {name}"))
    }

    fn place(&self, name: &str) -> Result<Arc<Place>, String> {
        self.projects.get(name).cloned().ok_or_else(|| format!("there's no project called {name}"))
    }

    /// The same, but it can also be the guide's chat.
    fn chat(&self, name: &str) -> Result<Arc<Place>, String> {
        if name == GUIDE { Ok(self.guide.clone()) } else { self.place(name) }
    }

    fn everywhere(&self) -> impl Iterator<Item = &Arc<Place>> {
        self.projects.values().chain([&self.guide])
    }
}

impl Board {
    pub fn open(paths: Paths) -> io::Result<Self> {
        for dir in [&paths.config, &paths.data, &paths.run] {
            make_dir(dir)?;
        }
        let signal = Arc::new(Signal::default());
        let cards = read_json(&paths.cards())?.unwrap_or_default();
        let skills = Library::open(&paths)?;
        let mut projects = BTreeMap::new();
        let mut older = false;
        for stored in read_json::<Vec<json::Value>>(&paths.projects())?.unwrap_or_default() {
            // Skills used to be on unless they were switched off. What a project used then stays on.
            let before = stored.get("skills").is_none();
            let mut project: Project = json::from_value(stored)?;
            if before {
                let on = skills.all().into_iter().filter(|s| s.waiting.is_none() && !project.skills_off.contains(&s.name));
                project.skills = on.map(|s| s.name).collect();
                older = true;
            }
            if !valid_name(&project.name) {
                return Err(io::Error::other(format!("{} has a project with a bad name", paths.projects().display())));
            }
            projects.insert(project.name.clone(), Arc::new(Place::open(project, &paths, signal.clone())?));
        }
        let guided = read_json(&paths.guided())?.unwrap_or(false);
        let guide = Arc::new(Place::open(guide::project(&paths.guide()), &paths, signal.clone())?);
        let home = Home { skills, paths, cards: Mutex::new(Vec::clone(&cards)), signal: signal.clone() };
        let home = Arc::new(home);
        // What was going on when bobs was cut off goes on.
        for place in projects.values() {
            let mut open = place.lock();
            for id in open.jobs.active() {
                jobs::drive(&home, place, &mut open, id);
            }
        }
        let state = State { cards, up: BTreeMap::new(), projects, guide, guided, asked: None, draft: None, closing: false };
        let board = Board { home, state: Mutex::new(state), signal };
        if older {
            board.save_projects(&board.state(), None).map_err(io::Error::other)?;
        }
        Ok(board)
    }

    pub fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn overview(&self) -> Overview {
        let state = self.state();
        Overview {
            daemon: std::process::id(),
            skills: self.home.skills.all(),
            projects: state.projects.values().map(|p| p.lock().state()).collect(),
            cards: state.cards.iter().map(|c| CardState { card: c.clone(), up: state.up.get(&c.name).copied() }).collect(),
            guide: bobs_proto::Guide { on: state.guided, running: state.guide.lock().state().running, asks: state.asked.is_some() },
        }
    }

    /// See what's new in the shared skills folder.
    pub fn check_skills(&self) -> Result<(), String> {
        if self.home.skills.refresh()? {
            self.signal.raise();
        }
        Ok(())
    }

    pub fn running(&self) -> Vec<Running> {
        let all = self.overview();
        all.projects.into_iter().flat_map(|p| p.running).chain(all.guide.running).collect()
    }

    /// Ask every card's model server whether it's there.
    pub fn check_servers(&self) {
        let cards = self.state().cards.clone();
        let up: BTreeMap<_, _> = cards
            .iter()
            .filter_map(|c| match &c.kind {
                CardKind::ModelServer(server) => Some((c.name.clone(), OpenAiServer::models(&server.url).is_ok())),
                _ => None,
            })
            .collect();
        let mut state = self.state();
        if state.up != up {
            state.up = up;
            drop(state);
            self.signal.raise();
        }
    }

    pub fn models(url: &str) -> Result<Vec<Offered>, String> {
        let models = OpenAiServer::models(url).map_err(|e| e.to_string())?;
        Ok(models.into_iter().map(|(model, context)| Offered { model, context }).collect())
    }

    pub fn save_projects(&self, state: &State, extra: Option<&Project>) -> Result<(), String> {
        let mut all: Vec<_> = state.projects.values().map(|p| p.lock().project.clone()).collect();
        all.extend(extra.cloned());
        write_json(&self.home.paths.projects(), &all).map_err(|e| e.to_string())?;
        self.signal.raise();
        Ok(())
    }

    /// Store a changed list of cards, and use it only if that worked.
    pub fn set_cards(&self, state: &mut State, cards: Vec<Card>) -> Result<(), String> {
        write_json(&self.home.paths.cards(), &cards).map_err(|e| e.to_string())?;
        self.home.cards().clone_from(&cards);
        state.cards = cards;
        self.signal.raise();
        Ok(())
    }

    pub fn add_project(&self, project: Project, create: bool) -> Result<(), String> {
        self.put_project(&mut self.state(), project, create)
    }

    /// Whether this can be a new project. Returns where its folder really is, or will be.
    pub fn free_folder(&self, state: &State, project: &Project) -> Result<PathBuf, String> {
        check_name(&project.name)?;
        if !Path::new(&project.folder).is_absolute() {
            return Err("the project's folder must be a full path".into());
        }
        if state.projects.contains_key(&project.name) {
            return Err(format!("there's already a project called {}", project.name));
        }
        let folder = real(Path::new(&project.folder));
        if folder.exists() {
            can_be_project(&self.home.paths, &folder)?;
        } else {
            is_yours(&self.home.paths, &folder)?;
        }
        let other = state.projects.values().map(|p| p.lock().project.clone()).find(|p| overlap(Path::new(&p.folder), &folder));
        other.map_or(Ok(folder), |p| Err(format!("that folder overlaps with the project {}", p.name)))
    }

    pub fn put_project(&self, state: &mut State, mut project: Project, create: bool) -> Result<(), String> {
        let folder = self.free_folder(state, &project)?; // before anything is made
        if create {
            fs::create_dir_all(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
        }
        let folder = can_be_project(&self.home.paths, &folder)?;
        project.folder = folder.to_str().ok_or("the folder's name isn't valid text")?.to_string();
        self.free_folder(state, &project)?; // and again, now that it's there
        let place = Place::open(project.clone(), &self.home.paths, self.signal.clone()).map_err(|e| e.to_string())?;
        self.save_projects(state, Some(&project))?;
        state.projects.insert(project.name, Arc::new(place));
        Ok(())
    }

    pub fn remove_project(&self, name: &str) -> Result<(), String> {
        let mut state = self.state();
        let place = state.place(name)?;
        let idle = {
            let open = place.lock();
            open.running.is_empty() && open.jobs.driven.is_empty()
        };
        if !idle {
            return Err("something is still working there; stop it first".into());
        }
        state.projects.remove(name);
        self.save_projects(&state, None).inspect_err(|_| {
            state.projects.insert(name.into(), place);
        })
    }

    pub fn add_card(&self, mut card: Card) -> Result<(), String> {
        check_name(&card.name)?;
        if matches!(card.name.as_str(), EVERYONE | "you") {
            return Err(format!("a card can't be called {}", card.name));
        }
        let free = |state: &State| {
            let taken = state.cards.iter().any(|c| c.name == card.name);
            if taken { Err(format!("there's already a card called {}", card.name)) } else { Ok(()) }
        };
        free(&self.state())?; // finding out what a model can take may take a while, for nothing if the name is taken
        let mut kind = card.kind.clone();
        complete(&mut kind, &self.home.paths)?;
        let mut state = self.state();
        free(&state)?;
        card.kind = kind;
        card.lead = state.cards.is_empty(); // the first one leads until you say otherwise
        let mut cards = state.cards.clone();
        cards.push(card);
        self.set_cards(&mut state, cards)
    }

    /// Have a card run on something else of the same kind. What it's doing goes on as it began; its next turn is
    /// with the new one.
    pub fn change_card(&self, name: &str, mut kind: CardKind) -> Result<(), String> {
        // Another kind of agent couldn't go on with its chats.
        if discriminant(&self.state().card(name)?.kind) != discriminant(&kind) {
            return Err("only the model of a card can change; for another agent, add a card".into());
        }
        complete(&mut kind, &self.home.paths)?;
        let mut state = self.state();
        let mut cards = state.cards.clone();
        let card = cards.iter_mut().find(|c| c.name == name).ok_or_else(|| format!("there's no card called {name}"))?;
        if discriminant(&card.kind) != discriminant(&kind) {
            return Err("only the model of a card can change; for another agent, add a card".into());
        }
        card.kind = kind;
        self.set_cards(&mut state, cards)
    }

    /// Which models a card could have. For a model of your own: those of its server, then of others on this computer.
    pub fn card_models(&self, name: &str) -> Result<Vec<ModelOffer>, String> {
        let kind = self.state().card(name)?.kind.clone();
        let mut offers = match &kind {
            CardKind::ModelServer(server) => {
                let own = Self::models(&server.url);
                let mut offers: Vec<_> = own.iter().flatten().filter(|o| can_chat(&o.model)).map(|o| o.clone().at(&server.url)).collect();
                for found in discover(&PORTS) {
                    if let Found::Model { url, offered } = found
                        && !server.is_at(&url)
                    {
                        offers.push(offered.at(&url));
                    }
                }
                if offers.is_empty() {
                    return Err(own.err().unwrap_or_else(|| "its server has no model loaded".into()));
                }
                offers
            }
            CardKind::OpenRouter(s) => OpenRouter::new(s, &self.home.paths.openrouter_key())?.models()?,
            agent => bobs_agents::models(agent, &std::env::home_dir().unwrap_or("/".into()))?,
        };
        for offer in &mut offers {
            (offer.name, offer.about) = (printable(&offer.name), printable(&offer.about));
        }
        Ok(offers)
    }

    pub fn remove_card(&self, name: &str) -> Result<(), String> {
        let mut state = self.state();
        state.card(name)?;
        if state.everywhere().any(|p| p.lock().running.iter().any(|a| a.card == name)) {
            return Err(format!("{name} is still working; stop it first"));
        }
        let mut cards = state.cards.clone();
        cards.retain(|c| c.name != name);
        self.set_cards(&mut state, cards)?;
        // A later card with the same name starts afresh.
        state.projects.values().for_each(|p| drop(p.lock().project.seats.remove(name)));
        self.save_projects(&state, None)
    }

    pub fn set_seat(&self, project: &str, card: &str, seat: Seat) -> Result<(), String> {
        let state = self.state();
        state.card(card)?;
        state.place(project)?.lock().project.set_seat(&state.cards, card, seat)?;
        self.save_projects(&state, None)
    }

    pub fn switch_card(&self, project: &str, card: &str, on: bool) -> Result<(), String> {
        let state = self.state();
        state.card(card)?;
        let place = state.place(project)?;
        {
            let mut open = place.lock();
            open.project.off.retain(|c| c != card);
            if !on {
                open.project.off.push(card.into());
            }
        }
        self.save_projects(&state, None)
    }

    pub fn switch_skills(&self, project: &str, names: &[String], on: bool) -> Result<(), String> {
        let all = self.home.skills.all();
        if let Some(name) = names.iter().find(|n| !all.iter().any(|s| s.name == **n)) {
            return Err(format!("there's no skill {name}"));
        }
        let state = self.state();
        {
            let place = state.place(project)?;
            let project = &mut place.lock().project;
            names.iter().for_each(|name| project.switch_skill(name, on));
        }
        self.save_projects(&state, None)
    }

    /// Share a skill that waits. It's on where it was made, if it was used there, and off everywhere else.
    pub fn approve_skill(&self, id: &str, version: u64) -> Result<(), String> {
        let made = self.home.skills.all().into_iter().find(|s| s.waiting.as_deref() == Some(id));
        self.home.skills.approve(id, version)?;
        let state = self.state();
        if let Some(skill) = made
            && let Some(place) = skill.project.and_then(|p| state.projects.get(&p))
        {
            let project = &mut place.lock().project;
            if project.uses(&skill.name, true) {
                project.switch_skill(&skill.name, true);
            }
        }
        self.save_projects(&state, None)
    }

    pub fn remove_skill(&self, name: &str) -> Result<(), String> {
        self.home.skills.remove(name)?;
        let state = self.state();
        // A later skill with the same name starts afresh.
        state.projects.values().for_each(|p| p.lock().project.forget_skill(name));
        self.save_projects(&state, None)
    }

    /// Give a card something to do, or all cards that are switched on, with [`EVERYONE`].
    /// A card that's already working in that chat gets the message as soon as it can.
    pub fn send(&self, project: &str, to: &str, text: &str, fresh: bool, follow: bool) -> Result<Sent, String> {
        if text.trim().is_empty() {
            return Err("the message is empty".into());
        }
        // Held to the end, so nothing can start after `close` has looked.
        let state = self.state();
        if state.closing {
            return Err("it's shutting down".into());
        }
        let place = state.place(project)?;
        let mut open = place.lock();
        let member = |c: &Card| Member { card: c.clone(), seat: open.project.seat(c) };
        let team: Vec<_> = state.cards.iter().filter(|c| !open.project.off.contains(&c.name)).map(member).collect();
        let everyone = to == EVERYONE;
        let mut cards = if everyone { team.clone() } else { vec![member(state.card(to)?)] };
        if cards.is_empty() {
            return Err("there are no cards here to answer".into());
        }
        if !everyone && open.project.off.contains(&cards[0].card.name) {
            return Err(format!("{to} is switched off in this project"));
        }
        cards.sort_by_key(|c| !c.seat.has(Role::Lead)); // the lead first, so it's the one that may change things
        let after = open.log.last_seq();
        let mut runs = Vec::new();
        // Before the message itself is stored, or it would look like news to all but the first.
        let cards: Vec<_> = cards.into_iter().map(|c| (prompt::ask(text, &open.known.news(&c.card.name, everyone)), c)).collect();
        for (i, (ask, card)) in cards.into_iter().enumerate() {
            let name = card.card.name.clone();
            let message = Message { text, ask, repeat: i > 0, fresh, helps: None, part: None, guide: None };
            let started = start(&self.home, &place, &mut open, &card, &team, everyone, message);
            match started {
                Ok(started) => runs.push(started),
                Err(why) if everyone => {
                    let note = What::Note { text: format!("{name} can't answer: {why}") };
                    open.add(0, &name, true, note).map_err(|e| e.to_string())?;
                }
                Err(why) => return Err(why),
            }
        }
        if runs.is_empty() {
            return Err("no card could answer".into());
        }
        let watching = follow.then(|| open.watch(runs.iter().map(|r| r.run).collect(), after));
        self.signal.raise();
        Ok(Sent { runs, watching })
    }

    pub fn watch(&self, project: &str, run: Option<RunId>, after: Option<u64>, recent: Option<usize>) -> Result<Watching, String> {
        let place = self.state().chat(project)?;
        let mut open = place.lock();
        if run.is_some_and(|r| r == 0 || r >= open.log.next_run()) {
            return Err("there's no such run".into());
        }
        let after = recent.map(|n| open.log.before_latest(n)).or(after).unwrap_or(open.log.last_seq());
        Ok(open.watch(run.into_iter().collect(), after))
    }

    /// Some of the stored events, for whoever is [`Watching`]. Also returns where to go on, or None at the end.
    pub fn stored(&self, project: &str, w: &Watching, after: u64) -> Result<(Vec<Event>, Option<u64>), String> {
        let place = self.state().chat(project)?;
        let one = if let [run] = w.runs[..] { Some(run) } else { None };
        let mut events = place.lock().log.read(after, w.last, one, 500).map_err(|e| e.to_string())?;
        let next = events.last().map(|e| e.seq);
        events.retain(|e| w.runs.is_empty() || w.runs.contains(&e.run));
        Ok((events, next))
    }

    /// Stop a card in its own chat, everything that works for the Everyone chat, or everything in the project.
    pub fn stop(&self, project: &str, card: Option<&str>) -> Result<(), String> {
        let place = self.state().chat(project)?;
        let fits = |a: &&Active| {
            let chat = |c: &str| if c == EVERYONE { a.everyone } else { a.card == c && !a.everyone };
            card.is_none_or(|c| a.part.is_none() && chat(c))
        };
        let (stops, jobs) = {
            let mut open = place.lock();
            let jobs = if card.is_none() { open.jobs.active() } else { Vec::new() };
            jobs.iter().for_each(|id| open.jobs.halt(*id, ""));
            (open.running.iter().filter(fits).map(|a| a.stop.clone()).collect::<Vec<_>>(), jobs)
        };
        self.signal.raise();
        if stops.is_empty() && jobs.is_empty() {
            return Err("nothing is working there".into());
        }
        stops.iter().for_each(Stop::stop); // without the lock, because stopping may have to wait for something
        Ok(())
    }

    fn job(&self, project: &str, change: impl FnOnce(&mut Open) -> Result<JobId, String>) -> Result<Job, String> {
        let state = self.state();
        if state.closing {
            return Err("it's shutting down".into());
        }
        let place = state.place(project)?;
        let mut open = place.lock();
        let id = change(&mut open)?;
        let job = open.jobs.get(id)?.clone();
        if job.is_active() {
            jobs::drive(&self.home, &place, &mut open, id);
        }
        self.signal.raise();
        Ok(job)
    }

    /// Have the lead plan something, and the cards do it.
    pub fn start_job(&self, project: &str, text: &str) -> Result<Job, String> {
        let text = text.trim();
        if text.is_empty() {
            return Err("say what the job is".into());
        }
        let place = self.state().place(project)?;
        if self.home.team(&place).is_empty() {
            return Err("there are no cards here to do it".into());
        }
        self.job(project, |open| open.jobs.add(text))
    }

    pub fn resume_job(&self, project: &str, id: JobId, answer: &str) -> Result<Job, String> {
        self.job(project, |open| {
            open.jobs.get(id)?;
            open.jobs.change(id, |job| plan::resume(job, answer, jobs::now())).unwrap_or(Ok(())).map(|()| id)
        })
    }

    pub fn stop_job(&self, project: &str, id: JobId) -> Result<(), String> {
        let place = self.state().place(project)?;
        let stops = {
            let mut open = place.lock();
            if matches!(open.jobs.get(id)?.state, JobState::Done | JobState::Stopped) {
                return Err("it isn't going on".into());
            }
            open.jobs.halt(id, "");
            jobs::stops(&open, Some(id))
        };
        stops.iter().for_each(Stop::stop);
        self.signal.raise();
        Ok(())
    }

    pub fn get_job(&self, project: &str, id: JobId) -> Result<Job, String> {
        self.state().place(project)?.lock().jobs.get(id).cloned()
    }

    /// The project's memory, after a change by the owner if there is one.
    pub fn memory(&self, project: &str, change: Option<MemoryChange>) -> Result<Vec<MemoryEntry>, String> {
        let place = self.state().place(project)?;
        let open = place.lock(); // one change at a time
        let memory = Memory::new(Path::new(&open.project.folder));
        match change {
            None => {}
            Some(MemoryChange::Add { kind, text }) => drop(memory.add(kind, &text, "you", "you")?),
            Some(MemoryChange::Edit { name, text }) => memory.edit(&name, &text)?,
            Some(MemoryChange::Pin { name, on }) => memory.pin(&name, on)?,
            Some(MemoryChange::Retire { name }) => memory.retire(&name, "by you")?,
            Some(MemoryChange::Restore { name }) => memory.restore(&name)?,
        }
        memory.all()
    }

    /// Start a chat over. The old messages stay in the project's event file.
    pub fn clear(&self, project: &str, card: &str) -> Result<(), String> {
        let mut state = self.state();
        let place = state.chat(project)?;
        let everyone = card == EVERYONE;
        if !everyone {
            state.card(card)?;
        }
        let mut open = place.lock();
        if open.running.iter().any(|a| a.part.is_none() && a.everyone == everyone && (everyone || a.card == card)) {
            return Err("it's still working in this chat; stop it first".into());
        }
        let cards: Vec<_> = if everyone { state.cards.iter().map(|c| c.name.as_str()).collect() } else { vec![card] };
        for card in cards {
            match fs::remove_file(self.home.paths.conversation(project, card, everyone)) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e.to_string()),
                _ => {}
            }
        }
        open.add(0, card, everyone, What::Cleared).map_err(|e| e.to_string())?;
        if project == GUIDE {
            // Nobody can see any more what a yes would be to.
            (state.asked, state.draft) = (None, None);
        }
        self.signal.raise();
        Ok(())
    }

    /// Stop everything and wait until it has.
    pub fn close(&self) {
        let places: Vec<_> = {
            let mut state = self.state();
            state.closing = true;
            state.everywhere().cloned().collect()
        };
        for place in &places {
            let mut open = place.lock();
            for id in open.jobs.active() {
                open.jobs.halt(id, "bobs was shut down");
            }
        }
        let stops: Vec<_> = places.iter().flat_map(|p| p.lock().running.iter().map(|a| a.stop.clone()).collect::<Vec<_>>()).collect();
        stops.iter().for_each(Stop::stop);
        let end = Instant::now() + Duration::from_secs(10);
        while places.iter().any(|p| !p.lock().running.is_empty()) && Instant::now() < end {
            thread::sleep(Duration::from_millis(10));
        }
    }
}

/// A card with what it does in the project.
#[derive(Clone)]
pub struct Member {
    pub card: Card,
    pub seat: Seat,
}

pub struct Message<'a> {
    pub text: &'a str,
    /// The text with what the card has missed.
    pub ask: String,
    pub repeat: bool,
    pub fresh: bool,
    /// It's work from the lead: its name, the role it's for and whether it may change the project.
    pub helps: Option<(String, Role, bool)>,
    /// It's a step of a job.
    pub part: Option<Part>,
    /// It's for the guide.
    pub guide: Option<Guide>,
}

/// Begin a run, or pass the message on to the one that's there. `team` is who's in the project.
pub fn start(
    home: &Arc<Home>,
    place: &Arc<Place>,
    open: &mut Open,
    member: &Member,
    team: &[Member],
    everyone: bool,
    message: Message,
) -> Result<Started, String> {
    let card = member.card.clone();
    let from = message.part.as_ref().map(|p| format!("job {}", p.job));
    let by = message.helps.as_ref().map(|(lead, ..)| lead.clone()).or(from);
    let asked = What::Asked { text: message.text.into(), repeat: message.repeat, by };
    let all = home.skills.usable(&open.project.name);
    let made_here = |path: &Path| !path.starts_with(home.skills.approved());
    let usable: Vec<_> = all.iter().filter(|u| open.project.uses(&u.name, made_here(&u.path))).cloned().collect();
    // You can name one that's switched off. The lead can't.
    let named = prompt::named(message.text, if message.helps.is_none() { &all } else { &usable });
    if let Some(active) = open.busy(&card.name, everyone).filter(|_| message.part.is_none()) {
        if active.stop.is_stopped() {
            return Err(format!("{} is just stopping; try again in a moment", card.name));
        }
        if message.fresh {
            return Err(format!("{} is still working; stop it before starting over", card.name));
        }
        let note = message.guide.as_ref().map_or("", |g| g.note.as_str());
        active.inbox.push(format!("{}{named}{note}", message.text));
        let run = active.run;
        open.add(run, &card.name, everyone, asked).map_err(|e| e.to_string())?;
        return Ok(Started { card: card.name, run, joined: true });
    }
    // Only one at a time may change a project. In the Everyone chat only the lead does.
    let writer = open.running.iter().find(|a| a.changes).map(|a| a.card.clone());
    let lead = member.seat.has(Role::Lead);
    let wanted = message.helps.is_none() && message.part.is_none() && message.guide.is_none() && (!everyone || lead);
    // Whoever helps the lead gets that right from it, while the lead waits.
    let changes = match (&message.part, &message.helps) {
        (Some(part), _) => part.changes,
        (None, Some((_, _, lent))) => *lent,
        (None, None) => wanted && writer.is_none(),
    };
    let helps = message.helps.as_ref().map(|(lead, role, _)| (lead.as_str(), *role));
    let new_skills = changes.then(|| home.paths.new_skills(&open.project.name));
    let about = match &message.part {
        Some(part) => prompt::about_step(&card.name, &open.project, part.kind, changes),
        None => prompt::about(member, &open.project, team, everyone, changes, helps),
    };
    let memory = prompt::memory(&open.project, message.text, message.part.as_ref().map(|p| p.kind));
    // A plan and a report have a form of their own.
    let picks = !message.part.as_ref().is_some_and(|p| matches!(p.kind, StepKind::Plan | StepKind::Finish));
    let run = open.log.next_run();
    let (about, ask) = if let Some(guide) = &message.guide {
        // It isn't in a project, so there's nothing to know about one.
        (guide.about.clone() + &prompt::owner(&home.paths), format!("{}{}", message.ask, guide.note))
    } else {
        (
            about + &prompt::owner(&home.paths) + &memory + &prompt::skills(&usable, &home.skills.approved(), new_skills.as_deref()),
            message.ask + &if named.is_empty() && (!everyone || lead) && picks { prompt::remind(&usable) } else { named },
        )
    };
    let mark = mark(&home.paths, &open.project.name, run);
    let talks = message.guide.is_some();
    let turn = Turn { mark, about, ask, changes, talks, skills: Some(home.skills.approved()), new_skills };
    let skills = all.into_iter().map(|u| u.path).filter(|p| made_here(p)).collect();
    let helpers = team.iter().filter(|m| lead && m.card.name != card.name).cloned().collect();
    let (name, stop) = (card.name.clone(), Stop::new());
    open.running.push(Active {
        run,
        card: name.clone(),
        everyone,
        part: message.part.clone(),
        changes,
        stop: stop.clone(),
        inbox: Vec::new(),
    });
    let job = work::Job {
        place: place.clone(),
        project: open.project.clone(),
        card,
        run,
        everyone,
        turn,
        fresh: message.fresh,
        part: message.part,
        guide: message.guide,
        stop,
        home: home.clone(),
        helpers,
        skills,
        worked: Mutex::default(),
    };
    let begin = || {
        open.add(run, &name, everyone, asked)?;
        if let Some(writer) = writer.filter(|_| wanted) {
            let text = format!("{writer} is working in this project now, so {name} can only look at it.");
            open.add(run, &name, everyone, What::Note { text })?;
        }
        thread::Builder::new().name("run".into()).spawn(move || job.run())
    };
    if let Err(e) = begin() {
        open.end(run, EndState::Error, "it couldn't start");
        return Err(format!("it couldn't start: {e}"));
    }
    Ok(Started { card: name, run, joined: false })
}

/// Check that a card can run on this, and fill in what the owner left open.
pub fn complete(kind: &mut CardKind, paths: &Paths) -> Result<(), String> {
    match kind {
        CardKind::ModelServer(server) => {
            OpenAiServer::new(server).map_err(|e| e.to_string())?;
            fits(server.context, server.max_tokens)?;
        }
        CardKind::OpenRouter(s) => {
            **s = OpenRouter::new(s, &paths.openrouter_key())?.complete()?;
            fits(s.context, s.max_tokens)?;
        }
        CardKind::ClaudeCode(s) => drop(find("claude", s.program.as_deref())?),
        CardKind::Codex(s) => drop(find("codex", s.program.as_deref())?),
        CardKind::Antigravity(s) => drop(find("agy", s.program.as_deref())?),
        CardKind::Acp(s) => {
            drop(program_at(s.command.first().ok_or("say the command that starts it")?)?);
            // Its chat keeps the last mode it had, so one that isn't changed back would count for both.
            if s.mode.is_some() != s.look_mode.is_some() {
                return Err("give it a mode for work and one for when it may only look, or neither".into());
            }
        }
    }
    Ok(())
}

fn fits(context: u64, max_tokens: Option<u64>) -> Result<(), String> {
    if context == 0 {
        return Err("the context must be above 0".into());
    }
    if max_tokens.is_some_and(|most| most == 0 || most > context / 2) {
        return Err("the limit on answers (max-tokens) must be above 0 and at most half of the context".into());
    }
    Ok(())
}

/// Agents can change everything in a project, so it must not hold our own files or your whole home folder.
/// Returns the folder's real path.
pub fn can_be_project(paths: &Paths, folder: &Path) -> Result<PathBuf, String> {
    let folder = folder.canonicalize().map_err(|e| format!("{}: {e}", folder.display()))?;
    if !folder.is_dir() {
        return Err(format!("{} isn't a folder", folder.display()));
    }
    is_yours(paths, &folder)?;
    Ok(folder)
}

/// Where a folder really is, not what a link is called. It may not be there yet.
pub fn real(folder: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in folder.components() {
        if part == Component::ParentDir {
            out.pop();
        } else {
            out.push(part);
            // At each step, because `..` after a link is where the link leads.
            out = out.canonicalize().unwrap_or(out);
        }
    }
    out
}

/// `folder` is a real path.
fn is_yours(paths: &Paths, folder: &Path) -> Result<(), String> {
    for p in [&paths.config, &paths.data, &paths.run].into_iter().filter_map(|p| p.canonicalize().ok()) {
        if overlap(&p, folder) {
            return Err(format!("{} holds this program's own files, so it can't be a project", folder.display()));
        }
    }
    if std::env::home_dir().and_then(|h| h.canonicalize().ok()).is_some_and(|h| h.starts_with(folder)) {
        return Err("your whole home folder can't be a project; choose a folder inside it".into());
    }
    Ok(())
}

fn overlap(a: &Path, b: &Path) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

pub fn check_name(name: &str) -> Result<(), String> {
    if valid_name(name) {
        return Ok(());
    }
    Err("a name must be 1-32 lowercase letters, digits, - or _, and start with a letter".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use bobs_proto::ModelServer;

    #[test]
    fn a_card_needs_a_context_and_a_limit_that_fits_or_none() {
        let check = |context, max_tokens| {
            let url = "http://127.0.0.1:1/v1".into();
            let mut kind = CardKind::ModelServer(ModelServer { url, model: "m".into(), context, vision: false, max_tokens });
            complete(&mut kind, &Paths::under(Path::new("/nowhere")))
        };
        for (context, limit) in [(32_768, None), (32_768, Some(16_384)), (4_096, None)] {
            assert_eq!(check(context, limit), Ok(()));
        }
        for (context, limit) in [(0, None), (0, Some(0)), (32_768, Some(0)), (32_768, Some(16_385))] {
            assert!(check(context, limit).is_err(), "{context} {limit:?}");
        }
    }
}
