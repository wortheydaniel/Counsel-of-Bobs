//! What the board is showing, and what each key does.

use crate::browse::Browser;
use crate::jobs::{Jobs, Notes};
use crate::keys::Key;
use crate::model::Model;
use crate::skills::Skills;
use crate::swap::Swap;
use crate::system::Stats;
use bobs_proto::{
    Card, CardKind, CardState, Data, EVERYONE, Event, Found, GUIDE, JobId, ModelServer, Offered, OpenRouter, Overview, Project,
    ProjectState, Reply, Request, Role, Seat, Subscription, What, printable, short_name,
};
use std::collections::BTreeMap;
use std::path::Path;

/// Below this width, the cards and the chat take turns.
pub const NARROW: usize = 100;
const FLASH: u64 = 6000;

/// Something that happened.
pub enum Msg {
    Key(Key),
    Size(usize, usize),
    Overview(Overview),
    DaemonGone,
    TerminalGone,
    /// A project's events are about to come, from the start.
    StartOver(u64),
    Event(u64, Event),
    Answer(Purpose, Result<Reply, String>),
    System(Stats),
    /// What the desktop had copied.
    Pasted(Result<String, String>),
}

/// Something to be done outside.
#[derive(Debug, PartialEq)]
pub enum Do {
    Quit,
    Ask(Request, Purpose),
    /// Send this project's events from now on.
    Open(String),
    /// Get what was copied, or with `selected` what was last selected with the mouse.
    Paste {
        selected: bool,
    },
}

/// What an answer is for.
#[derive(Clone, Debug, PartialEq)]
pub enum Purpose {
    /// Say this if it worked.
    Tell(String),
    /// A card at OpenRouter was added. If it wasn't, what was typed comes back, to be corrected.
    Added {
        card: String,
        typed: String,
    },
    /// The same for one that gets another model. Say this if it worked.
    Changed {
        card: String,
        done: String,
    },
    /// Add a card for this server, once we know its models.
    Server {
        url: String,
        model: Option<String>,
        context: Option<u64>,
    },
    /// List what this computer has.
    Found,
    /// List the models this card can have.
    Offers(String),
    /// The same, for a server that the owner typed the address of.
    OffersAt {
        card: String,
        url: String,
        model: Option<String>,
    },
    /// Show this project once it's added.
    Show(String),
    /// List the skills in this place, or the installed ones.
    SkillOffers(Option<String>),
    /// Show a skill.
    Skill,
    /// Show a job.
    Job,
    Memory,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Typing {
    Message,
    /// What you want to work on, for the guide.
    Guide,
    NewProject,
    ExistingProject,
    Card,
    /// The same, but the server didn't say how much context the model has.
    Context,
    /// Another model for a card.
    Model,
    /// The same, but the server didn't say how much context the model has.
    ModelContext,
    /// A folder or git address with skills.
    Skills,
    /// What a new job is.
    Job,
    /// The answer to a job's question.
    Answer(JobId),
    /// A note for the memory.
    Note,
}

/// A line that's being typed at the bottom.
pub struct Prompt {
    pub what: Typing,
    pub text: Vec<char>,
    pub cursor: usize,
}

/// A question that wants a y.
pub struct Confirm {
    pub question: String,
    yes: Request,
    done: String,
}

/// Choosing what a card does in the open project.
pub struct Roles {
    pub card: String,
    pub seat: Seat,
    /// One for each role, then the priority.
    pub row: usize,
    /// The number is being typed, so the next digit goes after it.
    typed: bool,
}

/// Choosing which agents work in the open project.
#[derive(Default)]
pub struct Picker {
    pub row: usize,
    /// None while the daemon is still looking.
    pub found: Option<Vec<Found>>,
    /// One is being added, so a second Enter must not add it twice.
    busy: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Choice {
    /// A card there already is.
    Card(String),
    New(Found),
    /// Type a server's address.
    Address,
}

/// How far a chat is scrolled.
#[derive(Default)]
pub struct Scroll {
    /// The first line that shows, or None to follow the end.
    pub top: Option<usize>,
    /// Set when it's drawn.
    pub max: usize,
    pub page: usize,
}

impl Scroll {
    pub fn by(&mut self, lines: isize) {
        let top = self.top.unwrap_or(self.max).saturating_add_signed(lines);
        self.top = Some(top).filter(|t| *t < self.max);
    }
}

pub struct App {
    pub width: usize,
    pub height: usize,
    /// Milliseconds since 1970.
    pub now: u64,
    pub generation: u64,
    /// Whether the daemon answers. None until we know.
    pub up: Option<bool>,
    pub overview: Overview,
    pub stats: Stats,
    /// The open project. Without one, the list shows.
    pub project: Option<String>,
    /// Where bobs was started. [`App::offer`] knows if it can become a project.
    folder: Option<String>,
    /// The highlighted project in the list.
    pub row: usize,
    /// The highlighted card, or [`EVERYONE`].
    pub selected: String,
    pub model: Model,
    /// Answers that came in chats you weren't looking at.
    pub unread: BTreeMap<String, usize>,
    pub scroll: Scroll,
    pub activity: bool,
    /// On a narrow screen: the chat instead of the cards.
    pub reading: bool,
    pub prompt: Option<Prompt>,
    pub confirm: Option<Confirm>,
    pub picker: Option<Picker>,
    pub roles: Option<Roles>,
    pub swap: Option<Swap>,
    pub browser: Option<Browser>,
    pub skills: Option<Skills>,
    pub jobs: Option<Jobs>,
    pub notes: Option<Notes>,
    /// The open project is new, so its skills are chosen after its agents.
    starting: bool,
    /// The guide has set this project up. It opens once it's in the overview.
    ready: Option<String>,
    flash: Option<(String, bool, u64)>,
    opened: u64,
    /// Cards that OpenRouter is asked about now, because they're added or get another model. Everything else goes on meanwhile.
    pub waiting: Vec<String>,
}

impl App {
    pub fn new(width: usize, height: usize, project: Option<String>, folder: Option<String>) -> Self {
        App {
            width,
            height,
            now: 0,
            generation: 0,
            up: None,
            overview: Overview::default(),
            stats: Stats::default(),
            project,
            folder,
            row: 0,
            selected: String::new(),
            model: Model::default(),
            unread: BTreeMap::new(),
            scroll: Scroll::default(),
            activity: false,
            reading: false,
            prompt: None,
            confirm: None,
            picker: None,
            roles: None,
            swap: None,
            browser: None,
            skills: None,
            jobs: None,
            notes: None,
            starting: false,
            ready: None,
            waiting: Vec::new(),
            flash: None,
            opened: 0,
        }
    }

    /// The folder that bobs was started in, if it can become a project.
    pub fn offer(&self) -> Option<&str> {
        let folder = Path::new(self.folder.as_ref()?);
        let taken = |p: &ProjectState| folder.starts_with(&p.project.folder) || Path::new(&p.project.folder).starts_with(folder);
        if self.overview.projects.iter().any(taken) { None } else { self.folder.as_deref() }
    }

    /// How many rows the list of projects has: after the projects come the ways to add one.
    pub fn project_rows(&self) -> usize {
        self.overview.projects.len() + usize::from(self.offer().is_some()) + 2
    }

    pub fn start(&mut self) -> Vec<Do> {
        self.project.clone().map(Do::Open).into_iter().collect()
    }

    pub fn narrow(&self) -> bool {
        self.width < NARROW
    }

    /// The names on the left: the Everyone chat, once there are two cards to share it, then the cards.
    pub fn names(&self) -> Vec<String> {
        let cards = self.overview.cards.iter().map(|c| c.card.name.clone());
        if self.overview.cards.len() > 1 { [EVERYONE.to_string()].into_iter().chain(cards).collect() } else { cards.collect() }
    }

    pub fn card(&self, name: &str) -> Option<&CardState> {
        self.overview.cards.iter().find(|c| c.card.name == name)
    }

    pub fn state(&self) -> Option<&ProjectState> {
        self.overview.projects.iter().find(|p| Some(&p.project.name) == self.project.as_ref())
    }

    pub fn is_off(&self, card: &str) -> bool {
        self.state().is_some_and(|s| s.project.off.iter().any(|c| c == card))
    }

    /// What a card does in the open project.
    pub fn seat(&self, name: &str) -> Option<Seat> {
        Some(self.state()?.project.seat(&self.card(name)?.card))
    }

    /// The card that leads the open project.
    pub fn lead(&self) -> Option<&str> {
        let project = &self.state()?.project;
        self.overview.cards.iter().map(|c| &c.card).find(|c| project.seat(c).has(Role::Lead)).map(|c| c.name.as_str())
    }

    pub fn flash(&self) -> Option<(&str, bool)> {
        self.flash.as_ref().filter(|(_, _, until)| self.now < *until).map(|(text, good, _)| (text.as_str(), *good))
    }

    pub fn say(&mut self, text: impl Into<String>, good: bool) {
        self.flash = Some((printable(&text.into()).replace('\n', " "), good, self.now + FLASH));
    }

    fn open(&mut self, project: String) -> Vec<Do> {
        self.model = Model::default();
        self.unread.clear();
        self.scroll = Scroll::default();
        self.selected.clear();
        self.reading = false;
        self.opened = self.now;
        self.project = Some(project.clone());
        self.starting = false;
        self.select_something();
        (self.picker, self.roles, self.swap, self.browser) = (None, None, None, None);
        (self.jobs, self.notes) = (None, None);
        let mut todo = vec![Do::Open(project)];
        if self.overview.cards.is_empty() {
            todo.extend(self.pick());
        }
        todo
    }

    /// Show the list of projects, with the guide next to it if that's how the owner wants it.
    fn show_list(&mut self) -> Vec<Do> {
        self.project = None;
        (self.picker, self.roles, self.swap, self.starting) = (None, None, None, false);
        (self.jobs, self.notes) = (None, None);
        self.prompt.take_if(|p| p.what == Typing::Guide);
        if !self.overview.guide.on {
            return Vec::new();
        }
        self.model = Model::new(true);
        self.scroll = Scroll::default();
        self.opened = self.now;
        let mut todo = vec![Do::Open(GUIDE.into())];
        todo.extend(self.talk());
        todo
    }

    /// Write to the guide. Without any card, there's nobody yet who could be one.
    fn talk(&mut self) -> Vec<Do> {
        if self.overview.cards.is_empty() {
            return self.pick();
        }
        self.type_a(Typing::Guide);
        Vec::new()
    }

    /// Open what the guide has set up, with the lead's chat, because that's where the work begins.
    fn open_ready(&mut self) -> Vec<Do> {
        // One you've gone into meanwhile isn't taken over; the new one can wait in the list.
        if self.project.is_some() {
            self.ready = None;
        }
        let Some(at) = self.overview.projects.iter().position(|p| Some(&p.project.name) == self.ready.as_ref()) else { return Vec::new() };
        let name = self.ready.take().unwrap_or_default();
        self.row = at;
        // Not while you're typing, or looking at something else.
        let busy = self.skills.is_some() || self.browser.is_some() || self.picker.is_some() || self.confirm.is_some();
        if busy || self.prompt.as_ref().is_some_and(|p| !p.text.is_empty()) {
            self.say(format!("{name} is ready. You can open it in the list."), true);
            return Vec::new();
        }
        self.prompt = None;
        let todo = self.open(name);
        if let Some(lead) = self.lead().map(String::from) {
            self.select(lead);
        }
        todo
    }

    /// Show what could work here, and look for more.
    fn pick(&mut self) -> Vec<Do> {
        self.picker = Some(Picker::default());
        vec![Do::Ask(Request::Discover, Purpose::Found)]
    }

    /// The picker's rows. What was found keeps its place when it becomes a card.
    pub fn choices(&self) -> Vec<Choice> {
        let mut cards: Vec<&Card> = self.overview.cards.iter().map(|c| &c.card).collect();
        let mut rows = Vec::new();
        for found in self.picker.iter().filter_map(|p| p.found.as_ref()).flatten() {
            rows.push(match cards.iter().position(|c| runs(c, found)) {
                Some(at) => Choice::Card(cards.remove(at).name.clone()),
                None => Choice::New(found.clone()),
            });
        }
        rows.extend(cards.into_iter().map(|c| Choice::Card(c.name.clone())));
        rows.push(Choice::Address);
        rows
    }

    /// Keep something selected that's really there.
    fn select_something(&mut self) {
        let names = self.names();
        if !names.contains(&self.selected) {
            self.selected = names.first().cloned().unwrap_or_default();
            self.scroll = Scroll::default();
        }
        self.row = self.row.min(self.project_rows() - 1);
    }

    fn select(&mut self, name: String) {
        if name != self.selected {
            self.selected = name;
            self.scroll = Scroll::default();
        }
        self.unread.remove(&self.selected);
    }

    pub fn on(&mut self, msg: Msg) -> Vec<Do> {
        match msg {
            Msg::Key(key) => return self.key(key),
            Msg::Size(width, height) => (self.width, self.height) = (width, height),
            Msg::Overview(overview) => {
                let first = self.up.replace(true).is_none();
                let changed = self.overview.guide.on != overview.guide.on;
                self.overview = overview;
                if first && self.project.is_none() && self.offer().is_some() {
                    self.row = self.overview.projects.len();
                }
                self.select_something();
                if let Some(picker) = &mut self.picker {
                    picker.busy = false;
                }
                let gone = self.project.is_some() && self.state().is_none();
                if gone || self.project.is_none() && changed {
                    return self.show_list();
                }
                if self.project.is_none() && self.picker.is_some() && !self.overview.cards.is_empty() {
                    self.picker = None; // now there's somebody to talk to
                    return self.talk();
                }
                if self.roles.as_ref().is_some_and(|r| self.card(&r.card).is_none()) {
                    self.roles = None;
                }
                if self.swap.as_ref().is_some_and(|s| self.card(&s.card).is_none()) {
                    self.swap = None;
                }
                if first && self.project.is_some() && self.overview.cards.is_empty() {
                    return self.pick();
                }
                return self.open_ready();
            }
            Msg::DaemonGone => self.up = Some(false),
            Msg::TerminalGone => return vec![Do::Quit],
            Msg::System(stats) => self.stats = stats,
            Msg::Pasted(Ok(text)) => return self.key(Key::Paste(text)),
            Msg::Pasted(Err(why)) => self.say(why, false),
            Msg::StartOver(generation) if generation == self.generation => self.model = Model::new(self.project.is_none()),
            Msg::Event(generation, event) if generation == self.generation => return self.event(&event),
            Msg::StartOver(_) | Msg::Event(..) => {}
            Msg::Answer(purpose, answer) => return self.answer(purpose, answer),
        }
        Vec::new()
    }

    fn event(&mut self, event: &Event) -> Vec<Do> {
        self.model.add(event);
        if let What::Opened { project } = &event.what
            && self.project.is_none()
            && event.time > self.opened
        {
            self.ready = Some(project.clone());
            return self.open_ready();
        }
        if event.job.is_some() || self.project.is_none() {
            return Vec::new(); // what matters of it is in the overview
        }
        let chat = if event.everyone { EVERYONE } else { &event.agent };
        let passed = matches!(&event.what, What::Ended { text, .. } if text.trim() == "PASS");
        if matches!(event.what, What::Ended { .. }) && !passed && event.time > self.opened && chat != self.selected {
            *self.unread.entry(chat.into()).or_default() += 1;
        }
        Vec::new()
    }

    fn answer(&mut self, purpose: Purpose, answer: Result<Reply, String>) -> Vec<Do> {
        if let Purpose::Added { card, .. } | Purpose::Changed { card, .. } = &purpose {
            self.waiting.retain(|c| c != card);
        }
        let reply = match answer {
            Ok(reply) => reply,
            Err(why) => {
                self.say(why, false);
                self.skill_error(&purpose);
                let here = self.picker.is_some() && self.prompt.is_none();
                if let (Purpose::Added { typed, .. }, true) = (&purpose, here) {
                    let text: Vec<char> = format!("{typed} ").chars().collect();
                    self.prompt = Some(Prompt { what: Typing::Card, cursor: text.len(), text });
                }
                if let Purpose::Offers(card) = &purpose {
                    self.offered(card, None);
                }
                if let Some(picker) = &mut self.picker {
                    picker.busy = false;
                    if purpose == Purpose::Found {
                        picker.found = Some(Vec::new());
                    }
                }
                return Vec::new();
            }
        };
        match purpose {
            Purpose::Added { card, .. } => self.say(format!("Added {card}."), true),
            Purpose::Tell(text) | Purpose::Changed { done: text, .. } => {
                if !text.is_empty() {
                    self.say(text, true);
                }
            }
            Purpose::Show(project) => {
                let mut todo = self.open(project);
                self.starting = true;
                if self.picker.is_none() {
                    todo.extend(self.pick());
                }
                return todo;
            }
            Purpose::Job => self.job_answer(&reply),
            Purpose::Memory => self.memory_answer(reply),
            Purpose::SkillOffers(_) | Purpose::Skill => return self.skill_answer(purpose, reply),
            Purpose::Offers(card) => {
                if let Reply::CardModels { offers } = reply {
                    self.offered(&card, Some(offers));
                }
            }
            Purpose::OffersAt { card, url, model } => {
                let Reply::Models { models } = reply else { return Vec::new() };
                return self.offered_at(&card, &url, model.as_deref(), models);
            }
            Purpose::Found => {
                if let (Reply::Found { found }, Some(picker)) = (reply, &mut self.picker) {
                    (picker.found, picker.row) = (Some(found), 0);
                }
            }
            Purpose::Server { url, model, context } => {
                let Reply::Models { models } = reply else { return Vec::new() };
                return self.server(url, &models, model.as_deref(), context);
            }
        }
        Vec::new()
    }

    /// Add a card for a server's model, or ask for what's missing.
    fn server(&mut self, url: String, models: &[Offered], model: Option<&str>, context: Option<u64>) -> Vec<Do> {
        if let (None, [_, _, ..], Some(picker)) = (model, models, &mut self.picker) {
            // Let the owner pick from the list instead of typing a long name.
            let new = models.iter().map(|m| Found::Model { url: url.clone(), offered: m.clone() });
            let found = picker.found.get_or_insert_default();
            let had = found.len();
            for f in new {
                if !found.contains(&f) {
                    found.push(f);
                }
            }
            picker.row = had.min(found.len() - 1);
            self.say(format!("That server has {} models. Pick one.", models.len()), true);
            return Vec::new();
        }
        let only = model.or(if let [only] = models { Some(only.model.as_str()) } else { None });
        let offered = models.iter().find(|m| Some(m.model.as_str()) == only);
        if let (Some(offered), None) = (offered, context.or(offered.and_then(|o| o.context))) {
            let text: Vec<char> = format!("{url} {} ", offered.model).chars().collect();
            self.prompt = Some(Prompt { what: Typing::Context, cursor: text.len(), text });
            return Vec::new();
        }
        match ModelServer::choose(&url, models, model, context) {
            Ok(server) => return self.add_card(server.short_name(), CardKind::ModelServer(server)),
            Err(why) => self.say(why, false),
        }
        Vec::new()
    }

    fn add_card(&mut self, name: String, kind: CardKind) -> Vec<Do> {
        if self.first_is_coming() {
            return Vec::new();
        }
        let free = free(&name, |n| self.card(n).is_some());
        let done = format!("Added {free}.");
        vec![Do::Ask(Request::AddCard { card: Card { name: free, lead: false, kind } }, Purpose::Tell(done))]
    }

    /// Whether the first card of all is still being added. It leads, so no other one may get there before it.
    fn first_is_coming(&mut self) -> bool {
        let Some(first) = self.waiting.first().filter(|_| self.overview.cards.is_empty()) else { return false };
        self.say(format!("{first} is still being added. Add this one after that."), false);
        true
    }

    fn add_from_openrouter(&mut self, typed: &str, settings: &str) -> Vec<Do> {
        let (model, context, data) = match at_openrouter(settings) {
            Ok(found) => found,
            Err(why) => {
                self.say(why, false);
                return Vec::new();
            }
        };
        if self.first_is_coming() {
            self.prompt = Some(Prompt { what: Typing::Card, cursor: typed.chars().count(), text: typed.chars().collect() });
            return Vec::new();
        }
        self.say("Asking OpenRouter about that model...", true);
        let name = free(&short_name(&model), |n| self.card(n).is_some() || self.waiting.iter().any(|w| w == n));
        let settings = OpenRouter { model, context: context.unwrap_or(0), data: data.unwrap_or_default(), ..OpenRouter::default() };
        let card = Card { name, lead: false, kind: CardKind::OpenRouter(Box::new(settings)) };
        self.waiting.push(card.name.clone());
        let purpose = Purpose::Added { card: card.name.clone(), typed: typed.trim().into() };
        vec![Do::Ask(Request::AddCard { card }, purpose)]
    }

    /// Whether this would reach a card before its change does, and says so. The card could still run on the old model then, or
    /// let providers do what the owner has just taken back.
    pub fn overtakes(&mut self, what: Typing) -> bool {
        let reaches = |card: &String| match what {
            Typing::Message => self.selected == EVERYONE || self.selected == *card,
            Typing::Job | Typing::Answer(_) => true,
            _ => false,
        };
        let Some(card) = self.waiting.iter().find(|c| self.card(c).is_some() && reaches(c)) else { return false };
        self.say(format!("{card} is still being changed. Do this again in a moment."), false);
        true
    }

    /// Do this once the owner says yes.
    pub fn ask_to(&mut self, question: String, done: String, yes: Request) {
        self.confirm = Some(Confirm { question, yes, done });
    }

    fn key(&mut self, key: Key) -> Vec<Do> {
        if key == Key::Ctrl('c') {
            return vec![Do::Quit];
        }
        if let Some(confirm) = self.confirm.take() {
            return if matches!(key, Key::Char('y' | 'Y')) { vec![Do::Ask(confirm.yes, Purpose::Tell(confirm.done))] } else { Vec::new() };
        }
        if self.prompt.is_some() {
            return self.typing(key);
        }
        self.flash = None;
        if self.skills.is_some() {
            return self.skills_key(key);
        }
        if self.jobs.is_some() {
            return self.jobs_key(&key);
        }
        if self.notes.is_some() {
            return self.notes_key(&key);
        }
        if self.browser.is_some() {
            return self.browsing(key);
        }
        if self.picker.is_some() {
            return self.picking(key);
        }
        if self.swap.is_some() {
            return self.swap_key(key);
        }
        if self.roles.is_some() {
            return self.choosing_roles(key);
        }
        if self.project.is_some() { self.board_key(key) } else { self.list_key(key) }
    }

    fn picking(&mut self, key: Key) -> Vec<Do> {
        let choices = self.choices();
        let Some(picker) = &mut self.picker else { return Vec::new() };
        let last = choices.len() - 1;
        picker.row = picker.row.min(last);
        match key {
            Key::Char('q') => return vec![Do::Quit],
            Key::Esc | Key::Left => {
                self.picker = None;
                if std::mem::take(&mut self.starting) && self.overview.skills.iter().any(|s| s.waiting.is_none()) {
                    self.skills = Some(Skills { starting: true, ..Skills::default() });
                    return vec![Do::Ask(Request::Skills, Purpose::Tell(String::new()))];
                }
            }
            Key::Up | Key::WheelUp | Key::Char('k') => picker.row = picker.row.saturating_sub(1),
            Key::Down | Key::WheelDown | Key::Char('j') => picker.row = (picker.row + 1).min(last),
            Key::Home => picker.row = 0,
            Key::End => picker.row = last,
            Key::Char('r') => return self.pick(),
            Key::Click(_, y) => {
                if let Some(row) = crate::view::choice_at(picker.row, last + 1, self.height, y) {
                    picker.row = row;
                    return self.picked(&choices[row]);
                }
            }
            Key::Enter | Key::Char(' ') => {
                let row = picker.row;
                return self.picked(&choices[row]);
            }
            // An address pasted here can only be meant for the last row.
            Key::Paste(_) => {
                self.type_a(Typing::Card);
                return self.typing(key);
            }
            Key::Ctrl('v') | Key::RightClick => return vec![Do::Paste { selected: false }],
            Key::MiddleClick => return vec![Do::Paste { selected: true }],
            _ => {}
        }
        Vec::new()
    }

    fn picked(&mut self, choice: &Choice) -> Vec<Do> {
        match choice {
            Choice::Address => self.type_a(Typing::Card),
            Choice::Card(card) => {
                let (project, on) = (self.project.clone().unwrap_or_default(), self.is_off(card));
                let text = format!("{card} is switched {} in this project.", if on { "on" } else { "off" });
                return vec![Do::Ask(Request::SwitchCard { project, card: card.clone(), on }, Purpose::Tell(text))];
            }
            Choice::New(_) if self.picker.as_ref().is_some_and(|p| p.busy) => {}
            Choice::New(found) => {
                let todo = match found {
                    Found::ClaudeCode => self.add_card("claude".into(), CardKind::ClaudeCode(Subscription::default())),
                    Found::Codex => self.add_card("codex".into(), CardKind::Codex(Subscription::default())),
                    Found::Antigravity => self.add_card("antigravity".into(), CardKind::Antigravity(Subscription::default())),
                    Found::Model { url, offered } => self.server(url.clone(), std::slice::from_ref(offered), Some(&offered.model), None),
                };
                if let Some(picker) = &mut self.picker {
                    picker.busy = !todo.is_empty();
                }
                return todo;
            }
        }
        Vec::new()
    }

    fn list_key(&mut self, key: Key) -> Vec<Do> {
        let projects = self.overview.projects.len();
        let last = self.project_rows() - 1;
        let name = self.overview.projects.get(self.row).map(|p| p.project.name.clone());
        match key {
            Key::Char('q') => return vec![Do::Quit],
            Key::Up | Key::WheelUp | Key::Char('k') => self.row = self.row.saturating_sub(1),
            Key::Down | Key::WheelDown | Key::Char('j') => self.row = (self.row + 1).min(last),
            Key::Home => self.row = 0,
            Key::End => self.row = last,
            Key::Char(c @ '1'..='9') if (c as usize - '1' as usize) < projects => self.row = c as usize - '1' as usize,
            Key::Click(x, _) if self.overview.guide.on && crate::view::is_guide(self, x) => return self.talk(),
            Key::Click(_, y) => {
                if let Some(row) = crate::view::project_at(self.row, last + 1, self.height, y) {
                    if row >= projects || row == self.row {
                        self.row = row;
                        return self.list_key(Key::Enter);
                    }
                    self.row = row;
                }
            }
            Key::Enter | Key::Right => match name {
                Some(name) => return self.open(name),
                None if self.row == last => self.type_a(Typing::NewProject),
                None if self.row + 1 == last => self.browse(),
                None => {
                    let folder = self.offer().unwrap_or_default().to_string();
                    return self.add_project(folder, false);
                }
            },
            Key::Char('g') => {
                let on = !self.overview.guide.on;
                let how = if on { "You can tell an agent here what you want to work on." } else { "The guide is off." };
                return vec![Do::Ask(Request::Guided { on }, Purpose::Tell(format!("{how} g changes it back.")))];
            }
            Key::Char('t') if self.overview.guide.on => return self.talk(),
            Key::Char('x') if self.overview.guide.on => {
                let stop = Request::Stop { project: GUIDE.into(), card: Some(EVERYONE.into()) };
                return vec![Do::Ask(stop, Purpose::Tell("Stopping the guide.".into()))];
            }
            Key::Char('c') if self.overview.guide.on => {
                self.confirm = Some(Confirm {
                    question: "Clear the chat with the guide? Your projects stay as they are.".into(),
                    done: "Cleared.".into(),
                    yes: Request::Clear { project: GUIDE.into(), card: EVERYONE.into() },
                });
            }
            Key::PageUp => self.scroll_by(-(self.scroll.page.saturating_sub(1).max(1) as isize)),
            Key::PageDown => self.scroll_by(self.scroll.page.saturating_sub(1).max(1) as isize),
            Key::Char('s') => return self.show_skills(),
            Key::Char('n') => self.type_a(Typing::NewProject),
            Key::Char('a') => self.browse(),
            Key::Char('r') => {
                if let Some(project) = name {
                    self.confirm = Some(Confirm {
                        question: format!("Take {project} off this list? Its folder and history stay."),
                        done: format!("{project} is off the list."),
                        yes: Request::RemoveProject { project },
                    });
                }
            }
            _ => {}
        }
        Vec::new()
    }

    /// Look for a folder, starting next to the project you're on.
    fn browse(&mut self) {
        let near = self.overview.projects.get(self.row).or(self.overview.projects.last());
        let near = near.and_then(|p| Path::new(&p.project.folder).parent());
        let opened =
            near.and_then(|p| Browser::open(p).ok()).map_or_else(|| Browser::open(&std::env::home_dir().unwrap_or("/".into())), Ok);
        match opened {
            Ok(browser) => self.browser = Some(browser),
            Err(why) => self.say(why, false),
        }
    }

    fn browsing(&mut self, key: Key) -> Vec<Do> {
        let Some(browser) = &mut self.browser else { return Vec::new() };
        let last = browser.rows().len() - 1;
        let page = self.height.saturating_sub(12).max(1);
        let mut went = Ok(true);
        match key {
            Key::Esc => self.browser = None,
            Key::Up | Key::WheelUp => browser.row = browser.row.saturating_sub(1),
            Key::Down | Key::WheelDown => browser.row = (browser.row + 1).min(last),
            Key::PageUp => browser.row = browser.row.saturating_sub(page),
            Key::PageDown => browser.row = (browser.row + page).min(last),
            Key::Home => browser.row = 0,
            Key::End => browser.row = last,
            Key::Left | Key::Backspace => went = browser.up().map(|()| true),
            Key::Right if browser.row > 1 => went = browser.enter(),
            Key::Enter => went = browser.enter(),
            Key::Click(_, y) => {
                if let Some(row) = crate::view::choice_at(browser.row, last + 1, self.height, y) {
                    browser.row = row;
                    went = browser.enter();
                }
            }
            Key::Char(c @ ('/' | '~')) => {
                self.type_a(Typing::ExistingProject);
                return self.typing(Key::Char(c));
            }
            Key::Char(c) => browser.jump(c),
            Key::Paste(_) => {
                self.type_a(Typing::ExistingProject);
                return self.typing(key);
            }
            Key::Ctrl('v') | Key::RightClick => return vec![Do::Paste { selected: false }],
            Key::MiddleClick => return vec![Do::Paste { selected: true }],
            _ => {}
        }
        match went {
            Ok(true) => Vec::new(),
            Ok(false) => {
                let folder = self.browser.as_ref().map(|b| b.at.display().to_string()).unwrap_or_default();
                self.add_project(folder, false)
            }
            Err(why) => {
                self.say(why, false);
                Vec::new()
            }
        }
    }

    fn add_project(&mut self, folder: String, create: bool) -> Vec<Do> {
        // One that's on the list already only needs opening.
        let trimmed = folder.trim_end_matches('/');
        if let Some(known) = self.overview.projects.iter().find(|p| p.project.folder == trimmed) {
            let name = known.project.name.clone();
            return self.open(name);
        }
        let last = Path::new(&folder).file_name().unwrap_or_default().to_string_lossy().to_lowercase();
        let name: String = last.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '-' }).take(28).collect();
        let name = name.trim_start_matches(|c: char| !c.is_ascii_lowercase());
        let name = if name.is_empty() { "project" } else { name };
        let name = free(name, |n| self.overview.projects.iter().any(|p| p.project.name == n));
        let project =
            Project { name: name.clone(), folder, off: Vec::new(), seats: BTreeMap::new(), skills: Vec::new(), skills_off: Vec::new() };
        vec![Do::Ask(Request::AddProject { project, create }, Purpose::Show(name))]
    }

    fn choosing_roles(&mut self, key: Key) -> Vec<Do> {
        let at = if let Key::Click(x, y) = key { crate::view::role_at(self, x, y) } else { None };
        let Some(roles) = &mut self.roles else { return Vec::new() };
        let last = Role::ALL.len();
        let typed = std::mem::take(&mut roles.typed);
        let priority = roles.seat.priority;
        match key {
            Key::Esc => self.roles = None,
            Key::Up | Key::Char('k') => roles.row = roles.row.saturating_sub(1),
            Key::Down | Key::Char('j') => roles.row = (roles.row + 1).min(last),
            Key::Home => roles.row = 0,
            Key::End => roles.row = last,
            Key::Char(' ') => roles.tick(),
            Key::Click(..) => {
                if let Some(row) = at {
                    roles.row = row;
                    roles.tick();
                }
            }
            Key::Left | Key::Char('-') => (roles.row, roles.seat.priority) = (last, priority.saturating_sub(1).max(1)),
            Key::Right | Key::Char('+') => (roles.row, roles.seat.priority) = (last, (priority + 1).min(99)),
            Key::Char(c) if c.is_ascii_digit() => {
                let digit = c as u32 - '0' as u32;
                let more = priority * 10 + digit;
                roles.seat.priority = if typed && more <= 99 { more } else { digit.max(1) };
                (roles.row, roles.typed) = (last, true);
            }
            Key::Enter if roles.seat.roles.is_empty() => {
                self.say("Tick at least one role. To keep a card out of this project, press Esc and then o.", false);
            }
            Key::Enter => {
                let (card, seat) = (roles.card.clone(), roles.seat.clone());
                self.roles = None;
                return self.set_seat(card, seat);
            }
            _ => {}
        }
        Vec::new()
    }

    fn set_seat(&self, card: String, seat: Seat) -> Vec<Do> {
        let text = format!("{card} is now {}, priority {}.", seat.names(), seat.priority);
        let project = self.project.clone().unwrap_or_default();
        vec![Do::Ask(Request::SetSeat { project, card, seat }, Purpose::Tell(text))]
    }

    fn board_key(&mut self, key: Key) -> Vec<Do> {
        let names = self.names();
        let at = names.iter().position(|n| *n == self.selected).unwrap_or(0);
        let project = self.project.clone().unwrap_or_default();
        let card = self.selected.clone();
        let everyone = card == EVERYONE;
        let tell = |request, text: String| vec![Do::Ask(request, Purpose::Tell(text))];
        match key {
            Key::Char('q') => return vec![Do::Quit],
            Key::Esc | Key::Left if self.reading && self.narrow() => self.reading = false,
            Key::Esc => {
                self.row = self.overview.projects.iter().position(|p| p.project.name == project).unwrap_or(0);
                return self.show_list();
            }
            Key::Char('a') => return self.pick(),
            Key::Char('s') => return self.show_skills(),
            Key::Char('j') => self.jobs = Some(Jobs::default()),
            Key::Char('m') => return self.show_memory(),
            Key::Paste(_) => self.say("Press Enter to write a message, then paste.", false),
            Key::Char('p') => self.activity = !self.activity,
            Key::Char('v') => self.reading = !self.reading,
            Key::PageUp => self.scroll_by(-(self.scroll.page.saturating_sub(1).max(1) as isize)),
            Key::PageDown => self.scroll_by(self.scroll.page.saturating_sub(1).max(1) as isize),
            Key::WheelUp => self.scroll_by(-3),
            Key::WheelDown => self.scroll_by(3),
            Key::Home => self.scroll.top = Some(0),
            Key::End => self.scroll.top = None,
            Key::Click(x, y) => {
                if let Some(name) = crate::view::card_at(self, x, y) {
                    self.select(name);
                }
            }
            _ if names.is_empty() => {}
            Key::Up => self.select(names[at.saturating_sub(1)].clone()),
            Key::Down => self.select(names[(at + 1).min(names.len() - 1)].clone()),
            Key::Char(c @ '1'..='9') => {
                if let Some(name) = names.get(c as usize - '1' as usize) {
                    self.select(name.clone());
                }
            }
            Key::Enter if self.is_off(&card) => self.say(format!("{card} is switched off in this project; o switches it on"), false),
            Key::Enter => self.type_a(Typing::Message),
            Key::Char('x') => return tell(Request::Stop { project, card: Some(card.clone()) }, format!("Stopping {card}.")),
            Key::Char('c') => {
                self.confirm = Some(Confirm {
                    question: format!("Clear the chat with {card}? The agent forgets it too. A copy stays in the project's history file."),
                    done: "Cleared.".into(),
                    yes: Request::Clear { project, card },
                });
            }
            Key::Char('e') if everyone => self.say("Select a card first. Each card has its own roles.", false),
            Key::Char('e') => {
                if let Some(seat) = self.seat(&card) {
                    self.roles = Some(Roles { card, seat, row: 0, typed: false });
                }
            }
            Key::Char('w') if everyone => self.say("Select a card first. Each card has its own model.", false),
            Key::Char('w') => return self.show_models(card),
            Key::Char('l') if !everyone => {
                if let Some(mut seat) = self.seat(&card).filter(|s| !s.has(Role::Lead)) {
                    seat.roles.insert(0, Role::Lead);
                    return self.set_seat(card, seat);
                }
            }
            Key::Char('o') if !everyone => {
                let on = self.is_off(&card);
                let text = format!("{card} is switched {} in this project.", if on { "on" } else { "off" });
                return tell(Request::SwitchCard { project, card, on }, text);
            }
            Key::Char('r') if !everyone => {
                self.confirm = Some(Confirm {
                    question: format!("Remove the card {card} from all projects?"),
                    done: format!("Removed {card}."),
                    yes: Request::RemoveCard { card },
                });
            }
            _ => {}
        }
        Vec::new()
    }

    fn scroll_by(&mut self, lines: isize) {
        self.scroll.by(lines);
    }

    pub fn type_a(&mut self, what: Typing) {
        self.prompt = Some(Prompt { what, text: Vec::new(), cursor: 0 });
        if what == Typing::Message {
            self.reading = true;
        }
    }

    pub fn typing(&mut self, key: Key) -> Vec<Do> {
        self.flash = None;
        let narrow = self.narrow();
        let Some(p) = &mut self.prompt else { return Vec::new() };
        match key {
            Key::Ctrl('v') | Key::RightClick => return vec![Do::Paste { selected: false }],
            Key::MiddleClick => return vec![Do::Paste { selected: true }],
            Key::Esc => self.prompt = None,
            // With nothing typed yet, you can go straight to the list.
            Key::Up | Key::Down if p.what == Typing::Guide && p.text.is_empty() => {
                self.prompt = None;
                return self.list_key(key);
            }
            // A click on the list goes there. In a narrow window the guide has the screen, so one on it isn't for the list.
            Key::Click(..) if p.what == Typing::Guide && p.text.is_empty() && !narrow => {
                self.prompt = None;
                return self.list_key(key);
            }
            // The letters that come next would be keys for the list.
            Key::Enter if p.what == Typing::Guide && p.text.iter().all(|c| c.is_whitespace()) => {}
            Key::Enter => {
                let text: String = p.text.iter().collect();
                let what = p.what;
                self.prompt = None;
                if !text.trim().is_empty() {
                    return self.typed(what, text.trim());
                }
            }
            Key::Char(c) => {
                p.text.insert(p.cursor, c);
                p.cursor += 1;
            }
            Key::Paste(text) => {
                let text: Vec<char> = printable(&text).replace('\t', "    ").trim_end_matches('\n').chars().collect();
                let len = text.len();
                p.text.splice(p.cursor..p.cursor, text);
                p.cursor += len;
            }
            Key::Backspace if p.cursor > 0 => {
                p.cursor -= 1;
                p.text.remove(p.cursor);
            }
            Key::Delete if p.cursor < p.text.len() => drop(p.text.remove(p.cursor)),
            Key::Left => p.cursor = p.cursor.saturating_sub(1),
            Key::Right => p.cursor = (p.cursor + 1).min(p.text.len()),
            Key::Home | Key::Ctrl('a') => p.cursor = 0,
            Key::End | Key::Ctrl('e') => p.cursor = p.text.len(),
            Key::Ctrl('u') => {
                p.text.drain(..p.cursor);
                p.cursor = 0;
            }
            Key::Ctrl('w') => {
                let word = p.text[..p.cursor].iter().rposition(|c| !c.is_whitespace()).unwrap_or(0);
                let start = p.text[..word].iter().rposition(|c| c.is_whitespace()).map_or(0, |i| i + 1);
                p.text.drain(start..p.cursor);
                p.cursor = start;
            }
            Key::PageUp => self.scroll_by(-(self.scroll.page.max(1) as isize)),
            Key::PageDown => self.scroll_by(self.scroll.page.max(1) as isize),
            Key::WheelUp => self.scroll_by(-3),
            Key::WheelDown => self.scroll_by(3),
            _ => {}
        }
        Vec::new()
    }

    fn typed(&mut self, what: Typing, text: &str) -> Vec<Do> {
        if self.overtakes(what) {
            self.prompt = Some(Prompt { what, cursor: text.chars().count(), text: text.chars().collect() });
            return Vec::new();
        }
        match what {
            Typing::Message => {
                self.scroll.top = None;
                let (project, card) = (self.project.clone().unwrap_or_default(), self.selected.clone());
                vec![Do::Ask(Request::Send { project, card, text: text.into(), fresh: false, follow: false }, Purpose::Tell(String::new()))]
            }
            Typing::Guide => {
                self.scroll.top = None;
                self.type_a(Typing::Guide); // it's a conversation
                let folder = self.offer().map(String::from);
                vec![Do::Ask(Request::Guide { text: text.into(), folder, follow: false }, Purpose::Tell(String::new()))]
            }
            Typing::NewProject | Typing::ExistingProject => self.add_project(full_path(text), what == Typing::NewProject),
            Typing::Job => self.start_job(text),
            Typing::Answer(job) => self.resume_job(job, text),
            Typing::Note => self.typed_note(text),
            Typing::Skills => {
                let address = text.contains("://") || text.starts_with("git@");
                self.offer_skills(Some(if address { text.into() } else { full_path(text) }))
            }
            Typing::Model | Typing::ModelContext => self.typed_model(what, text),
            Typing::Card if text.split_whitespace().next() == Some("openrouter") => {
                self.add_from_openrouter(text, text.trim_start().trim_start_matches("openrouter"))
            }
            Typing::Card | Typing::Context => {
                let mut words = text.split_whitespace().map(String::from);
                let (first, second) = (words.next().unwrap_or_default(), words.next());
                let context = words.next().map(|w| w.replace(['.', ','], "").parse::<u64>());
                if matches!(context, Some(Err(_))) || what == Typing::Context && context.is_none() {
                    self.say("End with the context size in tokens, such as 32768.", false);
                    self.prompt = Some(Prompt { what, cursor: text.chars().count(), text: text.chars().collect() });
                    return Vec::new();
                }
                let own = Subscription { model: second.clone(), program: None };
                match first.as_str() {
                    "claude" => self.add_card(first, CardKind::ClaudeCode(own)),
                    "codex" => self.add_card(first, CardKind::Codex(own)),
                    "antigravity" | "agy" => self.add_card("antigravity".into(), CardKind::Antigravity(own)),
                    other => {
                        if let Some(url) = address(other) {
                            self.say("Asking the server which models it has...", true);
                            let context = context.and_then(Result::ok);
                            return vec![Do::Ask(Request::Models { url: url.clone() }, Purpose::Server { url, model: second, context })];
                        }
                        self.say(
                            "Type claude, codex, antigravity, openrouter and a model, or a server's address such as http://127.0.0.1:8001/v1",
                            false,
                        );
                        Vec::new()
                    }
                }
            }
        }
    }
}

fn full_path(text: &str) -> String {
    match (text.strip_prefix('~'), std::env::home_dir()) {
        (Some(rest), Some(home)) => format!("{}{rest}", home.display()),
        _ if text.starts_with('/') => text.into(),
        _ => std::env::current_dir().unwrap_or_default().join(text).display().to_string(),
    }
}

/// What was typed about a model at OpenRouter: its name, and maybe its context size and what providers may do with the work.
pub fn at_openrouter(text: &str) -> Result<(String, Option<u64>, Option<Data>), String> {
    let (mut model, mut context, mut data) = (None, None, None);
    for word in text.split_whitespace() {
        if let Some(option) = word.strip_prefix("--") {
            let said = Data::parse(option).ok_or("The only options here are --may-keep, --may-train and --keep-nothing.")?;
            if data.replace(said).is_some() {
                return Err("Choose one of --may-keep, --may-train and --keep-nothing.".into());
            }
        } else if model.is_none() {
            model = Some(word.to_string());
        } else if let Ok(size) = word.replace(['.', ','], "").parse() {
            context = Some(size);
        } else {
            return Err("After the model can only come its context size, --may-keep, --may-train or --keep-nothing.".into());
        }
    }
    Ok((model.ok_or("Type the model too, such as openrouter deepseek/deepseek-v4.1-flash-1214")?, context, data))
}

/// A name that isn't taken: `qwen`, then `qwen-2`.
fn free(name: &str, taken: impl Fn(&str) -> bool) -> String {
    let more = (2..).map(|i| format!("{name}-{i}"));
    [name.to_string()].into_iter().chain(more).find(|n| !taken(n)).unwrap_or_default()
}

impl Roles {
    fn tick(&mut self) {
        let Some(role) = Role::ALL.get(self.row) else { return };
        if self.seat.has(*role) {
            self.seat.roles.retain(|r| r != role);
        } else {
            self.seat.roles.push(*role);
            self.seat.roles.sort();
        }
    }
}

/// Whether a card runs on something that was found.
fn runs(card: &Card, found: &Found) -> bool {
    match (&card.kind, found) {
        (CardKind::ClaudeCode(_), Found::ClaudeCode)
        | (CardKind::Codex(_), Found::Codex)
        | (CardKind::Antigravity(_), Found::Antigravity) => true,
        (CardKind::ModelServer(s), Found::Model { url, offered }) => s.model == offered.model && s.is_at(url),
        _ => false,
    }
}

/// A server's address from what people copy: with or without `http://`, `/v1` or the rest of a path.
pub fn address(text: &str) -> Option<String> {
    let text = text.trim_matches(['"', '\'', '`', '<', '>', ',']).trim_end_matches('/');
    if !text.contains([':', '.']) && text != "localhost" {
        return None;
    }
    let text = if text.contains("://") { text.to_string() } else { format!("http://{text}") };
    let text = ["/chat/completions", "/completions", "/models"].iter().fold(text.as_str(), |t, end| t.strip_suffix(end).unwrap_or(t));
    let bare = text.split_once("://").is_some_and(|(_, rest)| !rest.contains('/'));
    Some(if bare { format!("{text}/v1") } else { text.into() })
}
