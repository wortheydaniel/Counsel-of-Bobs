//! The add-a-card screen and removing cards from the board.
//!
//! Walks through program discovery, model choice, name and role, then saves via `Settings::add_agent`.
//! Removing checks refusals first, edits `settings.json` when present, and moves status files into `removed/`.

use super::view::{Area, capitalized, frame, keep_visible, piece};
use super::{App, Event, FLASH, clean_paste, data};
use crate::agents::{self, Agent};
use crate::clock::now;
use crate::harness::{self, Choice, Choices};
use crate::paths::{desk, places};
use crate::settings::{NewAgent, Settings};
use crate::ui::keys::Key;
use crate::ui::screen::{Screen, Style, clip, text_width};
use crate::ui::wrap::{clean, wrap};
use std::thread;

/// The four steps of the add-a-card flow.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum AddStep {
    #[default]
    Program,
    Model,
    Name,
    Role,
}

/// A harness or Hermes profile discovered on this computer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Found {
    label: String,
    harness: String,
    /// Hermes profile name; empty for the default profile and other harnesses.
    profile: String,
    /// ACP command line; empty for built-in harnesses.
    command: Vec<String>,
    default_name: String,
    /// Short status shown beside the row (for example, which agent already uses it).
    note: String,
    /// Non-empty when the row can't be picked yet, shown as a flash message on Enter.
    hint: String,
    used: bool,
}

impl Found {
    fn new(label: impl Into<String>, harness: &str, profile: String, command: Vec<String>, default_name: String) -> Self {
        Found {
            label: label.into(),
            harness: harness.into(),
            profile,
            command,
            default_name,
            note: String::new(),
            hint: String::new(),
            used: false,
        }
    }

    fn proto_agent(&self) -> Agent {
        let entry = NewAgent {
            name: "candidate".into(),
            harness: self.harness.clone(),
            profile: self.profile.clone(),
            command: self.command.clone(),
            ..Default::default()
        };
        Agent::from(&entry.to_value()).expect("valid proto agent")
    }
}

/// A harness the picker knows how to look for on this computer.
struct Known {
    bin: &'static str,
    /// Program to check when `bin` is missing, so we can show a disabled row with `hint`.
    fallback: &'static str,
    hint: &'static str,
    label: &'static str,
    harness: &'static str,
    command: &'static [&'static str],
    default_name: &'static str,
}

const CODEX_HINT: &str = "Codex needs its adapter first: npm install -g @agentclientprotocol/codex-acp";
const KNOWN: &[Known] = &[
    Known { bin: "claude", fallback: "", hint: "", label: "Claude Code", harness: "claude", command: &[], default_name: "claude" },
    Known { bin: "agy", fallback: "", hint: "", label: "Antigravity", harness: "agy", command: &[], default_name: "antigravity" },
    Known { bin: "hermes", fallback: "", hint: "", label: "Hermes", harness: "hermes", command: &[], default_name: "hermes" },
    Known {
        bin: "codex-acp",
        fallback: "codex",
        hint: CODEX_HINT,
        label: "Codex",
        harness: "acp",
        command: &["codex-acp"],
        default_name: "codex",
    },
    Known {
        bin: "opencode",
        fallback: "",
        hint: "",
        label: "OpenCode",
        harness: "acp",
        command: &["opencode", "acp"],
        default_name: "opencode",
    },
];

/// Lists installed harnesses (expanding Hermes into sorted profiles plus its default when configured) and marks entries already in use.
fn discover(home: &std::path::Path, find: impl Fn(&str) -> bool, existing: &[Agent]) -> Vec<Found> {
    let mut out = Vec::new();
    let tag = |mut f: Found| {
        let proto = f.proto_agent();
        let users: Vec<String> =
            existing.iter().filter(|a| a.harness == proto.harness && a.command == proto.command).map(Agent::title).collect();
        f.used = !users.is_empty();
        f.note = if f.used { format!("used by {}", users.join(", ")) } else { "installed here".into() };
        f
    };
    for k in KNOWN {
        if k.harness == "hermes" {
            if !find(k.bin) {
                continue;
            }
            let mut profiles: Vec<String> = std::fs::read_dir(home.join(".hermes/profiles"))
                .into_iter()
                .flatten()
                .flatten()
                .filter(|e| e.path().is_dir())
                .filter_map(|e| e.file_name().to_str().filter(|n| !n.starts_with('.')).map(str::to_string))
                .collect();
            profiles.sort();
            for p in profiles {
                out.push(tag(Found::new(format!("Hermes ({p})"), "hermes", p.clone(), Vec::new(), sanitize_name(&p, "hermes"))));
            }
            if home.join(".hermes/config.yaml").is_file() {
                out.push(tag(Found::new("Hermes, its own default profile", "hermes", String::new(), Vec::new(), "hermes".into())));
            }
        } else if find(k.bin) {
            out.push(tag(Found::new(
                k.label,
                k.harness,
                String::new(),
                k.command.iter().map(|s| (*s).to_string()).collect(),
                k.default_name.into(),
            )));
        } else if !k.fallback.is_empty() && find(k.fallback) {
            let mut f =
                Found::new(k.label, k.harness, String::new(), k.command.iter().map(|s| (*s).to_string()).collect(), k.default_name.into());
            (f.note, f.hint) = ("needs adapter".into(), k.hint.into());
            out.push(f);
        }
    }
    out
}

/// Splits a custom ACP command like a shell (single/double quotes and backslash escapes). Errors on empty input or unfinished quotes.
fn split_command(input: &str) -> Result<Vec<String>, String> {
    let (mut args, mut cur, mut quote, mut chars) = (Vec::new(), String::new(), None, input.chars());
    while let Some(c) = chars.next() {
        match (quote, c) {
            (None, c) if c.is_whitespace() => {
                if !cur.is_empty() {
                    args.push(std::mem::take(&mut cur));
                }
            }
            (None, '\'' | '"') => quote = Some(c),
            (Some(q), c) if c == q => quote = None,
            (Some('\''), c) => cur.push(c),
            (_, '\\') => cur.push(chars.next().ok_or("unfinished \\ in command")?),
            (_, c) => cur.push(c),
        }
    }
    if quote.is_some() {
        return Err("unfinished quote in command".into());
    }
    if !cur.is_empty() {
        args.push(cur);
    }
    if args.is_empty() { Err("Type a command first.".into()) } else { Ok(args) }
}

/// Lowercase letters, digits and single dashes, capped at 40 chars to match `desk::name()`.
fn sanitize_name(raw: &str, fallback: &str) -> String {
    let mut out = String::new();
    for c in raw.to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    let out = out.trim_end_matches('-');
    if out.is_empty() { fallback.into() } else { out.chars().take(40).collect() }
}

/// Strips `custom:<provider>:` and directory prefixes so a model id makes a short default agent name.
fn short_model_name(model: &str) -> String {
    let m = model.strip_prefix("custom:").and_then(|rest| rest.split_once(':')).map_or(model, |(_, rest)| rest);
    sanitize_name(m.rsplit('/').next().unwrap_or(m), "")
}

/// First unused, non-reserved agent name starting from `base` (adding `-2`, `-3`, ... as needed).
fn free_name(base: &str, existing: &[Agent]) -> String {
    let base = sanitize_name(base, "agent");
    let ok = |cand: &str| agents::check_name(cand).is_ok() && existing.iter().all(|a| a.name != cand);
    if ok(&base) {
        return base;
    }
    for n in 2.. {
        let suffix = format!("-{n}");
        let cand = format!("{}{suffix}", base.chars().take(40usize.saturating_sub(suffix.len())).collect::<String>().trim_end_matches('-'));
        if ok(&cand) {
            return cand;
        }
    }
    base
}

/// Moves `<name>.txt` and `<name>.model` into `dashboard/status/removed/` (overwriting any older copy). Chats and jobs stay put.
fn move_status_files(root: &std::path::Path, name: &str) -> std::io::Result<()> {
    let status = root.join("dashboard/status");
    for ext in ["txt", "model"] {
        let src = status.join(format!("{name}.{ext}"));
        if src.is_file() {
            std::fs::create_dir_all(status.join("removed"))?;
            std::fs::rename(&src, status.join("removed").join(format!("{name}.{ext}")))?;
        }
    }
    Ok(())
}

/// UI state for the add-a-card pane.
#[derive(Default)]
pub(super) struct AddUi {
    pub(super) step: AddStep,
    pub(super) finding: bool,
    pub(super) found: Vec<Found>,
    pub(super) sel: usize,
    scroll: usize,
    pub(super) typing_cmd: bool,
    cmd_input: String,
    cmd_error: Option<String>,
    picked: Option<Found>,
    /// Bumped on every open, pick or back so late background answers are ignored.
    seq: u64,
    asking: bool,
    choices: Option<Result<Choices, String>>,
    /// True when the harness returned no models, so Esc on the name step goes back to Program.
    skipped_model: bool,
    filter: String,
    model_sel: usize,
    model_scroll: usize,
    model: String,
    name_input: String,
    name_error: Option<String>,
    role_input: String,
    /// Clickable rows recorded while drawing: `(screen_row, x_from, x_to, item_index)`.
    pub(super) row_hits: Vec<(usize, usize, usize, usize)>,
}

impl AddUi {
    /// Prepends an empty-value "what <harness> uses" choice ahead of the reported models.
    fn model_choices(&self) -> (Vec<Choice>, Option<String>) {
        let Some(picked) = &self.picked else { return (Vec::new(), None) };
        let h = picked.proto_agent().harness;
        match &self.choices {
            Some(Ok(c)) => {
                let first = c.default_model.as_deref().map_or_else(|| format!("what {h} uses"), |m| format!("what {h} uses ({m})"));
                (std::iter::once(Choice { value: String::new(), name: first }).chain(c.models.clone()).collect(), None)
            }
            Some(Err(e)) => (Vec::new(), Some(e.clone())),
            None => (Vec::new(), None),
        }
    }

    fn filtered_models(&self) -> Vec<Choice> {
        let (all, _) = self.model_choices();
        let needle = self.filter.trim().to_lowercase();
        if needle.is_empty() {
            all
        } else {
            all.into_iter().filter(|c| c.value.to_lowercase().contains(&needle) || c.name.to_lowercase().contains(&needle)).collect()
        }
    }
}

impl App {
    /// Closes the settings screen, reloads `settings.json`, and scans installed harnesses on a background thread.
    pub(super) fn toggle_add(&mut self) {
        self.show_add = !self.show_add;
        if !self.show_add {
            return;
        }
        self.show_settings = false;
        self.settings.open_row = None;
        self.settings.cache.clear();
        self.settings.asking = None;
        let root = self.settings.root().to_path_buf();
        if root.join("settings.json").is_file()
            && let Ok(s) = Settings::read(&root)
        {
            self.settings.settings = Some(s);
        }
        self.add = AddUi { finding: true, seq: self.add.seq + 1, ..AddUi::default() };
        if let Some(tell) = self.settings.tell.clone() {
            let existing = self.settings.current().agents.clone();
            let home = places().home.clone();
            thread::spawn(move || {
                let _ = tell.send(Event::Found(discover(&home, |n| harness::program::find(n).is_ok(), &existing)));
            });
        }
    }

    /// The final row opens the custom ACP command prompt; disabled rows only show their hint.
    fn pick_program(&mut self, idx: usize) {
        if self.add.finding {
            return;
        }
        if idx == self.add.found.len() {
            self.add.typing_cmd = true;
            self.add.cmd_error = None;
            return;
        }
        let Some(picked) = self.add.found.get(idx).cloned() else { return };
        if !picked.hint.is_empty() {
            self.say(picked.hint, FLASH);
            return;
        }
        self.start_add_model(picked);
    }

    fn submit_custom_command(&mut self) {
        let parts = match split_command(&self.add.cmd_input) {
            Ok(p) => p,
            Err(e) => {
                self.add.cmd_error = Some(e);
                return;
            }
        };
        // Check paths directly because PATH lookup only searches bare executable names.
        let found = if parts[0].contains('/') { places().named(&parts[0]).is_file() } else { harness::program::find(&parts[0]).is_ok() };
        if !found {
            self.add.cmd_error = Some(format!("{} isn't installed, or isn't in PATH", parts[0]));
            return;
        }
        let base = parts[0].rsplit('/').next().unwrap_or(&parts[0]).to_string();
        let picked = Found {
            label: base.clone(),
            harness: "acp".into(),
            profile: String::new(),
            command: parts,
            default_name: sanitize_name(&base, "agent"),
            note: String::new(),
            hint: String::new(),
            used: false,
        };
        self.add.typing_cmd = false;
        self.add.cmd_error = None;
        self.start_add_model(picked);
    }

    /// Moves to the model step and asks the harness for its models off the UI thread.
    fn start_add_model(&mut self, picked: Found) {
        self.add.seq += 1;
        let seq = self.add.seq;
        let proto = picked.proto_agent();
        self.add.picked = Some(picked);
        self.add.step = AddStep::Model;
        self.add.asking = true;
        self.add.choices = None;
        self.add.skipped_model = false;
        self.add.filter.clear();
        self.add.model_sel = 0;
        self.add.model_scroll = 0;
        self.add.model.clear();
        if let Some(tell) = self.settings.tell.clone() {
            thread::spawn(move || {
                let _ = tell.send(Event::AddChoices(seq, harness::choices(&proto)));
            });
        }
    }

    /// Applies an async model lookup, skipping stale replies and bypassing the model step if the list is empty.
    pub(super) fn got_add_choices(&mut self, seq: u64, result: Result<Choices, String>) {
        if seq != self.add.seq || !self.show_add || self.add.step != AddStep::Model {
            return;
        }
        self.add.asking = false;
        if let Ok(c) = &result
            && c.models.is_empty()
        {
            self.add.skipped_model = true;
            self.add.choices = Some(result);
            self.enter_name_step(String::new());
            return;
        }
        self.add.choices = Some(result);
    }

    /// Reusing an existing Hermes profile defaults the agent name to the model rather than repeating the profile name.
    fn enter_name_step(&mut self, model: String) {
        let base = match &self.add.picked {
            Some(p) if p.harness == "hermes" && p.used => {
                let m = short_model_name(&model);
                if m.is_empty() { p.default_name.clone() } else { m }
            }
            Some(p) => p.default_name.clone(),
            None => "agent".into(),
        };
        self.add.model = model;
        self.add.name_input = free_name(&base, &self.settings.current().agents);
        self.add.name_error = None;
        self.add.step = AddStep::Name;
    }

    fn save_new_agent(&mut self) {
        let Some(picked) = self.add.picked.clone() else { return };
        let name = match agents::check_name(self.add.name_input.trim()) {
            Ok(n) => n,
            Err(e) => {
                self.add.step = AddStep::Name;
                self.add.name_error = Some(e);
                return;
            }
        };
        // Mark local when the chosen model is already listed by the local model server.
        let local = !self.add.model.is_empty()
            && matches!(
                self.online.lock().unwrap_or_else(std::sync::PoisonError::into_inner).model_server.as_ref(),
                Some(Ok(server)) if crate::models::match_model(&server.models, &self.add.model).is_some()
            );
        let entry = NewAgent {
            name: name.clone(),
            harness: picked.harness,
            profile: picked.profile,
            command: picked.command,
            model: self.add.model.clone(),
            local,
            role: self.add.role_input.trim().to_string(),
        };
        let root = self.settings.root().to_path_buf();
        match Settings::add_agent(&root, &entry) {
            Ok(new_settings) => {
                let title = capitalized(&name);
                self.settings.settings = Some(new_settings);
                self.show_add = false;
                self.chosen = name;
                self.restart_pending = true;
                self.say(format!("Added {title}."), FLASH);
            }
            Err(e) => self.say(e, FLASH),
        }
    }

    pub(super) fn add_key(&mut self, key: Key) {
        let hit =
            |hits: &[(usize, usize, usize, usize)], x, y| hits.iter().find(|(r, a, b, _)| y == *r && (*a..=*b).contains(&x)).map(|t| t.3);
        let nav = |sel: &mut usize, count: usize, key: &Key| match key {
            Key::Up | Key::WheelUp => {
                *sel = sel.saturating_sub(1);
                true
            }
            Key::Down | Key::WheelDown if count > 0 => {
                *sel = (*sel + 1).min(count - 1);
                true
            }
            Key::PageUp => {
                *sel = sel.saturating_sub(10);
                true
            }
            Key::PageDown if count > 0 => {
                *sel = (*sel + 10).min(count - 1);
                true
            }
            Key::Home => {
                *sel = 0;
                true
            }
            Key::End if count > 0 => {
                *sel = count - 1;
                true
            }
            _ => false,
        };
        // Letters go into the active text input or filter instead of triggering board shortcuts.
        let edit = |buf: &mut String, key: &Key| match key {
            Key::Backspace => {
                buf.pop();
                true
            }
            Key::Ctrl('u') => {
                buf.clear();
                true
            }
            Key::Char(c) if !c.is_control() => {
                buf.push(*c);
                true
            }
            Key::Paste(text) => {
                let clean = clean_paste(text);
                if clean.is_empty() {
                    return false;
                }
                buf.push_str(&clean);
                true
            }
            _ => false,
        };
        match self.add.step {
            AddStep::Program if self.add.typing_cmd => {
                if edit(&mut self.add.cmd_input, &key) {
                    self.add.cmd_error = None;
                } else if matches!(key, Key::Esc) {
                    (self.add.typing_cmd, self.add.cmd_error) = (false, None);
                } else if matches!(key, Key::Enter) {
                    self.submit_custom_command();
                }
            }
            AddStep::Program => {
                let count = self.add.found.len() + 1;
                if nav(&mut self.add.sel, count, &key) {
                    return;
                }
                match key {
                    Key::Esc => self.show_add = false,
                    Key::Enter => self.pick_program(self.add.sel),
                    Key::Click(x, y) => {
                        if let Some(i) = hit(&self.add.row_hits, x, y) {
                            self.pick_program(i);
                        }
                    }
                    _ => {}
                }
            }
            AddStep::Model => {
                let filtered = self.add.filtered_models();
                if matches!(key, Key::Esc) {
                    self.add.seq += 1;
                    (self.add.step, self.add.asking) = (AddStep::Program, false);
                    self.add.filter.clear();
                } else if nav(&mut self.add.model_sel, filtered.len(), &key) {
                } else if !self.add.asking && edit(&mut self.add.filter, &key) {
                    (self.add.model_sel, self.add.model_scroll) = (0, 0);
                } else if !self.add.asking && matches!(key, Key::Enter) {
                    if let Some(c) = filtered.get(self.add.model_sel) {
                        self.enter_name_step(c.value.clone());
                    }
                } else if !self.add.asking
                    && let Key::Click(x, y) = key
                    && let Some(c) = hit(&self.add.row_hits, x, y).and_then(|i| filtered.get(i))
                {
                    self.enter_name_step(c.value.clone());
                }
            }
            AddStep::Name => {
                if edit(&mut self.add.name_input, &key) {
                    self.add.name_error = None;
                } else if matches!(key, Key::Esc) {
                    self.add.name_error = None;
                    self.add.step = if self.add.skipped_model { AddStep::Program } else { AddStep::Model };
                } else if matches!(key, Key::Enter) {
                    match agents::check_name(self.add.name_input.trim()) {
                        Err(e) => self.add.name_error = Some(e),
                        Ok(n) if self.settings.current().agents.iter().any(|a| a.name == n) => {
                            self.add.name_error = Some(format!("there's already an agent called {n}"));
                        }
                        Ok(n) => {
                            (self.add.name_input, self.add.name_error, self.add.step) = (n, None, AddStep::Role);
                        }
                    }
                }
            }
            AddStep::Role => {
                if edit(&mut self.add.role_input, &key) {
                } else if matches!(key, Key::Esc) {
                    self.add.step = AddStep::Name;
                } else if matches!(key, Key::Enter) {
                    self.save_new_agent();
                }
            }
        }
    }

    /// Checks all removal refusals (group, lead, reviewer, or busy on disk or screen) before asking for `y`.
    pub(super) fn ask_to_remove(&mut self) {
        let Some(name) = self.chosen().map(str::to_string) else { return };
        if name == "group" {
            return self.say("Can't remove the group chat.", FLASH);
        }
        let title = capitalized(&name);
        let s = self.settings.current();
        // The only one can go: the team is empty again then, and the next one you add leads.
        if s.effective_lead() == Some(name.as_str()) && s.agents.len() > 1 {
            return self.say(format!("{title} is the lead. Choose another one in the settings first."), FLASH);
        }
        if s.reviewer == name {
            return self.say(format!("{title} is the reviewer. Choose another one in the settings first."), FLASH);
        }
        let disk = desk().card(&name);
        let st_disk = data::state(&name, &disk, now()).0;
        let st_shown = self.shown.card(&name).map(|c| data::state(&name, c, now()).0).unwrap_or_default();
        if let Some(st) = [st_disk, st_shown].into_iter().find(|st| matches!(st.as_str(), "RUNNING" | "WAITING" | "BLOCKED")) {
            return self.say(format!("Can't remove {title}: it's {st}."), FLASH);
        }
        self.say(
            format!(
                "Remove {} from bobs? Its chats and jobs stay in its folders. Press y to remove it, any other key to keep it.",
                name.to_uppercase()
            ),
            3600.0,
        );
        self.removing = Some(name);
    }

    /// Removes the agent from `settings.json` if listed, moves its status files to `removed/`, and restarts when settings changed.
    pub(super) fn remove_card(&mut self, name: &str) {
        let root = self.settings.root().to_path_buf();
        let settings = self.settings.current();
        let in_settings = settings.agents.iter().any(|a| a.name == name);
        if in_settings && settings.agents.len() == 1 && !settings.lead.is_empty() {
            // The settings can't name a lead that's gone.
            if let Err(e) = Settings::set_value(&root, None, "lead", None) {
                return self.say(e, FLASH);
            }
        }
        if in_settings {
            match Settings::remove_agent(&root, name) {
                Ok(new_settings) => self.settings.settings = Some(new_settings),
                Err(e) => return self.say(e, FLASH),
            }
        }
        if let Err(e) = move_status_files(&root, name) {
            return self.say(format!("Couldn't move status files: {e}"), FLASH);
        }
        self.shown.cards.retain(|(n, _)| n != name);
        if self.chosen == name {
            self.chosen = self.shown.cards.first().map_or(String::new(), |(n, _)| n.clone());
        }
        if in_settings {
            self.restart_pending = true;
        }
        self.say(format!("Removed {}.", capitalized(name)), FLASH);
    }
}

/// Draws the add-a-card pane for the current step and records clickable rows in `app.add.row_hits`.
pub(super) fn add_pane(app: &mut App, s: &mut Screen, area: Area) {
    let Area { x, y, width, height } = area;
    if height < 5 || width < 24 {
        return;
    }
    frame(s, area, false);
    let end = x + width - 1;
    let close = "[ close ]";
    let close_at = end.checked_sub(1 + text_width(close));
    let title_end = close_at.unwrap_or(end).saturating_sub(2).max(x + 2);
    let after = s.put(x + 2, y, title_end, " ADD A CARD ", Style::WHITE);
    if let Some(at) = close_at.filter(|at| *at > after) {
        s.put(at - 1, y, end, " ", Style::TEXT);
        s.put(at, y, end, close, Style::BRIGHT);
        s.put(at + text_width(close), y, end, " ", Style::TEXT);
        app.close_add_button = Some((y, at, at + text_width(close) - 1));
    }
    let (ix, iy, iw, ih) = (x + 2, y + 1, width.saturating_sub(4), height.saturating_sub(2));
    let divider = |s: &mut Screen, row_y: usize| {
        s.fill(x, row_y, end, '─', Style::LINE);
        s.put(x, row_y, end, "├", Style::LINE);
        s.put(end, row_y, end + 1, "┤", Style::LINE);
    };
    let input_line = |s: &mut Screen, row_y: usize, prompt: &str, text: &str| {
        let p = s.put(ix, row_y, ix + iw, prompt, Style::ACCENT);
        let cleaned = clean(text);
        let room = (ix + iw).saturating_sub(p + 1);
        let mut from = cleaned.as_str();
        while text_width(from) > room {
            from = &from[from.chars().next().map_or(0, char::len_utf8)..];
        }
        let after = s.put(p, row_y, ix + iw, from, Style::WHITE);
        s.put(after, row_y, ix + iw, " ", Style::CURSOR);
    };
    match app.add.step {
        AddStep::Program => {
            s.put(ix, iy, ix + iw, "What should it run on?", Style::BRIGHT);
            if app.add.finding {
                if ih >= 2 {
                    s.put(ix, iy + 1, ix + iw, &clip("looking for what this computer has...", iw), Style::DIM);
                }
                return;
            }
            let mut row_y = iy + 1;
            if app.settings.current().agents.is_empty() && row_y < iy + ih {
                let intro = "bobs is a terminal board for AI agents, each in its own harness. The first agent you add leads.";
                for line in wrap(intro, iw.max(2)).into_iter().take((iy + ih).saturating_sub(row_y)) {
                    s.put(ix, row_y, ix + iw, &line, Style::TEXT);
                    row_y += 1;
                }
                if app.add.found.is_empty() && row_y < iy + ih {
                    let hint = "No supported harness found in PATH yet. Look for: claude (claude.ai), agy (antigravity.google), hermes (hermes-agent), codex-acp, or opencode.";
                    for line in wrap(hint, iw.max(2)).into_iter().take((iy + ih).saturating_sub(row_y)) {
                        s.put(ix, row_y, ix + iw, &line, Style::DIM);
                        row_y += 1;
                    }
                }
            }
            if row_y < iy + ih {
                divider(s, row_y);
                row_y += 1;
            }
            if app.add.typing_cmd {
                if row_y < iy + ih {
                    input_line(s, row_y, "command: ", &app.add.cmd_input);
                    row_y += 1;
                }
                if let Some(e) = &app.add.cmd_error {
                    for (i, line) in wrap(&clean(e), iw.max(2)).into_iter().take((iy + ih).saturating_sub(row_y)).enumerate() {
                        s.put(ix, row_y + i, ix + iw, &line, Style::BAD);
                    }
                }
                return;
            }
            let page = (iy + ih).saturating_sub(row_y);
            let total = app.add.found.len() + 1;
            app.add.sel = app.add.sel.min(total - 1);
            keep_visible(app.add.sel, &mut app.add.scroll, page);
            for (vis, i) in (0..total).skip(app.add.scroll).take(page).enumerate() {
                let sel = i == app.add.sel;
                let line = if let Some(f) = app.add.found.get(i) {
                    let dim = !f.hint.is_empty();
                    let label_style = if dim {
                        Style::DIM
                    } else if sel {
                        Style::WHITE
                    } else {
                        Style::TEXT
                    };
                    vec![
                        piece(if sel { Style::ACCENT } else { Style::TEXT }, if sel { "▶ " } else { "  " }),
                        piece(if f.used { Style::GOOD } else { Style::TEXT }, if f.used { "✓ " } else { "  " }),
                        piece(label_style, clean(&f.label)),
                        piece(Style::DIM, format!("  {}", clean(&f.note))),
                    ]
                } else {
                    vec![
                        piece(if sel { Style::ACCENT } else { Style::TEXT }, if sel { "▶ " } else { "  " }),
                        piece(Style::TEXT, "  "),
                        piece(if sel { Style::WHITE } else { Style::TEXT }, "Another program that speaks ACP: type its command"),
                    ]
                };
                s.spans(ix, row_y + vis, ix + iw, &line);
                app.add.row_hits.push((row_y + vis, x + 1, end - 1, i));
            }
        }
        AddStep::Model => {
            let harness = app.add.picked.as_ref().map_or("harness".into(), |p| p.proto_agent().harness);
            let (all, err) = app.add.model_choices();
            let mut head = vec![piece(Style::BRIGHT, "Which model?")];
            if !app.add.asking && err.is_none() {
                if app.add.filter.is_empty() {
                    head.push(piece(Style::DIM, "   type to narrow down"));
                } else {
                    head.push(piece(Style::DIM, "   filter: "));
                    head.push(piece(Style::WHITE, clean(&app.add.filter)));
                    head.push(piece(Style::CURSOR, " "));
                }
            }
            s.spans(ix, iy, ix + iw, &head);
            if app.add.asking {
                if ih >= 2 {
                    s.put(ix, iy + 1, ix + iw, &clip(&format!("asking {harness}..."), iw), Style::DIM);
                }
                return;
            }
            if let Some(e) = err
                && all.is_empty()
            {
                for (i, line) in wrap(&clean(&e), iw.max(2)).into_iter().take(ih.saturating_sub(1)).enumerate() {
                    s.put(ix, iy + 1 + i, ix + iw, &line, Style::BAD);
                }
                return;
            }
            let mut row_y = iy + 1;
            if row_y < iy + ih {
                divider(s, row_y);
                row_y += 1;
            }
            let page = (iy + ih).saturating_sub(row_y);
            let filtered = app.add.filtered_models();
            if filtered.is_empty() {
                if page > 0 {
                    s.put(ix, row_y, ix + iw, "(no matches)", Style::DIM);
                }
                return;
            }
            app.add.model_sel = app.add.model_sel.min(filtered.len() - 1);
            keep_visible(app.add.model_sel, &mut app.add.model_scroll, page);
            for (vis, (i, c)) in filtered.iter().enumerate().skip(app.add.model_scroll).take(page).enumerate() {
                let sel = i == app.add.model_sel;
                let mut line = vec![
                    piece(if sel { Style::ACCENT } else { Style::TEXT }, if sel { "▶ " } else { "  " }),
                    piece(if sel { Style::WHITE } else { Style::TEXT }, clean(&c.name)),
                ];
                if !c.value.is_empty() && c.value != c.name {
                    line.push(piece(Style::DIM, format!("  {}", clean(&c.value))));
                }
                s.spans(ix, row_y + vis, ix + iw, &line);
                app.add.row_hits.push((row_y + vis, x + 1, end - 1, i));
            }
        }
        AddStep::Name => {
            s.put(ix, iy, ix + iw, "What should it be called?", Style::BRIGHT);
            if ih >= 2 {
                divider(s, iy + 1);
            }
            if ih >= 3 {
                input_line(s, iy + 2, "name: ", &app.add.name_input);
            }
            if let Some(e) = &app.add.name_error {
                for (i, line) in wrap(&clean(e), iw.max(2)).into_iter().take(ih.saturating_sub(3)).enumerate() {
                    s.put(ix, iy + 3 + i, ix + iw, &line, Style::BAD);
                }
            }
        }
        AddStep::Role => {
            s.put(ix, iy, ix + iw, "What is it for?", Style::BRIGHT);
            if ih >= 2 {
                divider(s, iy + 1);
            }
            if ih >= 3 {
                input_line(s, iy + 2, "role: ", &app.add.role_input);
            }
            if ih >= 4 {
                let hint = "The lead reads this to decide who gets a job. For example: research, reviews, quick edits";
                for (i, line) in wrap(hint, iw.max(2)).into_iter().take(ih.saturating_sub(3)).enumerate() {
                    s.put(ix, iy + 3 + i, ix + iw, &line, Style::DIM);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::data::Online;
    use super::super::settings_screen::SettingRow;
    use super::super::settings_screen::tests::settings_app;
    use super::super::view;
    use super::*;
    use crate::desk::Card;
    use std::sync::{Arc, Mutex};

    #[test]
    fn discover_split_command_and_free_names() {
        let temp = crate::desk::Temp::new();
        std::fs::create_dir_all(temp.0.join(".hermes/profiles/zeta")).unwrap();
        std::fs::create_dir_all(temp.0.join(".hermes/profiles/alpha")).unwrap();
        std::fs::write(temp.0.join(".hermes/config.yaml"), "model: test\n").unwrap();
        let existing = [
            Agent::from(&serde_json::json!({"name": "claude", "harness": "claude"})).unwrap(),
            Agent::from(&serde_json::json!({"name": "ava", "harness": "hermes", "profile": "alpha"})).unwrap(),
        ];

        // codex without codex-acp shows disabled row with adapter hint.
        let found = discover(&temp.0, |n| matches!(n, "claude" | "hermes" | "codex" | "opencode"), &existing);
        let labels: Vec<&str> = found.iter().map(|f| f.label.as_str()).collect();
        assert_eq!(labels, ["Claude Code", "Hermes (alpha)", "Hermes (zeta)", "Hermes, its own default profile", "Codex", "OpenCode"]);
        assert_eq!(found[0].note, "used by Claude");
        assert_eq!(found[1].note, "used by Ava");
        assert!(found[1].used && !found[2].used);
        assert_eq!(found[2].note, "installed here");
        assert_eq!(found[4].hint, CODEX_HINT);
        assert_eq!(found[5].command, ["opencode", "acp"]);

        // With codex-acp present, Codex is enabled and installed here.
        let with_acp = discover(&temp.0, |n| n == "codex-acp", &existing);
        assert_eq!(with_acp.len(), 1);
        assert!(with_acp[0].hint.is_empty() && with_acp[0].command == ["codex-acp"] && with_acp[0].note == "installed here");

        // split_command handles quotes and escapes.
        assert_eq!(
            split_command(r#"my-agent --msg "hello world" 'a b' c\ d"#).unwrap(),
            ["my-agent", "--msg", "hello world", "a b", "c d"]
        );
        assert!(split_command("   ").is_err());
        assert!(split_command("my-agent \"oops").is_err());

        // Free names and short model names.
        assert_eq!(free_name("claude", &existing), "claude-2");
        assert_eq!(free_name("watch", &existing), "watch-2");
        assert_eq!(short_model_name("custom:local:org/My_Model.v2"), "my-model-v2");
        assert_eq!(free_name("ava", &existing), "ava-2");
    }

    #[test]
    fn add_card_steps_validation_back_skip_failure_and_save() {
        let temp = crate::desk::Temp::new();
        let json = r#"{
  "owner": "Alex",
  "lead": "claude",
  "agents": [
    {"name": "claude", "harness": "claude"},
    {"name": "ava", "harness": "hermes", "profile": "alpha"}
  ]
}
"#;
        std::fs::write(temp.0.join("settings.json"), json).unwrap();
        let mut app = settings_app(200, Settings::read(&temp.0).unwrap());
        app.settings.root = Some(temp.0.clone());
        app.online = Arc::new(Mutex::new(Online {
            model_server: Some(Ok(crate::models::ServerModels {
                is_lm_studio: true,
                models: vec![crate::models::ModelInfo { id: "local-demo-1".into(), state: "loaded".into(), context_length: Some(8192) }],
            })),
            ..Online::default()
        }));

        // Opening add closes settings; only one open at a time.
        app.show_settings = true;
        app.key(Key::Click(0, 0)); // harmless miss
        app.toggle_add();
        assert!(app.show_add && !app.show_settings && app.add.finding && !app.can_restart());

        // Disabled codex row shows hint at bottom on Enter.
        app.add.finding = false;
        app.add.found = vec![
            Found::new("Claude Code", "claude", String::new(), Vec::new(), "claude".into()),
            Found::new("Hermes (alpha)", "hermes", "alpha".into(), Vec::new(), "alpha".into()),
            Found::new("Codex", "acp", String::new(), vec!["codex-acp".into()], "codex".into()),
        ];
        app.add.found[1].used = true;
        app.add.found[2].hint = CODEX_HINT.into();
        app.add.sel = 2;
        app.key(Key::Enter);
        assert_eq!(app.add.step, AddStep::Program);
        assert_eq!(app.flash.as_ref().unwrap().0, CODEX_HINT);

        // Typed custom command: missing program (bare or path) errors and stays; existing path advances.
        app.add.sel = app.add.found.len();
        app.key(Key::Enter);
        assert!(app.add.typing_cmd);
        for c in "no-such-bobs-prog-xyz acp".chars() {
            app.key(Key::Char(c));
        }
        assert!(app.show_add && app.add.cmd_input.contains("no-such-bobs-prog-xyz"), "letters typed into command, not board keys");
        app.key(Key::Enter);
        assert!(app.add.typing_cmd && app.add.cmd_error.as_deref().unwrap().contains("isn't installed"));
        let fake_bin = temp.0.join("my-acp");
        std::fs::write(&fake_bin, "#!/bin/sh\n").unwrap();
        app.key(Key::Ctrl('u'));
        for c in format!("\"{}\" --acp", temp.0.join("missing-acp").display()).chars() {
            app.key(Key::Char(c));
        }
        app.key(Key::Enter);
        assert!(app.add.typing_cmd && app.add.cmd_error.as_deref().unwrap().contains("isn't installed"));
        app.key(Key::Ctrl('u'));
        for c in format!("\"{}\" --acp", fake_bin.display()).chars() {
            app.key(Key::Char(c));
        }
        app.key(Key::Enter);
        assert_eq!(app.add.step, AddStep::Model);
        assert_eq!(app.add.picked.as_ref().unwrap().command, [fake_bin.display().to_string(), "--acp".into()]);
        app.key(Key::Esc);
        assert_eq!(app.add.step, AddStep::Program);

        // Harness failure shows error, Enter doesn't advance, Esc goes back.
        app.add.sel = 0;
        app.key(Key::Enter);
        assert_eq!(app.add.step, AddStep::Model);
        let stale_seq = app.add.seq;
        app.got_add_choices(stale_seq, Err("harness crashed".into()));
        let mut s = Screen::new(200, 40);
        view::draw(&mut app, &mut s);
        assert!(s.text().contains("harness crashed"));
        app.key(Key::Enter);
        assert_eq!(app.add.step, AddStep::Model);
        app.key(Key::Esc);
        assert_eq!(app.add.step, AddStep::Program);

        // No models skips Step 2, and Esc from Step 3 goes back to Step 1.
        app.add.sel = 0;
        app.key(Key::Enter);
        let seq_empty = app.add.seq;
        app.got_add_choices(seq_empty, Ok(Choices::default()));
        assert_eq!(app.add.step, AddStep::Name);
        assert!(app.add.skipped_model);
        app.key(Key::Esc);
        assert_eq!(app.add.step, AddStep::Program);

        // Stale response ignored; Hermes used profile suggests model short name; local model sets local=true.
        app.add.sel = 1;
        app.key(Key::Enter);
        app.got_add_choices(seq_empty, Err("stale".into()));
        assert!(app.add.asking, "stale seq ignored");
        let seq_ok = app.add.seq;
        app.got_add_choices(
            seq_ok,
            Ok(Choices {
                models: vec![Choice { value: "custom:lm:local-demo-1".into(), name: "Local Demo".into() }],
                default_model: Some("default-x".into()),
                ..Choices::default()
            }),
        );
        // Typing filter letters doesn't trigger board keys.
        for c in "local".chars() {
            app.key(Key::Char(c));
        }
        assert!(app.show_add && app.add.filter == "local");
        app.key(Key::Enter);
        assert_eq!(app.add.step, AddStep::Name);
        assert_eq!(app.add.name_input, "local-demo-1");

        // Name validation rejects taken and reserved names.
        app.key(Key::Ctrl('u'));
        for c in "ava".chars() {
            app.key(Key::Char(c));
        }
        app.key(Key::Enter);
        assert!(app.add.step == AddStep::Name && app.add.name_error.as_deref().unwrap().contains("already an agent"));
        app.key(Key::Ctrl('u'));
        for c in "watch".chars() {
            app.key(Key::Char(c));
        }
        app.key(Key::Enter);
        assert!(app.add.step == AddStep::Name && app.add.name_error.as_deref().unwrap().contains("bobs uses"));

        // Valid name with letters like 'a', 'r', 'q', 's' moves to Role; empty role saves without "role".
        app.key(Key::Ctrl('u'));
        for c in "qars".chars() {
            app.key(Key::Char(c));
        }
        app.key(Key::Enter);
        assert_eq!(app.add.step, AddStep::Role);
        app.key(Key::Enter);
        assert!(!app.show_add && app.restart_pending && app.chosen == "qars");
        assert_eq!(app.flash.as_ref().unwrap().0, "Added Qars.");
        let saved = Settings::read(&temp.0).unwrap();
        let added = saved.agents.iter().find(|a| a.name == "qars").unwrap();
        assert!(added.local && added.model == "custom:lm:local-demo-1" && added.role.is_empty());
        assert!(!std::fs::read_to_string(temp.0.join("settings.json")).unwrap().contains("\"role\""));

        // Restart state keeps chosen card and flash message.
        let enc = app.encode_state();
        let mut restarted = settings_app(200, saved);
        restarted.apply_state(&enc);
        assert_eq!(restarted.chosen, "qars");
        assert_eq!(restarted.flash.as_ref().unwrap().0, "Added Qars.");
    }

    #[test]
    fn removing_checks_refusals_moves_files_and_handles_unlisted_cards() {
        let temp = crate::desk::Temp::new();
        let json = r#"{
  "owner": "Alex",
  "lead": "claude",
  "reviewer": "checker",
  "agents": [
    {"name": "claude", "harness": "claude"},
    {"name": "checker", "harness": "hermes", "profile": "checker"},
    {"name": "kim", "harness": "agy"}
  ]
}
"#;
        std::fs::write(temp.0.join("settings.json"), json).unwrap();
        let status = temp.0.join("dashboard/status");
        let removed = status.join("removed");
        std::fs::create_dir_all(&removed).unwrap();
        std::fs::write(status.join("kim.txt"), "state=IDLE\n").unwrap();
        std::fs::write(status.join("kim.model"), "old model\n").unwrap();
        std::fs::write(removed.join("kim.txt"), "older\n").unwrap();
        std::fs::create_dir_all(temp.0.join("dashboard/chat")).unwrap();
        std::fs::write(temp.0.join("dashboard/chat/kim.md"), "keep chat").unwrap();

        let mut app = settings_app(200, Settings::read(&temp.0).unwrap());
        app.settings.root = Some(temp.0.clone());

        // Refusals: group, lead, reviewer, RUNNING, WAITING, BLOCKED.
        app.chosen = "group".into();
        app.key(Key::Char('r'));
        assert!(app.removing.is_none() && app.flash.as_ref().unwrap().0.contains("group"));
        app.chosen = "claude".into();
        app.key(Key::Char('r'));
        assert!(app.removing.is_none() && app.flash.as_ref().unwrap().0.contains("Claude is the lead"));
        app.chosen = "checker".into();
        app.key(Key::Char('r'));
        assert!(app.removing.is_none() && app.flash.as_ref().unwrap().0.contains("Checker is the reviewer"));
        app.chosen = "kim".into();
        for st in ["RUNNING", "WAITING", "BLOCKED"] {
            app.shown.cards.iter_mut().find(|(n, _)| n == "kim").unwrap().1.set("state", st);
            app.key(Key::Char('r'));
            assert!(app.removing.is_none() && app.flash.as_ref().unwrap().0.contains(st));
        }

        // IDLE allows asking; wheel keeps prompt; 'n' cancels.
        app.shown.cards.iter_mut().find(|(n, _)| n == "kim").unwrap().1.set("state", "IDLE");
        app.key(Key::Char('r'));
        assert_eq!(app.removing.as_deref(), Some("kim"));
        assert!(app.flash.as_ref().unwrap().0.contains("Remove KIM from bobs?"));
        app.key(Key::WheelUp);
        assert!(app.removing.is_some());
        app.key(Key::Char('n'));
        assert!(app.removing.is_none() && app.flash.as_ref().unwrap().0.contains("Kept Kim"));

        // 'y' removes entry, moves .txt/.model (overwriting old removed), keeps chat, restarts.
        app.key(Key::Char('r'));
        app.key(Key::Char('y'));
        assert!(app.restart_pending && app.shown.card("kim").is_none());
        assert!(Settings::read(&temp.0).unwrap().agents.iter().all(|a| a.name != "kim"));
        assert!(!status.join("kim.txt").exists() && !status.join("kim.model").exists());
        assert_eq!(std::fs::read_to_string(removed.join("kim.txt")).unwrap(), "state=IDLE\n");
        assert_eq!(std::fs::read_to_string(removed.join("kim.model")).unwrap(), "old model\n");
        assert_eq!(std::fs::read_to_string(temp.0.join("dashboard/chat/kim.md")).unwrap(), "keep chat");

        // Card not in settings: y removes only its status files without touching settings.json.
        app.restart_pending = false;
        let before = std::fs::read_to_string(temp.0.join("settings.json")).unwrap();
        let mut stray = Card::default();
        stray.set("state", "IDLE");
        app.shown.cards.push(("stray".into(), stray));
        std::fs::write(status.join("stray.txt"), "state=IDLE\n").unwrap();
        app.chosen = "stray".into();
        app.key(Key::Char('r'));
        app.key(Key::Char('y'));
        assert!(!app.restart_pending && app.shown.card("stray").is_none());
        assert_eq!(std::fs::read_to_string(temp.0.join("settings.json")).unwrap(), before);
        assert!(removed.join("stray.txt").is_file() && !status.join("stray.txt").exists());
    }

    #[test]
    fn the_only_agent_can_be_removed() {
        for lead in ["", r#""lead": "kim", "#] {
            let temp = crate::desk::Temp::new();
            let text = format!(r#"{{{lead}"agents": [{{"name": "kim", "harness": "claude"}}]}}"#);
            std::fs::write(temp.0.join("settings.json"), text).unwrap();
            std::fs::create_dir_all(temp.0.join("dashboard/status")).unwrap();
            let mut app = settings_app(200, Settings::read(&temp.0).unwrap());
            app.settings.root = Some(temp.0.clone());
            app.chosen = "kim".into();
            app.remove_card("kim");
            let left = Settings::read(&temp.0).unwrap();
            assert!(left.agents.is_empty() && left.lead.is_empty() && app.restart_pending, "{lead}: {:?}", app.flash);
        }
    }

    #[test]
    fn add_card_pane_fits_in_any_window_with_wide_chars() {
        let s = Settings::from(r#"{"owner":"Alex","lead":"claude","agents":[{"name":"claude","harness":"claude"}]}"#).unwrap();
        for (width, height) in [(1, 1), (24, 3), (60, 12), (80, 24), (119, 40), (120, 6), (180, 40), (212, 88)] {
            for step in [AddStep::Program, AddStep::Model, AddStep::Name, AddStep::Role] {
                let mut app = settings_app(width, s.clone());
                app.show_add = true;
                app.add.step = step;
                app.add.found = vec![Found::new("Hermes 日本 (alpha)", "hermes", "alpha".into(), Vec::new(), "alpha".into())];
                app.add.found[0].note = "used by 日本".into();
                app.add.found[0].used = true;
                app.add.picked = Some(app.add.found[0].clone());
                app.add.choices = Some(Ok(Choices {
                    models: (0..20).map(|i| Choice { value: format!("m-{i}"), name: format!("Model 日本 {i}") }).collect(),
                    ..Choices::default()
                }));
                app.add.name_input = "日本語-name".into();
                app.add.name_error = Some("日本語 error message that wraps cleanly".into());
                app.add.role_input = "research 日本".into();
                let mut screen = Screen::new(width, height);
                view::draw(&mut app, &mut screen);
                assert!(screen.text().lines().count() <= height);
            }
        }
    }

    #[test]
    fn renders_mock_add_card_views() {
        let s = Settings::from(
            r#"{"owner":"Alex","lead":"claude","reviewer":"checker","agents":[
                {"name":"claude","harness":"claude"},
                {"name":"qwen","harness":"hermes","profile":"qwen","model":"custom:local:demo-model-a"},
                {"name":"antigravity","harness":"agy","model":"demo-agy-pro","effort":"high"},
                {"name":"checker","harness":"hermes","profile":"checker","model":"custom:open:demo-flash-1"}
            ]}"#,
        )
        .unwrap();
        let mut app = settings_app(212, s);
        app.show_add = true;
        app.add.step = AddStep::Program;
        app.add.found = vec![
            {
                let mut f = Found::new("Claude Code", "claude", String::new(), Vec::new(), "claude".into());
                (f.used, f.note) = (true, "used by Claude".into());
                f
            },
            {
                let mut f = Found::new("Antigravity", "agy", String::new(), Vec::new(), "antigravity".into());
                (f.used, f.note) = (true, "used by Antigravity".into());
                f
            },
            {
                let mut f = Found::new("Hermes (qwen)", "hermes", "qwen".into(), Vec::new(), "qwen".into());
                (f.used, f.note) = (true, "used by Qwen".into());
                f
            },
            {
                let mut f = Found::new("Hermes (research)", "hermes", "research".into(), Vec::new(), "research".into());
                f.note = "installed here".into();
                f
            },
            {
                let mut f = Found::new("Codex", "acp", String::new(), vec!["codex-acp".into()], "codex".into());
                (f.note, f.hint) = ("needs adapter".into(), CODEX_HINT.into());
                f
            },
            {
                let mut f = Found::new("OpenCode", "acp", String::new(), vec!["opencode".into(), "acp".into()], "opencode".into());
                f.note = "installed here".into();
                f
            },
        ];
        app.add.sel = 3;
        let mut screen = Screen::new(212, 88);
        view::draw(&mut app, &mut screen);
        let add_text = screen.text();
        assert!(add_text.contains("ADD A CARD") && add_text.contains("[ add card ]") && add_text.contains("What should it run on?"));
        assert!(add_text.contains("Another program that speaks ACP: type its command"));

        app.add.step = AddStep::Name;
        app.add.name_input = "research".into();
        view::draw(&mut app, &mut screen);
        let name_text = screen.text();
        assert!(name_text.contains("What should it be called?") && name_text.contains("name: research"));

        if let Some(dir) = std::env::var_os("BOBS_MOCK_DIR") {
            let dir = std::path::PathBuf::from(dir);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("mock_add.txt"), format!("{add_text}\n")).unwrap();
            std::fs::write(dir.join("mock_name.txt"), format!("{name_text}\n")).unwrap();
        }
    }

    #[test]
    fn pasting_works_in_typed_lines_and_filter_lists() {
        let s = Settings::from(
            r#"{"owner":"Alex","lead":"claude","agents":[
                {"name":"claude","harness":"claude"},
                {"name":"qwen","harness":"hermes","profile":"qwen"}
            ]}"#,
        )
        .unwrap();
        let mut app = settings_app(200, s);

        // Add card: command, model filter, name, role.
        app.show_add = true;
        app.add.step = AddStep::Program;
        app.add.typing_cmd = true;
        app.key(Key::Paste("  my-acp\r\n--flag\t\x1b\"a\"  \n".into()));
        assert!(app.add.typing_cmd && app.add.step == AddStep::Program, "paste never acts as Enter");
        assert_eq!(app.add.cmd_input, "my-acp --flag \"a\"");

        app.add.typing_cmd = false;
        app.add.step = AddStep::Model;
        app.add.picked = Some(Found::new("Hermes (qwen)", "hermes", "qwen".into(), Vec::new(), "qwen".into()));
        app.add.choices =
            Some(Ok(Choices { models: vec![Choice { value: "demo alpha".into(), name: "Demo Alpha".into() }], ..Choices::default() }));
        app.key(Key::Paste(" \tdemo\nalpha\x07 \n".into()));
        assert_eq!(app.add.step, AddStep::Model);
        assert_eq!(app.add.filter, "demo alpha");
        assert_eq!(app.add.filtered_models().len(), 1);
        app.key(Key::Paste("  \n\t\x1b  ".into()));
        assert_eq!(app.add.filter, "demo alpha", "empty paste does nothing");

        app.add.step = AddStep::Name;
        app.key(Key::Paste("  helper\none\n".into()));
        assert_eq!(app.add.step, AddStep::Name);
        assert_eq!(app.add.name_input, "helper one");

        app.add.step = AddStep::Role;
        app.key(Key::Paste("  quick\tedits\nreviews\n".into()));
        assert_eq!(app.add.step, AddStep::Role);
        assert_eq!(app.add.role_input, "quick edits reviews");

        // Settings screen choice filter.
        app.show_add = false;
        app.show_settings = true;
        app.settings.cache.insert(
            "qwen".into(),
            Ok(Choices { models: vec![Choice { value: "demo-one".into(), name: "Demo One".into() }], ..Choices::default() }),
        );
        app.open_setting_row(2);
        app.settings.choice_sel = 1;
        app.key(Key::Paste("  demo\r\none\x1b  \n".into()));
        assert_eq!(app.settings.open_row, Some(SettingRow::Model(1)));
        assert_eq!(app.settings.filter, "demo one");
        assert_eq!(app.settings.choice_sel, 0);
    }
}
