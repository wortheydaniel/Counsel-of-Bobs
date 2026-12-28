//! Draws the board. It changes nothing but the scroll limits, which depend on the size of the screen.

use crate::app::{App, Choice, Scroll, Typing};
use crate::browse::Row;
use crate::model::{Action, From, Kind, Live};
use crate::screen::{Screen, Style, clip, text_width};
use crate::swap::current;
use crate::system::Stats;
use crate::term::Local;
use crate::text::{Line, layout};
use bobs_proto::{CardKind, Data, EVERYONE, EndState, Found, JobState, ProjectState, Role, printable};
use std::rc::Rc;

mod jobs;
mod skills;

pub use skills::skill_at;

const HEADER: usize = 5;
/// Where the list of projects starts, and how many rows each takes.
pub const LIST_TOP: usize = HEADER + 1;
pub const LIST_ROW: usize = 3;
/// Where the picker's rows start.
const PICK_TOP: usize = HEADER + 4;

#[derive(Clone, Copy)]
struct Area {
    x: usize,
    y: usize,
    w: usize,
    h: usize,
}

impl Area {
    fn right(self) -> usize {
        self.x + self.w
    }
}

pub fn draw(app: &mut App, s: &mut Screen) {
    s.clear();
    if s.height < 12 || s.width < 40 {
        s.put(0, 0, s.width, "This window is too small for the board.", Style::WARN);
        return;
    }
    header(app, s);
    let body = Area { x: 0, y: HEADER, w: s.width, h: s.height - HEADER - 1 };
    if app.skills.is_some() {
        skills::skills(app, s);
    } else if app.jobs.is_some() {
        jobs::jobs(app, s);
    } else if app.notes.is_some() {
        jobs::notes(app, s);
    } else if app.browser.is_some() {
        browser(app, s);
    } else if app.project.is_none() && app.picker.is_none() {
        if app.overview.guide.on { guided(app, s, body) } else { projects(app, s, s.width) }
    } else if app.picker.is_some() {
        picker(app, s);
    } else if app.swap.is_some() {
        models(app, s);
    } else if app.overview.cards.is_empty() {
        let lines = [
            ("No cards yet.", Style::WHITE),
            ("", Style::TEXT),
            ("A card is one agent: a model on your own computer or at OpenRouter, Claude Code, Codex or Antigravity.", Style::TEXT),
            (
                "Press  a  to see what this computer has. The first one you add becomes the lead: the one that does what you ask for in Everyone.",
                Style::BRIGHT,
            ),
        ];
        for (i, (text, style)) in lines.iter().enumerate() {
            s.put(4, body.y + 2 + i, s.width - 1, text, *style);
        }
    } else if app.narrow() {
        if app.reading { right(app, s, body) } else { cards(app, s, body) }
    } else {
        cards(app, s, left(app, body));
        let x = left(app, body).w + 1;
        right(app, s, Area { x, w: body.w - x, ..body });
    }
    if app.skills.is_none() && app.jobs.is_none() && app.notes.is_none() {
        roles(app, s);
    }
    bottom(app, s);
}

fn left(app: &App, body: Area) -> Area {
    let w = if app.narrow() { body.w } else { (body.w * 37 / 100).clamp(40, 70) };
    Area { w, ..body }
}

fn capital(name: &str) -> String {
    let mut c = name.chars();
    c.next().map_or_else(String::new, |f| f.to_uppercase().chain(c).collect())
}

fn duration(millis: u64) -> String {
    match millis / 1000 {
        s @ 0..=59 => format!("{s}s"),
        s @ 60..=3599 => format!("{}m {:02}s", s / 60, s % 60),
        s @ 3600..=86_399 => format!("{}h {:02}m", s / 3600, s % 3600 / 60),
        s => format!("{}d", s / 86_400),
    }
}

fn gigabytes(bytes: u64) -> String {
    format!("{}.{}", bytes >> 30, ((bytes & ((1 << 30) - 1)) * 10) >> 30)
}

fn header(app: &App, s: &mut Screen) {
    let w = s.width;
    let place = app.project.as_ref().map_or("projects".into(), Clone::clone);
    let x = s.put(0, 0, w, " BOBS", Style::WHITE);
    let x = s.put(x, 0, w, "  ·  ", Style::DIM);
    let x = s.put(x, 0, w, &place, Style::BRIGHT);
    let (dot, style) = match app.up {
        Some(true) => ("● daemon on", Style::GOOD),
        Some(false) => ("● daemon OFF", Style::BAD),
        None => ("○ connecting", Style::DIM),
    };
    let clock = Local::new(app.now).full();
    let from = w.saturating_sub(text_width(dot) + 3 + text_width(&clock) + 1);
    if from > x + 2 {
        let x = s.put(from, 0, w, dot, style);
        s.put(x + 3, 0, w, &clock, Style::TEXT);
    }

    let label = |s: &mut Screen, y: usize, text: &str| s.put(0, y, w, text, Style::DIM);
    let mut x = label(s, 1, " WORKING   ");
    let running = app.overview.projects.iter().map(|p| (p.project.name.as_str(), &p.running));
    let running: Vec<_> = running.chain([("guide", &app.overview.guide.running)]).filter(|(_, r)| !r.is_empty()).collect();
    if running.is_empty() {
        s.put(x, 1, w - 1, "nobody", Style::TEXT);
    }
    for (i, (project, runs)) in running.iter().enumerate() {
        let names: Vec<_> = runs.iter().map(|r| r.agent.as_str()).collect();
        x = s.put(x, 1, w - 1, if i > 0 { "   │   " } else { "" }, Style::DIM);
        x = s.put(x, 1, w - 1, project, Style::BRIGHT);
        x = s.put(x, 1, w - 1, &format!("  {}", names.join(", ")), Style::GOOD);
    }

    let servers: usize = app.overview.cards.iter().filter(|c| c.up.is_some()).map(|c| c.card.name.len() + 17).sum();
    let parts = system(&app.stats, w.saturating_sub(12 + servers));
    let mut x = label(s, 2, " SYSTEM    ");
    x = s.put(x, 2, w - 1, &parts.join("  ·  "), Style::TEXT);
    let mut dot = if parts.is_empty() { "" } else { "  ·  " };
    for (name, up) in app.overview.cards.iter().filter_map(|c| Some((&c.card.name, c.up?))) {
        x = s.put(x, 2, w - 1, &format!("{dot}{}'s model ", capital(name)), Style::TEXT);
        dot = "  ·  ";
        x = if up { s.put(x, 2, w - 1, "up", Style::GOOD) } else { s.put(x, 2, w - 1, "OFF", Style::BAD) };
    }

    let mut needs = Vec::new();
    if app.overview.guide.asks {
        needs.push(("the guide waits for your yes".into(), Style::ASK));
    }
    for p in &app.overview.projects {
        needs.extend(p.blocked.iter().map(|c| (format!("{} in {} needs your answer", capital(c), p.project.name), Style::ASK)));
        for job in p.jobs.iter().filter(|j| j.needs_you()) {
            let what = if job.state == JobState::NeedsYou { "needs you" } else { "was stopped" };
            needs.push((format!("job {} in {} {what} (j)", job.id, p.project.name), Style::ASK));
        }
    }
    let waiting: Vec<_> = app.overview.skills.iter().filter(|s| s.waiting.is_some()).collect();
    match waiting[..] {
        [] => {}
        [one] => needs.push((format!("the skill {} waits for your approval (s)", one.name), Style::ASK)),
        _ => needs.push((format!("{} skills wait for your approval (s)", waiting.len()), Style::ASK)),
    }
    let off = app.overview.cards.iter().filter(|c| c.up == Some(false));
    needs.extend(off.map(|c| (format!("{}'s model server isn't answering", capital(&c.card.name)), Style::BAD)));
    if app.up == Some(false) {
        needs.push(("the daemon isn't running, so nobody works: start bobs again".into(), Style::BAD));
    }
    let mut x = label(s, 3, " NEEDS YOU ");
    if needs.is_empty() {
        s.put(x, 3, w, "✓ nothing", Style::GOOD);
    }
    for (i, (text, style)) in needs.iter().enumerate() {
        x = s.put(x, 3, w - 1, if i > 0 { "   │   " } else { "" }, Style::DIM);
        x = s.put(x, 3, w - 1, text, *style);
    }
    s.put(0, 4, w, &"═".repeat(w), Style::ACCENT);
}

/// The first project row that shows, and how many fit.
fn project_window(row: usize, rows: usize, height: usize) -> (usize, usize) {
    let fits = (height.saturating_sub(HEADER + 2) / LIST_ROW).max(1);
    ((row + 1).saturating_sub(fits), fits.min(rows))
}

/// The row of the project list at a place on the screen.
pub fn project_at(row: usize, rows: usize, height: usize, y: usize) -> Option<usize> {
    let (first, fits) = project_window(row, rows, height);
    y.checked_sub(LIST_TOP).map(|y| y / LIST_ROW).filter(|at| *at < fits).map(|at| first + at).filter(|at| *at < rows)
}

/// The computer's numbers, with as much about each graphics card as there's room for.
fn system(stats: &Stats, room: usize) -> Vec<String> {
    let percent = |busy: Option<u64>| busy.map_or("?".into(), |b| format!("{b}%"));
    let mut parts = Vec::new();
    parts.extend(stats.cpu.map(|c| format!("CPU {c}%")));
    let ours = stats.ours.map_or(String::new(), |b| {
        format!("bobs {}, all ", if b < 1 << 30 { format!("{}M", b >> 20) } else { format!("{}G", gigabytes(b)) })
    });
    parts.extend(stats.memory.map(|(used, total)| format!("RAM {ours}{}/{}G", gigabytes(used), total >> 30)));
    let gpus = &stats.gpus;
    let number = |i: usize| if gpus.len() > 1 { i.to_string() } else { String::new() };
    let memory = |(used, total): (u64, u64)| format!("{}/{}G", gigabytes(used), total >> 30);
    let each = gpus.iter().enumerate().map(|(i, g)| {
        let memory = g.memory.map_or(String::new(), |m| format!(" {}", memory(m)));
        format!("GPU{} {}{memory}", number(i), percent(g.busy))
    });
    let loads = gpus.iter().map(|g| percent(g.busy)).collect::<Vec<_>>().join(" ");
    let loads = (!gpus.is_empty()).then(|| format!("{} {loads}", if gpus.len() > 1 { "GPUs" } else { "GPU" }));
    let together = gpus.iter().filter_map(|g| g.memory).reduce(|a, b| (a.0 + b.0, a.1 + b.1)).map(|m| format!("VRAM {}", memory(m)));
    // The first that fits, or else the shortest.
    let ways = [each.collect(), loads.clone().into_iter().chain(together).collect(), loads.into_iter().collect::<Vec<_>>()];
    let fits = |way: &Vec<String>| text_width(&[&parts[..], &way[..]].concat().join("  ·  ")) <= room;
    let way = ways.iter().find(|w| fits(w)).unwrap_or(&ways[2]).clone();
    parts.extend(way);
    parts
}

/// How wide the list of projects is next to the guide, or None if they take turns.
fn beside(app: &App) -> Option<usize> {
    let body = Area { x: 0, y: 0, w: app.width, h: 0 };
    (!app.narrow()).then(|| left(app, body).w)
}

/// Whether a click there is meant for the guide.
pub fn is_guide(app: &App, x: usize) -> bool {
    beside(app).is_some_and(|w| x > w)
}

/// The list of projects, and next to it the chat with the guide. In a narrow window, whichever you're using.
fn guided(app: &mut App, s: &mut Screen, body: Area) {
    let talking = app.prompt.as_ref().is_some_and(|p| p.what == Typing::Guide);
    let at = match beside(app) {
        Some(w) => {
            projects(app, s, w);
            Area { x: w + 1, w: body.w - w - 1, ..body }
        }
        None if talking => body,
        None => return projects(app, s, s.width),
    };
    frame(s, at, talking);
    s.put(at.x + 2, at.y, at.right() - 1, " GUIDE ", Style::WHITE);
    let hint = "Tell me what you want to work on, in your own words. I'll suggest a project, who works on it and with which skills, and bobs \
                sets it up.\n\nSuch as: I want a small website for my garden. The texts are in ~/Documents/garden.\n\n\
                You can also have something changed: which agents work in a project, who leads, or what skills they use.";
    talk(app, s, at, EVERYONE, hint);
}

fn projects(app: &App, s: &mut Screen, w: usize) {
    let all = &app.overview.projects;
    let rows = app.project_rows();
    let (first, fits) = project_window(app.row, rows, s.height);
    for i in (first..rows).take(fits) {
        let (y, on) = (LIST_TOP + (i - first) * LIST_ROW, i == app.row);
        let strong = if on { Style::WHITE } else { Style::BRIGHT };
        let x = s.put(1, y, w, if on { "▶ " } else { "  " }, Style::ACCENT);
        let below = if let Some(p) = all.get(i) {
            let x = s.put(x, y, w, &format!("{} ", i + 1), Style::DIM);
            let x = s.put(x, y, w, &p.project.name, strong);
            let (badge, style) = project_badge(p);
            let x = s.put(x + 1, y, w, &badge, style);
            let ago = if p.last == 0 { "new".into() } else { format!("{} ago", duration(app.now.saturating_sub(p.last))) };
            // Next to the guide the list is narrower, so what doesn't fit is left out whole.
            if x + 2 + text_width(&ago) <= w {
                s.put(x + 2, y, w, &ago, Style::DIM);
            }
            p.project.folder.as_str()
        } else if let Some(folder) = app.offer().filter(|_| i == all.len()) {
            s.put(x, y, w, "+ Use this folder", strong);
            folder
        } else if i + 2 == rows {
            s.put(x, y, w, "+ Open an existing folder", strong);
            let long = "Choose a folder you already have. Nothing in it changes until you ask an agent for something.";
            if text_width(long) + 6 > w { "Choose a folder you already have." } else { long }
        } else {
            s.put(x, y, w, "+ Make a new folder", strong);
            "Start an empty project."
        };
        s.put(5, y + 1, w - 1, below, if on { Style::TEXT } else { Style::DIM });
    }
    let y = LIST_TOP + rows * LIST_ROW;
    if all.is_empty() && !app.overview.guide.on && y + 1 < s.height {
        s.put(3, y, w - 1, "No projects yet. A project is a folder that your agents work in, with its own chats and history.", Style::DIM);
    }
}

fn browser(app: &App, s: &mut Screen) {
    let Some(browser) = &app.browser else { return };
    let w = s.width - 1;
    s.put(3, HEADER + 1, w, "Which folder is the project?", Style::WHITE);
    // The end of a long path says more than its start.
    let mut path = printable(&browser.at.display().to_string()).replace('\n', " ");
    while text_width(&path) > w.saturating_sub(4) {
        path.remove(0);
    }
    s.put(3, HEADER + 2, w, &path, Style::ACCENT);
    let rows = browser.rows();
    let (first, fits) = window(browser.row, rows.len(), s.height);
    for (i, row) in rows.iter().enumerate().skip(first).take(fits) {
        let (y, on) = (PICK_TOP + i - first, i == browser.row);
        let x = s.put(1, y, w, if on { "▶ " } else { "  " }, Style::ACCENT);
        let strong = if on { Style::WHITE } else { Style::BRIGHT };
        match row {
            Row::Use => drop(s.put(x, y, w, "Use this folder", if on { Style::WHITE } else { Style::GOOD })),
            Row::Up => drop(s.put(x, y, w, "../", strong)),
            Row::Folder(name, git) => {
                let x = s.put(x, y, w, &format!("{}/", printable(name).replace('\n', " ")), strong);
                s.put(x + 2, y, w, if *git { "git" } else { "" }, Style::DIM);
            }
        }
    }
}

fn role_box(app: &App) -> Area {
    let (w, h) = (app.width.saturating_sub(4).min(74), 9);
    Area { x: (app.width - w) / 2, y: HEADER + (app.height.saturating_sub(HEADER + 1 + h)) / 3, w, h }
}

/// The row of the role box at a place on the screen.
pub fn role_at(app: &App, x: usize, y: usize) -> Option<usize> {
    let a = role_box(app);
    let row = y.checked_sub(a.y + 1)?;
    // An empty line comes before the priority.
    (x > a.x && x + 1 < a.right()).then_some(row).and_then(|r| match r {
        0..=3 => Some(r),
        5 => Some(4),
        _ => None,
    })
}

fn roles(app: &App, s: &mut Screen) {
    let Some(roles) = &app.roles else { return };
    let a = role_box(app);
    for y in a.y..a.y + a.h {
        s.put(a.x, y, a.right(), &" ".repeat(a.w), Style::TEXT);
    }
    frame(s, a, true);
    let end = a.right() - 2;
    s.put(a.x + 2, a.y, end, &format!(" ROLES // {} ", roles.card.to_uppercase()), Style::WHITE);
    let start = |s: &mut Screen, row: usize, y: usize| {
        let on = row == roles.row;
        (s.put(a.x + 2, y, end, if on { "▶ " } else { "  " }, Style::ACCENT), if on { Style::WHITE } else { Style::BRIGHT })
    };
    for (i, role) in Role::ALL.into_iter().enumerate() {
        let y = a.y + 1 + i;
        let (x, strong) = start(s, i, y);
        let x = if roles.seat.has(role) { s.put(x, y, end, "[✓] ", Style::GOOD) } else { s.put(x, y, end, "[ ] ", Style::DIM) };
        let x = s.put(x, y, end, &format!("{:<11}", role.name()), strong);
        let other = app.lead().filter(|l| role == Role::Lead && *l != roles.card);
        let about = other.map_or(role.about().into(), |l| format!("only one: this takes it from {l}"));
        s.put(x + 1, y, end, &about, Style::DIM);
    }
    let y = a.y + 6;
    let (x, strong) = start(s, Role::ALL.len(), y);
    let x = s.put(x, y, end, "Priority  ", strong);
    let x = s.put(x, y, end, &format!("◂ {} ▸", roles.seat.priority), Style::ACCENT);
    s.put(x + 2, y, end, "the lowest number gets the lead's work first", Style::DIM);
}

/// The first of the picker's rows that shows, and how many fit.
fn window(row: usize, rows: usize, height: usize) -> (usize, usize) {
    let fits = height.saturating_sub(PICK_TOP + 2).max(1);
    ((row + 1).saturating_sub(fits), fits.min(rows))
}

/// The picker's row at a place on the screen.
pub fn choice_at(row: usize, rows: usize, height: usize, y: usize) -> Option<usize> {
    let (first, fits) = window(row, rows, height);
    y.checked_sub(PICK_TOP).filter(|at| *at < fits).map(|at| first + at).filter(|at| *at < rows)
}

fn picker(app: &App, s: &mut Screen) {
    let Some(picker) = &app.picker else { return };
    let w = s.width - 1;
    let guide = app.project.is_none();
    s.put(3, HEADER + 1, w, if guide { "Who should help you set things up?" } else { "Who works in this project?" }, Style::WHITE);
    let looking = picker.found.is_none();
    let hint = match (looking, guide) {
        (true, _) => "Looking for agents and models on this computer...",
        (_, true) => "Enter picks one. You tell it what you want to work on, and it sets that up with you.",
        _ => "Enter adds one, or switches it on or off here.",
    };
    s.put(3, HEADER + 2, w, hint, if looking { Style::WARN } else { Style::DIM });
    let choices = app.choices();
    let row = picker.row.min(choices.len() - 1);
    let (first, fits) = window(row, choices.len(), s.height);
    for (i, choice) in choices.iter().enumerate().skip(first).take(fits) {
        let (y, on) = (PICK_TOP + i - first, i == row);
        let x = s.put(1, y, w, if on { "▶ " } else { "  " }, Style::ACCENT);
        let strong = if on { Style::WHITE } else { Style::BRIGHT };
        let (mark, name, about) = match choice {
            Choice::Address => ("    ", "Type or paste a server's address".to_string(), "or openrouter and a model".into()),
            Choice::New(Found::ClaudeCode) => ("[ ] ", "Claude Code".into(), "installed here, uses your own plan".into()),
            Choice::New(Found::Codex) => ("[ ] ", "Codex".into(), "installed here, uses your own plan".into()),
            Choice::New(Found::Antigravity) => ("[ ] ", "Antigravity".into(), "installed here, uses your own plan".into()),
            Choice::New(Found::Model { url, offered }) => ("[ ] ", offered.model.clone(), url.clone()),
            Choice::Card(name) => {
                let about = app.card(name).map_or(String::new(), |c| match &c.card.kind {
                    CardKind::ModelServer(m) => format!("{} at {}", m.model, m.url),
                    _ => c.card.runs_on(),
                });
                let about = app.seat(name).map_or(about.clone(), |s| format!("{about}  ·  {}", s.names()));
                (if app.is_off(name) { "[ ] " } else { "[✓] " }, name.clone(), about)
            }
        };
        let x = s.put(x, y, w, mark, if mark.contains('✓') { Style::GOOD } else { Style::DIM });
        let x = s.put(x, y, w, &format!("{name:<18}"), strong);
        s.put(x + 2, y, w, &about, Style::DIM);
    }
}

/// The models a card can have.
fn models(app: &App, s: &mut Screen) {
    let Some(swap) = &app.swap else { return };
    let Some(card) = app.card(&swap.card).map(|c| &c.card) else { return };
    let w = s.width - 1;
    let x = s.put(3, HEADER + 1, w, &format!("Which model should {} run on?", card.name), Style::WHITE);
    s.put(x + 2, HEADER + 1, w, &format!("Now: {}", card.runs_on()), Style::DIM);
    let hint = "Enter swaps it, in all projects. Its chats and roles stay.";
    let (hint, style) = if swap.offers.is_none() { ("Asking which models there are...", Style::WARN) } else { (hint, Style::DIM) };
    s.put(3, HEADER + 2, w, hint, style);
    let offers = swap.offers.as_deref().unwrap_or_default();
    let wide = offers.iter().map(|o| text_width(&o.name)).max().unwrap_or(0).min(40);
    let (first, fits) = window(swap.row, offers.len() + 1, s.height);
    for row in first..first + fits {
        let (y, on) = (PICK_TOP + row - first, row == swap.row);
        let x = s.put(1, y, w, if on { "▶ " } else { "  " }, Style::ACCENT);
        let strong = if on { Style::WHITE } else { Style::BRIGHT };
        let Some(offer) = offers.get(row) else {
            let server = matches!(card.kind, CardKind::ModelServer(_));
            s.put(x + 4, y, w, if server { "Type or paste a server's address" } else { "Type a model's name" }, strong);
            continue;
        };
        let now = current(&card.kind, offer);
        let x = s.put(x, y, w, if now { "[✓] " } else { "[ ] " }, if now { Style::GOOD } else { Style::DIM });
        s.put(x, y, w, &offer.name, strong);
        let id = offer.model.as_ref().filter(|m| **m != offer.name);
        let size = offer.context.map(|c| format!("{c} tokens of context"));
        let about = Some(&offer.about).filter(|a| !a.is_empty());
        let about: Vec<_> = [id, about, offer.url.as_ref(), size.as_ref()].into_iter().flatten().map(String::as_str).collect();
        s.put(x + wide.max(text_width(&offer.name)) + 2, y, w, &about.join("  ·  "), Style::DIM);
    }
}

fn project_badge(p: &ProjectState) -> (String, Style) {
    let jobs = p.jobs.iter().filter(|j| j.needs_you()).map(|j| format!("job {}", j.id));
    let waits: Vec<_> = p.blocked.iter().cloned().chain(jobs).collect();
    if !waits.is_empty() {
        return (format!("[NEEDS YOU: {}]", waits.join(", ")), Style::ASK);
    }
    if p.running.is_empty() {
        return ("[IDLE]".into(), Style::DIM);
    }
    let names: Vec<_> = p.running.iter().map(|r| r.agent.as_str()).collect();
    (format!("[WORKING: {}]", names.join(", ")), Style::GOOD)
}

/// Which cards show, and where each starts and how high it is.
fn places(app: &App, area: Area) -> Vec<(usize, usize, usize)> {
    let n = app.names().len();
    if n == 0 {
        return Vec::new();
    }
    let selected = app.names().iter().position(|n| *n == app.selected).unwrap_or(0);
    let shown = (area.h / 4).clamp(1, n);
    let first = selected.saturating_sub(shown / 2).min(n - shown);
    let mut heights = vec![4; shown];
    let mut spare = area.h.saturating_sub(4 * shown);
    // The selected card gets the most room, then the others share what's left.
    let own = spare.min(5);
    heights[selected - first] += own;
    spare -= own;
    let each = (spare / shown).min(5);
    heights.iter_mut().for_each(|h| *h += each);
    let mut y = area.y;
    let place = |(i, h): (usize, usize)| {
        y += h;
        (first + i, y - h, h)
    };
    heights.into_iter().enumerate().map(place).collect()
}

/// The card at a place on the screen.
pub fn card_at(app: &App, x: usize, y: usize) -> Option<String> {
    let area = left(app, Area { x: 0, y: HEADER, w: app.width, h: app.height.saturating_sub(HEADER + 1) });
    if x >= area.w || app.narrow() && app.reading {
        return None;
    }
    let (at, ..) = places(app, area).into_iter().find(|(_, top, h)| (*top..top + h).contains(&y))?;
    app.names().get(at).cloned()
}

fn cards(app: &App, s: &mut Screen, area: Area) {
    let names = app.names();
    for (i, y, h) in places(app, area) {
        card(app, s, Area { y, h, ..area }, i + 1, &names[i]);
    }
}

/// How a chat is doing.
fn badge(app: &App, name: &str) -> (String, Style) {
    let pulse = if app.now / 1000 % 2 == 0 { "●" } else { "○" };
    if app.is_off(name) {
        return ("[OFF]".into(), Style::DIM);
    }
    if app.model.live(name).next().is_some() {
        return (format!("[{pulse} RUNNING]"), Style::GOOD);
    }
    if app.state().is_some_and(|p| p.blocked.iter().any(|b| b == name)) {
        return ("[NEEDS YOU]".into(), Style::ASK);
    }
    if name == EVERYONE {
        return ("[BROADCAST]".into(), Style::AGENT);
    }
    match app.model.agent(name).and_then(|a| a.last) {
        Some(EndState::Error) => ("[ERROR]".into(), Style::BAD),
        _ => ("[IDLE]".into(), Style::DIM),
    }
}

fn frame(s: &mut Screen, a: Area, selected: bool) {
    let ([tl, tr, bl, br, h, v], style) = if selected {
        (["╔", "╗", "╚", "╝", "═", "║"], Style::ACCENT)
    } else {
        (["┌", "┐", "└", "┘", "─", "│"], Style::LINE)
    };
    let bar = h.repeat(a.w.saturating_sub(2));
    s.put(a.x, a.y, a.right(), &format!("{tl}{bar}{tr}"), style);
    s.put(a.x, a.y + a.h - 1, a.right(), &format!("{bl}{bar}{br}"), style);
    for y in a.y + 1..a.y + a.h - 1 {
        s.put(a.x, y, a.right(), v, style);
        s.put(a.right() - 1, y, a.right(), v, style);
    }
}

fn describe(live: &Live) -> String {
    match &live.action {
        Action::Waiting => "waiting for the model".into(),
        Action::Thinking => "thinking".into(),
        Action::Writing => "writing".into(),
        Action::Tool(what) => what.clone(),
    }
}

fn card(app: &App, s: &mut Screen, a: Area, number: usize, name: &str) {
    let selected = name == app.selected;
    frame(s, a, selected);
    let end = a.right() - 1;
    let (badge, style) = badge(app, name);
    let mut x = s.put(a.x + 2, a.y, end, if selected { " ▶ " } else { " " }, Style::ACCENT);
    x = s.put(x, a.y, end, &format!("{number} "), Style::DIM);
    x = s.put(x, a.y, end, &name.to_uppercase(), if selected { Style::WHITE } else { Style::BRIGHT });
    x = s.put(x, a.y, end, &format!(" {badge} "), style);
    if let Some(n) = app.unread.get(name) {
        x = s.put(x, a.y, end, &format!("✉ {n} new "), Style::WARN);
    }
    let messages = app.model.chat(name);
    let since = app.model.live(name).map(|(_, l)| l.since).min();
    let right = match (since, messages.last()) {
        (Some(since), _) => format!(" {} ", duration(app.now.saturating_sub(since))),
        (None, Some(m)) => format!(" {} ago ", duration(app.now.saturating_sub(m.time))),
        _ => String::new(),
    };
    if x + right.len() + 1 < end {
        s.put(end - 1 - right.len(), a.y, end, &right, Style::DIM);
    }

    let room = a.w.saturating_sub(4);
    let mut lines: Vec<Line> = Vec::new();
    let mut first: Vec<Line> = app
        .model
        .live(name)
        .map(|(who, l)| vec![(Style::BRIGHT, clip(&if name == EVERYONE { format!("{who}: {}", describe(l)) } else { describe(l) }, room))])
        .collect();
    if first.is_empty() {
        let last = messages.iter().rev().find(|m| !m.is_pass() && matches!(m.from, From::Agent | From::Problem));
        let text = last.map_or("ready".into(), |m| {
            let text = m.text.lines().find(|l| !l.trim().is_empty()).unwrap_or_default().replace("**", "");
            if name == EVERYONE { format!("{}: {text}", m.who) } else { text }
        });
        first.extend(layout(&text, room, Style::BRIGHT).into_iter().take(2));
    }
    lines.append(&mut first);
    let mut fact = |label: &str, text: &str, style: Style| lines.push(vec![(Style::DIM, label.into()), (style, clip(text, room - 6))]);
    if name == EVERYONE {
        fact("LEAD  ", app.lead().unwrap_or("none, so nobody does what you ask here: e on a card"), Style::TEXT);
    } else if let Some(c) = app.card(name) {
        if c.up == Some(false) {
            fact("MODEL ", "its server isn't answering", Style::BAD);
        } else {
            fact("MODEL ", &c.card.runs_on(), Style::TEXT);
        }
        // On a line of its own, because behind a long name it would be cut off.
        if let CardKind::OpenRouter(s) = &c.card.kind
            && s.data != Data::KeepNothing
        {
            fact("DATA  ", s.data.about().trim_matches([' ', '(', ')']), Style::WARN);
        }
        if let Some(seat) = app.seat(name) {
            fact("ROLE  ", &format!("{}  ·  priority {}", seat.names(), seat.priority), Style::TEXT);
        }
        let place = match c.card.kind {
            CardKind::ModelServer(_) => "in the sandbox",
            CardKind::ClaudeCode(_) => "your plan, with your permissions",
            CardKind::Codex(_) => "your plan, in Codex's sandbox",
            CardKind::Antigravity(_) => "your plan, in its own sandbox",
            CardKind::OpenRouter(_) => "your credits, in the sandbox",
            CardKind::Acp(_) => "the way you set it up, not in the sandbox",
        };
        fact("RUNS  ", place, Style::TEXT);
        let spare = a.h.saturating_sub(2 + lines.len() + 1);
        if let Some(agent) = app.model.agent(name).filter(|_| spare > 0) {
            let tools: Vec<_> = agent.output.iter().rev().filter(|(k, _)| *k == Kind::Tool).take(spare).collect();
            if !tools.is_empty() {
                lines.push(vec![(Style::DIM, "·· recent activity ··".into())]);
                lines.extend(tools.iter().rev().map(|(_, t)| vec![(Style::DIM, clip(t, room))]));
            }
        }
    }
    for (i, line) in lines.iter().take(a.h - 2).enumerate() {
        s.spans(a.x + 2, a.y + 1 + i, a.right() - 2, line);
    }
}

fn right(app: &mut App, s: &mut Screen, area: Area) {
    let window = if app.activity && area.h >= 12 { (area.h * 45 / 100).max(6) } else { 0 };
    chat(app, s, Area { h: area.h - window, ..area });
    if window > 0 {
        activity(app, s, Area { y: area.y + area.h - window, h: window, ..area });
    }
}

fn chat(app: &mut App, s: &mut Screen, a: Area) {
    frame(s, a, false);
    let (name, end) = (app.selected.clone(), a.right() - 1);
    s.put(a.x + 2, a.y, end, &format!(" CHAT // {} ", name.to_uppercase()), Style::WHITE);
    let (badge, style) = badge(app, &name);
    s.put(end.saturating_sub(badge.chars().count() + 3), a.y, end, &format!(" {badge} "), style);
    let hint = if name == EVERYONE {
        "Everyone answers here at the same time. The lead does the work you ask for. Press Enter to write."
    } else {
        "No messages yet. Press Enter to write one."
    };
    talk(app, s, a, &name, hint);
}

/// What was said in a chat, and what's going on in it now. `hint` is for an empty one.
fn talk(app: &mut App, s: &mut Screen, a: Area, name: &str, hint: &str) {
    let w = a.w.saturating_sub(4);
    let messages: Vec<_> = app.model.chat(name).iter().filter(|m| !m.is_pass()).map(|m| m.lines(w)).collect();
    // An empty line after each message, and what's going on now at the end.
    let mut tail: Vec<Line> = Vec::new();
    for (who, live) in app.model.live(name) {
        let time = duration(app.now.saturating_sub(live.action_since));
        let text = clip(&format!("{}: {}", capital(who), describe(live)), w.saturating_sub(time.len() + 4));
        tail.push(vec![(Style::GOOD, "● ".into()), (Style::DIM, format!("{text}  {time}"))]);
    }
    if messages.is_empty() && tail.is_empty() {
        tail.extend(layout(hint, w, Style::DIM));
    }
    scrolled(s, a, &messages, &tail, &mut app.scroll);
}

/// Messages in a frame, with an empty line after each, and what's going on now at the end.
fn scrolled(s: &mut Screen, a: Area, messages: &[Rc<Vec<Line>>], tail: &[Line], scroll: &mut Scroll) {
    let (end, page) = (a.right() - 1, a.h - 2);
    let total = messages.iter().map(|m| m.len() + 1).sum::<usize>() + tail.len();
    let total = if tail.is_empty() { total.saturating_sub(1) } else { total };
    let max = total.saturating_sub(page);
    (scroll.max, scroll.page) = (max, page);
    let top = scroll.top.unwrap_or(max).min(max);

    let blank = Line::new();
    let mut at = 0;
    let mut show = |line: &Line| {
        if (top..top + page).contains(&at) {
            s.spans(a.x + 2, a.y + 1 + at - top, a.right() - 2, line);
        }
        at += 1;
    };
    for m in messages {
        m.iter().for_each(&mut show);
        show(&blank);
    }
    tail.iter().for_each(&mut show);
    if max > 0 {
        let (text, style) = if scroll.top.is_some() {
            (format!(" ▲ {}% ▼  End follows live ", (top * 100).checked_div(max).unwrap_or(0)), Style::FLASH)
        } else {
            (" ▼ LIVE ".into(), Style::GOOD)
        };
        s.put(end.saturating_sub(text_width(&text) + 2), a.y + a.h - 1, end, &text, style);
    }
}

/// One row for each card, then the live output of the selected one.
fn activity(app: &App, s: &mut Screen, a: Area) {
    frame(s, a, false);
    let end = a.right() - 2;
    s.put(a.x + 2, a.y, end, " ACTIVITY ", Style::WHITE);
    let most = (a.h - 2).saturating_sub(3).max(1);
    let mut y = a.y + 1;
    for c in app.overview.cards.iter().take(most) {
        let name = &c.card.name;
        let chosen = *name == app.selected;
        let agent = app.model.agent(name);
        let mut x = s.put(a.x + 1, y, end, if chosen { "▶" } else { " " }, Style::ACCENT);
        x = s.put(x, y, end, &format!("{:<9} ", clip(name, 9)), if chosen { Style::WHITE } else { Style::BRIGHT });
        // In its own chat first, because that's where it does its work.
        match agent.and_then(|a| a.runs.iter().min_by_key(|r| r.everyone)) {
            None => drop(s.put(x, y, end, if app.is_off(name) { "off" } else { "idle" }, Style::DIM)),
            Some(live) => {
                let changes = app.state().is_some_and(|p| p.running.iter().any(|r| r.run == live.run && r.changes));
                let speed = agent.and_then(|a| a.speed).map_or(String::new(), |t| format!("{t} tok/s  "));
                let facts = format!(
                    "  {speed}{}  {}  {}",
                    live.job.map_or(if live.everyone { "everyone" } else { "own chat" }.to_string(), |job| format!("job {job}")),
                    if changes { "can change" } else { "looks only" },
                    duration(app.now.saturating_sub(live.action_since))
                );
                let room = end.saturating_sub(x + text_width(&facts) + 2);
                x = s.put(x, y, end, "● ", Style::GOOD);
                s.put(x, y, end, &clip(&describe(live), room), Style::TEXT);
                s.put(end - text_width(&facts).min(end - x), y, end, &facts, Style::DIM);
            }
        }
        y += 1;
    }
    // With Everyone selected, follow whoever is working, or was.
    let working = app.model.live(EVERYONE).next().map(|(who, _)| who);
    let follow = if app.selected == EVERYONE { working.or(app.model.latest()) } else { Some(app.selected.as_str()) };
    let Some(name) = follow else { return };
    let title = format!("─ {} live ", capital(name));
    s.put(a.x + 1, y, end + 1, &format!("{title}{}", "─".repeat(a.w)), Style::LINE);
    y += 1;
    let (room, width) = ((a.y + a.h - 1).saturating_sub(y), a.w.saturating_sub(4));
    let mut lines: Vec<Line> = Vec::new();
    for (kind, text) in app.model.agent(name).iter().flat_map(|a| a.output.iter().rev()) {
        if lines.len() >= room {
            break;
        }
        let style = match kind {
            Kind::Tool => Style::ACCENT,
            Kind::Output => Style::CODE,
            Kind::Text => Style::TEXT,
            Kind::Thinking => Style::DIM,
            Kind::Note => Style::HELP,
        };
        // Long lines wrap, so build each one's rows and take them from the last.
        let mut rows: Vec<Line> = Vec::new();
        let (mut row, mut used) = (String::new(), 0);
        for ch in text.chars() {
            let w = crate::screen::width(ch);
            if used + w > width {
                rows.push(vec![(style, std::mem::take(&mut row))]);
                used = 0;
            }
            row.push(ch);
            used += w;
        }
        rows.push(vec![(style, row)]);
        lines.extend(rows.into_iter().rev());
    }
    lines.truncate(room);
    for (i, line) in lines.iter().rev().enumerate() {
        s.spans(a.x + 2, y + i, a.right() - 2, line);
    }
}

fn bottom(app: &App, s: &mut Screen) {
    let (y, w) = (s.height - 1, s.width);
    if let Some(c) = &app.confirm {
        let x = s.put(1, y, w, &clip(&c.question, w.saturating_sub(24)), Style::WARN);
        s.put(x + 2, y, w, "y yes   any other key no", Style::BRIGHT);
        return;
    }
    if let Some(p) = &app.prompt {
        // What went wrong has to show while you're still typing.
        if let Some((text, good)) = app.flash() {
            let text = format!(" {} ", clip(text, w.saturating_sub(3)));
            s.put(0, y - 1, w, &format!("{text:<w$}"), if good { Style::FLASH } else { Style::WARN });
        }
        let label = match p.what {
            Typing::Message => format!(" ▸ {} ❯ ", app.selected),
            Typing::Guide => " ▸ guide ❯ ".into(),
            Typing::NewProject => " folder for the new project ❯ ".into(),
            Typing::ExistingProject => " folder to add ❯ ".into(),
            Typing::Card => " server address (Ctrl+V pastes), or openrouter MODEL ❯ ".into(),
            Typing::Job => " what's the job? ❯ ".into(),
            Typing::Answer(job) => format!(" ▸ job {job} ❯ "),
            Typing::Note => " note ❯ ".into(),
            Typing::Skills => " folder or git address with skills ❯ ".into(),
            Typing::Model
                if app.swap.as_ref().and_then(|s| app.card(&s.card)).is_some_and(|c| !matches!(c.card.kind, CardKind::ModelServer(_))) =>
            {
                " model's name ❯ ".into()
            }
            Typing::Model => " server address (Ctrl+V pastes) ❯ ".into(),
            Typing::Context | Typing::ModelContext => " add its context size in tokens ❯ ".into(),
        };
        let x = s.put(0, y, w, &label, Style::ACCENT);
        // Keep the cursor in sight: start late enough that everything up to it fits.
        let shown: Vec<char> = p.text.iter().map(|c| if *c == '\n' { '⏎' } else { *c }).collect();
        let (room, mut from, mut used) = (w.saturating_sub(x + 1), p.cursor, 0);
        while from > 0 && used + crate::screen::width(shown[from - 1]) < room {
            from -= 1;
            used += crate::screen::width(shown[from]);
        }
        let before: String = shown[from..p.cursor].iter().collect();
        let x = s.put(x, y, w, &before, Style::WHITE);
        let under = shown.get(p.cursor).copied().unwrap_or(' ');
        let x = s.put(x, y, w, &under.to_string(), Style::CURSOR);
        let after: String = shown.iter().skip(p.cursor + 1).collect();
        let x = s.put(x, y, w, &after, Style::WHITE);
        if p.what == Typing::Guide && p.text.is_empty() {
            let mut x = x + 1;
            for hint in ["what do you want to work on?", "↑↓ your projects", "Esc keys"] {
                if x + text_width(hint) > w {
                    break;
                }
                x = s.put(x, y, w, hint, Style::HELP) + 3;
            }
        }
        return;
    }
    if let Some((text, good)) = app.flash() {
        s.put(0, y, w, &format!(" {} ", clip(text, w.saturating_sub(3))), if good { Style::FLASH } else { Style::WARN });
        return;
    }
    let keys: &[(&str, &str)] = if let Some(skills) = &app.skills {
        match (&skills.open, &skills.offers) {
            (Some(open), _) if open.skill.waiting.is_some() => {
                &[("y", "share it"), ("n", "throw it away"), ("↑↓ PgUp/Dn", "scroll"), ("Esc", "decide later")]
            }
            (Some(_), _) => &[("↑↓ PgUp/Dn", "scroll"), ("Esc", "back")],
            (None, Some(_)) => &[("↑↓", "select"), ("⏎", "read it"), ("Esc", "back")],
            _ if app.project.is_some() => &[
                ("↑↓", "select"),
                ("Space", "on/off here"),
                ("a", "all on/off"),
                ("⏎", "read or add"),
                ("r", "remove everywhere"),
                ("Esc", if skills.starting { "done" } else { "back" }),
                ("q", "quit"),
            ],
            _ => &[("↑↓", "select"), ("⏎", "read or add"), ("r", "remove"), ("Esc", "back"), ("q", "quit")],
        }
    } else if let Some(jobs) = &app.jobs {
        if jobs.open.is_some() {
            &[("↑↓", "step"), ("PgUp/Dn", "scroll"), ("End", "follow"), ("⏎", "answer"), ("x", "stop"), ("r", "go on"), ("Esc", "back")]
        } else {
            &[("↑↓", "select"), ("⏎", "open"), ("n", "new job"), ("x", "stop"), ("r", "go on"), ("Esc", "back"), ("q", "quit")]
        }
    } else if let Some(notes) = &app.notes {
        &[
            ("↑↓", "select"),
            ("⏎", "change"),
            ("n", "new"),
            ("p", "pin"),
            ("r", "retire or bring back"),
            ("u", if notes.retired { "hide retired" } else { "show retired" }),
            ("Esc", "back"),
        ]
    } else if app.browser.is_some() {
        &[("↑↓", "select"), ("⏎", "open"), ("←", "up"), ("a-z", "jump"), ("/", "type or paste a path"), ("Esc", "back")]
    } else if app.roles.is_some() {
        &[("↑↓", "select"), ("Space", "tick"), ("←→ 0-9", "priority"), ("⏎", "save"), ("Esc", "cancel")]
    } else if app.picker.is_some() && app.project.is_none() {
        &[("↑↓", "select"), ("⏎", "pick one"), ("r", "look again"), ("Esc", "back"), ("q", "quit")]
    } else if app.picker.is_some() {
        &[("↑↓", "select"), ("⏎", "add or switch on/off"), ("r", "look again"), ("Esc", "done"), ("q", "quit")]
    } else if app.swap.is_some() {
        &[("↑↓", "select"), ("⏎", "swap to it"), ("r", "ask again"), ("Esc", "back"), ("q", "quit")]
    } else if app.project.is_none() && app.overview.guide.on {
        &[
            ("↑↓", "select"),
            ("⏎", "open"),
            ("t", "tell the guide"),
            ("g", "guide off"),
            ("q", "quit"),
            ("x", "stop it"),
            ("c", "clear"),
            ("a", "open a folder"),
            ("n", "new folder"),
            ("s", "skills"),
            ("r", "remove from list"),
        ]
    } else if app.project.is_none() {
        &[
            ("↑↓", "select"),
            ("⏎", "open"),
            ("a", "open a folder"),
            ("n", "new folder"),
            ("s", "skills"),
            ("r", "remove from list"),
            ("q", "quit"),
            ("g", "guide on"),
        ]
    } else if app.narrow() {
        &[
            ("↑↓", "select"),
            ("⏎", "write"),
            ("v", "chat"),
            ("p", "activity"),
            ("e", "roles"),
            ("w", "model"),
            ("j", "jobs"),
            ("m", "memory"),
            ("s", "skills"),
            ("x", "stop"),
            ("a", "add"),
            ("Esc", "back"),
            ("q", "quit"),
        ]
    } else {
        &[
            ("↑↓", "select"),
            ("⏎", "write"),
            ("PgUp/Dn", "scroll"),
            ("p", "activity"),
            ("x", "stop"),
            ("c", "clear"),
            ("a", "add"),
            ("e", "roles"),
            ("w", "model"),
            ("j", "jobs"),
            ("m", "memory"),
            ("s", "skills"),
            ("o", "on/off"),
            ("r", "remove"),
            ("Esc", "back"),
            ("q", "quit"),
        ]
    };
    let mut x = 1;
    for (key, what) in keys {
        // One that doesn't fit is left out, rather than cut in half.
        if x + text_width(key) + 1 + text_width(what) > w {
            break;
        }
        x = s.put(x, y, w, key, Style::BRIGHT);
        x = s.put(x + 1, y, w, what, Style::HELP) + 2;
    }
}

#[cfg(test)]
mod tests;
