//! The settings screen on the board: model and effort per agent, plus lead and reviewer.
//!
//! What can be chosen comes from each harness itself, asked on another thread. A choice is saved right away, one setting at a time, with
//! `Settings::set_value`.

use super::view::{Area, frame, keep_visible, piece};
use super::{App, Event, FLASH, clean_paste, data};
use crate::agents::Agent;
use crate::clock::now;
use crate::harness::{self, Choice, Choices};
use crate::paths::{desk, places};
use crate::settings::Settings;
use crate::ui::keys::Key;
use crate::ui::screen::{Screen, Style, clip, text_width};
use crate::ui::wrap::{clean, wrap};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::Sender;
use std::thread;

/// A row on the settings screen. The number is the agent's place in `Settings::agents`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum SettingRow {
    Model(usize),
    Effort(usize),
    Lead,
    Reviewer,
}

/// UI state and cached harness choice lists for the settings screen.
#[derive(Default)]
pub(super) struct SettingsUi {
    /// As read when the screen was opened, or as last saved. Without it: the settings that the board started with.
    pub(super) settings: Option<Settings>,
    /// Overrides `places().root` inside tests.
    pub(super) root: Option<PathBuf>,
    pub(super) row: usize,
    list_scroll: usize,
    pub(super) open_row: Option<SettingRow>,
    pub(super) filter: String,
    pub(super) choice_sel: usize,
    choice_scroll: usize,
    /// Choices fetched per agent name while the settings screen is open.
    pub(super) cache: HashMap<String, Result<Choices, String>>,
    /// Agent whose harness is currently being queried on a background thread.
    pub(super) asking: Option<String>,
    pub(super) tell: Option<Sender<Event>>,
    /// Clickable rows recorded while drawing: `(screen_row, x_from, x_to, item_index)`.
    pub(super) row_hits: Vec<(usize, usize, usize, usize)>,
}

impl SettingsUi {
    pub(super) fn root(&self) -> &std::path::Path {
        self.root.as_deref().unwrap_or(&places().root)
    }

    pub(super) fn current(&self) -> &Settings {
        self.settings.as_ref().unwrap_or(&places().settings)
    }

    pub(super) fn rows(&self) -> Vec<SettingRow> {
        let mut out: Vec<SettingRow> =
            (0..self.current().agents.len()).flat_map(|i| [SettingRow::Model(i), SettingRow::Effort(i)]).collect();
        out.extend([SettingRow::Lead, SettingRow::Reviewer]);
        out
    }

    /// Maps a row to its optional agent, JSON key, and display label.
    fn row_target(&self, row: &SettingRow) -> (Option<&Agent>, &'static str, &'static str) {
        let s = self.current();
        match *row {
            SettingRow::Model(i) => (s.agents.get(i), "model", "Model"),
            SettingRow::Effort(i) => (s.agents.get(i), "effort", "Effort"),
            SettingRow::Lead => (None, "lead", "Lead"),
            SettingRow::Reviewer => (None, "reviewer", "Reviewer"),
        }
    }

    fn current_value(&self, row: &SettingRow) -> String {
        let s = self.current();
        match *row {
            SettingRow::Model(i) => s.agents.get(i).map_or("", |a| a.model.as_str()).to_string(),
            SettingRow::Effort(i) => s.agents.get(i).map_or("", |a| a.effort.as_str()).to_string(),
            SettingRow::Lead => s.lead.clone(),
            SettingRow::Reviewer => s.reviewer.clone(),
        }
    }

    /// Shows `"what <harness> uses"` or `"nobody"` when the setting is empty.
    fn display_value(&self, row: &SettingRow) -> String {
        let val = self.current_value(row);
        if !val.is_empty() {
            return val;
        }
        match *row {
            SettingRow::Model(i) | SettingRow::Effort(i) => {
                self.current().agents.get(i).map_or(String::new(), |a| format!("what {} uses", a.harness))
            }
            SettingRow::Lead => self.current().effective_lead().map_or("nobody yet".into(), |first| format!("{first} (the first one)")),
            SettingRow::Reviewer => "nobody".into(),
        }
    }

    /// Resolves a short setting (such as a model tail or mixed-case effort) to the harness's full value when cached.
    fn resolved_current(&self, row: &SettingRow) -> String {
        let raw = self.current_value(row);
        if raw.is_empty() {
            return raw;
        }
        let s = self.current();
        let (agent, is_model) = match *row {
            SettingRow::Model(i) => (s.agents.get(i), true),
            SettingRow::Effort(i) => (s.agents.get(i), false),
            SettingRow::Lead | SettingRow::Reviewer => return raw,
        };
        if let Some(agent) = agent
            && let Some(Ok(cached)) = self.cache.get(&agent.name)
            && let Some(matched) = if is_model { cached.current_model.as_deref() } else { cached.current_effort.as_deref() }
        {
            return matched.to_string();
        }
        raw
    }

    /// Returns `(options, asking_message, error)` for the open row; adds a row if the current value isn't in the harness's list.
    fn open_choices(&self) -> (Vec<Choice>, Option<String>, Option<String>) {
        let Some(row) = &self.open_row else { return (Vec::new(), None, None) };
        let s = self.current();
        match *row {
            SettingRow::Lead => (s.agents.iter().map(|a| Choice { value: a.name.clone(), name: a.name.clone() }).collect(), None, None),
            SettingRow::Reviewer => {
                let mut opts = vec![Choice { value: String::new(), name: "nobody".into() }];
                opts.extend(s.agents.iter().map(|a| Choice { value: a.name.clone(), name: a.name.clone() }));
                (opts, None, None)
            }
            SettingRow::Model(i) | SettingRow::Effort(i) => {
                let Some(agent) = s.agents.get(i) else { return (Vec::new(), None, None) };
                if self.asking.as_deref() == Some(agent.name.as_str()) {
                    return (Vec::new(), Some(format!("asking {}...", agent.harness)), None);
                }
                let cached = match self.cache.get(&agent.name) {
                    Some(Ok(c)) => c,
                    Some(Err(e)) => return (Vec::new(), None, Some(e.clone())),
                    None => return (Vec::new(), Some(format!("asking {}...", agent.harness)), None),
                };
                let is_model = matches!(row, SettingRow::Model(_));
                // The efforts depend on the model. If the harness didn't take the model, there are none to show, so say why.
                if !is_model && let Some(err) = &cached.model_error {
                    return (Vec::new(), None, Some(err.clone()));
                }
                let default_name = is_model
                    .then_some(cached.default_model.as_deref())
                    .flatten()
                    .map_or_else(|| format!("what {} uses", agent.harness), |m| format!("what {} uses ({m})", agent.harness));
                let mut opts = vec![Choice { value: String::new(), name: default_name }];
                let raw = self.current_value(row);
                let matched = if is_model { cached.current_model.as_deref() } else { cached.current_effort.as_deref() };
                if !raw.is_empty() && matched.is_none() {
                    opts.push(Choice { value: raw.clone(), name: format!("{raw} (not in {}'s list)", agent.harness) });
                }
                opts.extend(if is_model { cached.models.clone() } else { cached.efforts.clone() });
                (opts, None, is_model.then(|| cached.model_error.clone()).flatten())
            }
        }
    }

    fn filtered_choices(&self) -> Vec<Choice> {
        let (all, _, _) = self.open_choices();
        let needle = self.filter.trim().to_lowercase();
        if needle.is_empty() {
            return all;
        }
        all.into_iter().filter(|c| c.value.to_lowercase().contains(&needle) || c.name.to_lowercase().contains(&needle)).collect()
    }
}

impl App {
    /// Closes add-card and reloads `settings.json` on open; drops cached harness lists on close.
    pub(super) fn toggle_settings(&mut self) {
        self.show_settings = !self.show_settings;
        self.settings.open_row = None;
        self.settings.filter.clear();
        self.settings.choice_sel = 0;
        self.settings.choice_scroll = 0;
        if self.show_settings {
            self.show_add = false;
            let root = self.settings.root().to_path_buf();
            if root.join("settings.json").is_file()
                && let Ok(s) = Settings::read(&root)
            {
                self.settings.settings = Some(s);
            }
            self.settings.row = self.settings.row.min(self.settings.rows().len().saturating_sub(1));
        } else {
            self.settings.cache.clear();
            self.settings.asking = None;
        }
    }

    /// Opens a row's choice list, fetching the agent's choices once per settings session off the UI thread.
    pub(super) fn open_setting_row(&mut self, idx: usize) {
        let rows = self.settings.rows();
        let Some(row) = rows.get(idx).cloned() else { return };
        self.settings.row = idx;
        self.settings.open_row = Some(row.clone());
        self.settings.filter.clear();
        self.settings.choice_scroll = 0;
        if let (Some(agent), _, _) = self.settings.row_target(&row) {
            let agent = agent.clone();
            if !self.settings.cache.contains_key(&agent.name)
                && self.settings.asking.as_deref() != Some(agent.name.as_str())
                && let Some(tell) = self.settings.tell.clone()
            {
                let name = agent.name.clone();
                self.settings.asking = Some(name.clone());
                thread::spawn(move || {
                    let _ = tell.send(Event::Choices(name, harness::choices(&agent)));
                });
            }
        }
        let current = self.settings.resolved_current(&row);
        let filtered = self.settings.filtered_choices();
        self.settings.choice_sel = filtered.iter().position(|c| c.value == current).unwrap_or(0);
    }

    /// Stores an async choice lookup and re-positions the cursor on the current value if this row is open.
    pub(super) fn got_choices(&mut self, name: String, result: Result<Choices, String>) {
        if self.settings.asking.as_deref() == Some(name.as_str()) {
            self.settings.asking = None;
        }
        self.settings.cache.insert(name, result);
        if let Some(row) = &self.settings.open_row {
            let current = self.settings.resolved_current(row);
            let filtered = self.settings.filtered_choices();
            self.settings.choice_sel = filtered.iter().position(|c| c.value == current).unwrap_or(0);
        }
    }

    /// Saves the selected choice unless unchanged or the agent is busy; changing `model` drops its cache so efforts reload.
    fn choose_setting(&mut self, choice_idx: usize) {
        let Some(row) = self.settings.open_row.clone() else { return };
        let filtered = self.settings.filtered_choices();
        let Some(picked) = filtered.get(choice_idx).cloned() else { return };
        if picked.value == self.settings.resolved_current(&row) {
            self.settings.open_row = None;
            self.settings.filter.clear();
            self.settings.choice_sel = 0;
            self.settings.choice_scroll = 0;
            return;
        }
        let (agent, key, label) = self.settings.row_target(&row);
        let agent_info = agent.map(|a| (a.name.clone(), a.title()));
        if let Some((ref name, ref title)) = agent_info {
            let card = desk().card(name);
            let st_disk = data::state(name, &card, now()).0;
            let st_shown = self.shown.card(name).map(|c| data::state(name, c, now()).0).unwrap_or_default();
            if let Some(st) = [st_disk, st_shown].into_iter().find(|st| matches!(st.as_str(), "RUNNING" | "WAITING" | "BLOCKED")) {
                self.settings.open_row = None;
                self.settings.filter.clear();
                self.say(format!("Can't change {label}: {title} is {st}."), FLASH);
                return;
            }
        }
        let root = self.settings.root().to_path_buf();
        let value = (!picked.value.is_empty()).then_some(picked.value.as_str());
        let saved = Settings::set_value(&root, agent_info.as_ref().map(|(n, _)| n.as_str()), key, value);
        self.settings.open_row = None;
        self.settings.filter.clear();
        self.settings.choice_sel = 0;
        self.settings.choice_scroll = 0;
        match saved {
            Ok(new_settings) => {
                if key == "model"
                    && let Some((ref name, _)) = agent_info
                {
                    self.settings.cache.remove(name);
                }
                self.settings.settings = Some(new_settings);
                let who = agent_info.as_ref().map_or("Team".into(), |(_, t)| t.clone());
                self.say(format!("Saved {who} {label}: {}.", picked.name), FLASH);
            }
            Err(e) => self.say(e, FLASH),
        }
    }

    pub(super) fn settings_key(&mut self, key: Key) {
        let hit = |hits: &[(usize, usize, usize, usize)], x, y| {
            hits.iter().find(|(row, from, to, _)| y == *row && (*from..=*to).contains(&x)).map(|(_, _, _, i)| *i)
        };
        if self.settings.open_row.is_some() {
            let count = self.settings.filtered_choices().len();
            match key {
                Key::Esc => {
                    self.settings.open_row = None;
                    self.settings.filter.clear();
                    self.settings.choice_sel = 0;
                    self.settings.choice_scroll = 0;
                }
                Key::Up | Key::WheelUp => self.settings.choice_sel = self.settings.choice_sel.saturating_sub(1),
                Key::Down | Key::WheelDown if count > 0 => {
                    self.settings.choice_sel = (self.settings.choice_sel + 1).min(count - 1);
                }
                Key::PageUp => self.settings.choice_sel = self.settings.choice_sel.saturating_sub(10),
                Key::PageDown if count > 0 => self.settings.choice_sel = (self.settings.choice_sel + 10).min(count - 1),
                Key::Home => self.settings.choice_sel = 0,
                Key::End if count > 0 => self.settings.choice_sel = count - 1,
                Key::Backspace => {
                    self.settings.filter.pop();
                    self.settings.choice_sel = 0;
                    self.settings.choice_scroll = 0;
                }
                Key::Ctrl('u') => {
                    self.settings.filter.clear();
                    self.settings.choice_sel = 0;
                    self.settings.choice_scroll = 0;
                }
                Key::Char(c) if !c.is_control() => {
                    self.settings.filter.push(c);
                    self.settings.choice_sel = 0;
                    self.settings.choice_scroll = 0;
                }
                Key::Paste(text) => {
                    let clean = clean_paste(&text);
                    if !clean.is_empty() {
                        self.settings.filter.push_str(&clean);
                        self.settings.choice_sel = 0;
                        self.settings.choice_scroll = 0;
                    }
                }
                Key::Enter => self.choose_setting(self.settings.choice_sel),
                Key::Click(x, y) => {
                    if let Some(i) = hit(&self.settings.row_hits, x, y) {
                        self.choose_setting(i);
                    }
                }
                _ => {}
            }
            return;
        }
        let count = self.settings.rows().len();
        match key {
            Key::Esc | Key::Char('s' | 'S') => self.toggle_settings(),
            Key::Up | Key::WheelUp => self.settings.row = self.settings.row.saturating_sub(1),
            Key::Down | Key::WheelDown if count > 0 => self.settings.row = (self.settings.row + 1).min(count - 1),
            Key::Enter => self.open_setting_row(self.settings.row),
            Key::Click(x, y) => {
                if let Some(i) = hit(&self.settings.row_hits, x, y) {
                    self.open_setting_row(i);
                }
            }
            _ => {}
        }
    }
}

/// Draws either the open choice picker or the summary table, recording clickable rows in `row_hits`.
pub(super) fn settings_pane(app: &mut App, s: &mut Screen, area: Area) {
    let Area { x, y, width, height } = area;
    if height < 5 || width < 24 {
        return;
    }
    frame(s, area, false);
    let end = x + width - 1;
    let close = "[ close ]";
    let close_at = end.checked_sub(1 + text_width(close));
    let title_end = close_at.unwrap_or(end).saturating_sub(2).max(x + 2);
    let after = s.put(x + 2, y, title_end, " SETTINGS ", Style::WHITE);
    if let Some(at) = close_at.filter(|at| *at > after) {
        s.put(at - 1, y, end, " ", Style::TEXT);
        s.put(at, y, end, close, Style::BRIGHT);
        s.put(at + text_width(close), y, end, " ", Style::TEXT);
        app.close_settings_button = Some((y, at, at + text_width(close) - 1));
    }
    let (ix, iy, iw, ih) = (x + 2, y + 1, width.saturating_sub(4), height.saturating_sub(2));
    if let Some(open) = app.settings.open_row.clone() {
        let (agent, _, label) = app.settings.row_target(&open);
        let group = agent.map_or("TEAM".into(), |a| a.name.to_uppercase());
        let (all, asking, err) = app.settings.open_choices();
        let cur = app.settings.resolved_current(&open);
        let mut head = vec![piece(Style::BRIGHT, format!("{group}  {label}"))];
        if asking.is_none() {
            if app.settings.filter.is_empty() {
                head.push(piece(Style::DIM, "   type to narrow down"));
            } else {
                head.push(piece(Style::DIM, "   filter: "));
                head.push(piece(Style::WHITE, clean(&app.settings.filter)));
                head.push(piece(Style::CURSOR, " "));
            }
        }
        s.spans(ix, iy, ix + iw, &head);
        if let Some(msg) = asking {
            if ih >= 2 {
                s.put(ix, iy + 1, ix + iw, &clip(&clean(&msg), iw), Style::DIM);
            }
            return;
        }
        if let Some(e) = &err
            && all.is_empty()
        {
            for (i, line) in wrap(&clean(e), iw.max(2)).into_iter().take(ih.saturating_sub(1)).enumerate() {
                s.put(ix, iy + 1 + i, ix + iw, &line, Style::BAD);
            }
            return;
        }
        let mut row_y = iy + 1;
        if let Some(e) = &err
            && row_y < iy + ih
        {
            s.put(ix, row_y, ix + iw, &clip(&clean(e), iw), Style::WARN);
            row_y += 1;
        }
        if row_y < iy + ih {
            s.fill(x, row_y, end, '─', Style::LINE);
            s.put(x, row_y, end, "├", Style::LINE);
            s.put(end, row_y, end + 1, "┤", Style::LINE);
            row_y += 1;
        }
        let page = (iy + ih).saturating_sub(row_y);
        let filtered = app.settings.filtered_choices();
        if filtered.is_empty() {
            if page > 0 {
                s.put(ix, row_y, ix + iw, "(no matches)", Style::DIM);
            }
            return;
        }
        app.settings.choice_sel = app.settings.choice_sel.min(filtered.len() - 1);
        keep_visible(app.settings.choice_sel, &mut app.settings.choice_scroll, page);
        for (vis, (i, c)) in filtered.iter().enumerate().skip(app.settings.choice_scroll).take(page).enumerate() {
            let sel = i == app.settings.choice_sel;
            let is_cur = c.value == cur;
            let mut line = vec![
                piece(if sel { Style::ACCENT } else { Style::TEXT }, if sel { "▶ " } else { "  " }),
                piece(if is_cur { Style::GOOD } else { Style::TEXT }, if is_cur { "✓ " } else { "  " }),
                piece(if sel { Style::WHITE } else { Style::TEXT }, clean(&c.name)),
            ];
            // Suppress repeating the raw value when the label already notes it's missing from the harness list.
            if !c.value.is_empty() && c.value != c.name && !c.name.ends_with("'s list)") {
                line.push(piece(Style::DIM, format!("  {}", clean(&c.value))));
            }
            s.spans(ix, row_y + vis, ix + iw, &line);
            app.settings.row_hits.push((row_y + vis, x + 1, end - 1, i));
        }
        return;
    }
    let rows = app.settings.rows();
    let footer_h = usize::from(ih >= 2);
    let page = ih.saturating_sub(footer_h);
    if !rows.is_empty() {
        app.settings.row = app.settings.row.min(rows.len() - 1);
        keep_visible(app.settings.row, &mut app.settings.list_scroll, page);
        let group_w = rows
            .iter()
            .filter_map(|r| app.settings.row_target(r).0.map(|a| text_width(&a.name.to_uppercase())))
            .max()
            .unwrap_or(4)
            .max(4)
            .min(iw / 3);
        let field_w = 8;
        for (vis, (i, r)) in rows.iter().enumerate().skip(app.settings.list_scroll).take(page).enumerate() {
            let (agent, _, label) = app.settings.row_target(r);
            let show_group = vis == 0 || matches!(r, SettingRow::Model(_) | SettingRow::Lead);
            let group = if show_group { agent.map_or("TEAM".into(), |a| a.name.to_uppercase()) } else { String::new() };
            let gpad = " ".repeat(group_w.saturating_sub(text_width(&group)));
            let fpad = " ".repeat(field_w - text_width(label));
            let val = clean(&app.settings.display_value(r));
            let sel = i == app.settings.row;
            let val_style = if app.settings.current_value(r).is_empty() {
                Style::DIM
            } else if sel {
                Style::WHITE
            } else {
                Style::TEXT
            };
            let line = vec![
                piece(if sel { Style::ACCENT } else { Style::TEXT }, if sel { "▶ " } else { "  " }),
                piece(if sel { Style::WHITE } else { Style::BRIGHT }, format!("{group}{gpad}   ")),
                piece(if sel { Style::BRIGHT } else { Style::TEXT }, format!("{label}{fpad}   ")),
                piece(val_style, val),
            ];
            s.spans(ix, iy + vis, ix + iw, &line);
            app.settings.row_hits.push((iy + vis, x + 1, end - 1, i));
        }
    }
    if footer_h > 0 {
        let note = format!("Everything else is in {}", app.settings.root().join("settings.json").display());
        s.put(ix, iy + ih - 1, ix + iw, &clip(&clean(&note), iw), Style::DIM);
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::data::Snapshot;
    use super::super::view;
    use super::*;
    use crate::clock;
    use crate::desk::Card;

    pub(in crate::board) fn settings_app(width: usize, settings: Settings) -> App {
        let card = |state: &str, note: &str| {
            let mut c = Card::default();
            c.set("state", state);
            c.set("updated", clock::iso_now());
            c.set("note", note);
            c
        };
        let mut cards = vec![("group".into(), card("GROUP", "Everyone sees it."))];
        for a in &settings.agents {
            cards.push((a.name.clone(), card("IDLE", "Waiting for you")));
        }
        let mut app = App { width, ..App::default() };
        app.settings.settings = Some(settings);
        app.look(Snapshot { cards, watcher: Some(2.0), ..Snapshot::default() });
        app
    }

    #[test]
    fn settings_screen_opens_closes_navigates_and_blocks_board_keys() {
        let s = Settings::from(
            r#"{"owner":"Alex","lead":"claude","reviewer":"checker","agents":[
                {"name":"claude","harness":"claude"},
                {"name":"qwen","harness":"hermes","model":"own:alpha-1"},
                {"name":"checker","harness":"hermes","effort":"high"}
            ]}"#,
        )
        .unwrap();
        let mut app = settings_app(200, s);
        let mut screen = Screen::new(200, 40);
        view::draw(&mut app, &mut screen);
        assert!(screen.text().contains("[ settings ]") && screen.text().contains("s settings"));
        let (row, from, _) = app.settings_button.expect("settings button");

        // Open by button, verify rows and footer, ensure other letter keys do nothing.
        app.key(Key::Click(from, row));
        assert!(app.show_settings);
        assert!(!app.key(Key::Char('q')));
        assert!(!app.key(Key::Char('j')));
        assert!(!app.key(Key::Char('c')));
        view::draw(&mut app, &mut screen);
        let text = screen.text();
        for part in [
            "SETTINGS",
            "[ close ]",
            "CLAUDE",
            "what Claude Code uses",
            "QWEN",
            "own:alpha-1",
            "what Hermes uses",
            "CHECKER",
            "TEAM",
            "Lead",
            "Reviewer",
            "Everything else is in ",
        ] {
            assert!(text.contains(part), "missing {part} in:\n{text}");
        }

        // Close by [ close ] button, reopen by 's', close by Esc.
        let (crow, cfrom, _) = app.close_settings_button.expect("close button");
        app.key(Key::Click(cfrom, crow));
        assert!(!app.show_settings);
        app.key(Key::Char('s'));
        assert!(app.show_settings);
        app.key(Key::Esc);
        assert!(!app.show_settings);

        // Narrow window replaces the full area under header.
        let mut narrow = settings_app(90, app.settings.current().clone());
        let mut ns = Screen::new(90, 30);
        narrow.key(Key::Char('s'));
        view::draw(&mut narrow, &mut ns);
        assert!(ns.text().contains("SETTINGS") && !ns.text().contains("CHAT //"));
    }

    #[test]
    fn settings_screen_filters_saves_refuses_busy_and_keeps_state() {
        let temp = crate::desk::Temp::new();
        let json = r#"{
  "owner": "Alex",
  "lead": "claude",
  "reviewer": "qwen",
  "agents": [
    {"name": "claude", "harness": "claude"},
    {"name": "qwen", "harness": "hermes", "model": "own:alpha-1"}
  ]
}
"#;
        std::fs::write(temp.0.join("settings.json"), json).unwrap();
        let loaded = Settings::read(&temp.0).unwrap();
        let mut app = settings_app(180, loaded);
        app.settings.root = Some(temp.0.clone());
        app.show_settings = true;
        app.settings.cache.insert(
            "qwen".into(),
            Ok(Choices {
                models: vec![
                    Choice { value: "own:alpha-1".into(), name: "Alpha One".into() },
                    Choice { value: "own:beta-2".into(), name: "Beta Two".into() },
                ],
                efforts: vec![Choice { value: "high".into(), name: "high".into() }],
                default_model: None,
                current_model: Some("own:alpha-1".into()),
                current_effort: None,
                model_error: None,
            }),
        );

        // Choose Qwen -> Model (index 2), narrow down to "beta", undo one char with Backspace, save.
        app.key(Key::Down);
        app.key(Key::Down);
        app.key(Key::Enter);
        assert_eq!(app.settings.open_row, Some(SettingRow::Model(1)));
        assert_eq!(app.settings.choice_sel, 1, "starts on current model, not 'what Hermes uses'");
        assert!(!app.can_restart(), "deferred while choices open");
        for c in "betz".chars() {
            app.key(Key::Char(c));
        }
        assert!(app.settings.filtered_choices().is_empty());
        app.key(Key::Backspace);
        let filtered = app.settings.filtered_choices();
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].value, "own:beta-2");
        app.key(Key::Enter);
        assert!(app.settings.open_row.is_none());
        assert!(app.can_restart());
        assert!(!app.settings.cache.contains_key("qwen"), "model change invalidates cache");
        let saved = std::fs::read_to_string(temp.0.join("settings.json")).unwrap();
        assert!(saved.contains("own:beta-2") && temp.0.join("settings.json.bak").is_file());

        // Refuse change while agent is RUNNING (re-populate cache since model change invalidated it).
        app.settings.cache.insert(
            "qwen".into(),
            Ok(Choices {
                models: vec![Choice { value: "own:alpha-1".into(), name: "Alpha One".into() }],
                efforts: Vec::new(),
                default_model: None,
                current_model: None,
                current_effort: None,
                model_error: None,
            }),
        );
        if let Some((_, card)) = app.shown.cards.iter_mut().find(|(n, _)| n == "qwen") {
            card.set("state", "RUNNING");
        }
        app.open_setting_row(2);
        app.choose_setting(0);
        assert!(app.flash.as_ref().unwrap().0.contains("RUNNING"));
        assert!(std::fs::read_to_string(temp.0.join("settings.json")).unwrap().contains("own:beta-2"));
        // Typing 'q' or 's' in choices narrows the filter instead of quitting or closing.
        app.open_setting_row(2);
        app.key(Key::Char('s'));
        app.key(Key::Char('q'));
        assert!(app.show_settings && app.settings.open_row.is_some() && app.settings.filter == "sq");

        // Claude Code is asked asynchronously like ACP agents, and its default resolved model shows only in choices.
        // Leave `tell` unset so this unit test doesn't spawn the real `claude` binary.
        app.settings.cache.remove("claude");
        app.open_setting_row(0); // claude model
        let (loading, asking, err) = app.settings.open_choices();
        assert!(loading.is_empty() && err.is_none() && asking.as_deref() == Some("asking Claude Code..."));
        app.settings.asking = Some("claude".into());
        app.got_choices(
            "claude".into(),
            Ok(Choices {
                models: vec![Choice { value: "big".into(), name: "Big 2".into() }],
                efforts: Vec::new(),
                default_model: Some("demo-big-2".into()),
                current_model: None,
                current_effort: None,
                model_error: None,
            }),
        );
        assert!(app.settings.asking.is_none());
        let (claude_models, _, _) = app.settings.open_choices();
        assert_eq!(claude_models[0].name, "what Claude Code uses (demo-big-2)");
        assert_eq!(claude_models[1].value, "big");
        assert_eq!(app.settings.display_value(&SettingRow::Model(0)), "what Claude Code uses");
        app.open_setting_row(app.settings.rows().len() - 1); // reviewer
        let (reviewers, _, _) = app.settings.open_choices();
        assert_eq!(reviewers[0].name, "nobody");
        assert!(reviewers.iter().any(|c| c.value == "qwen"));

        // Restart state preserves chosen card, thinking pane, settings screen, row, and flash message with time left.
        app.chosen = "qwen".into();
        app.show_thinking = true;
        app.show_settings = true;
        app.settings.row = 3;
        app.say("Saved Qwen Model: Beta Two.", 8.0);
        app.writing = Some("draft".into());
        assert!(!app.can_restart());
        let enc = app.encode_state();
        let mut fresh = settings_app(180, Settings::read(&temp.0).unwrap());
        fresh.apply_state(&enc);
        assert_eq!((fresh.chosen.as_str(), fresh.show_thinking, fresh.show_settings, fresh.settings.row), ("qwen", true, true, 3));
        let (msg, until) = fresh.flash.as_ref().expect("flash preserved");
        assert_eq!(msg, "Saved Qwen Model: Beta Two.");
        assert!(*until > now() && *until <= now() + 8.5);
    }

    #[test]
    fn settings_screen_recognizes_short_tail_and_missing_values() {
        let temp = crate::desk::Temp::new();
        let json = r#"{
  "owner": "Alex",
  "lead": "claude",
  "agents": [
    {"name": "claude", "harness": "claude"},
    {"name": "qwen", "harness": "hermes", "model": "alpha-1", "effort": "HIGH"}
  ]
}
"#;
        std::fs::write(temp.0.join("settings.json"), json).unwrap();
        let mut app = settings_app(180, Settings::read(&temp.0).unwrap());
        app.settings.root = Some(temp.0.clone());
        app.show_settings = true;

        // Open Qwen -> Model while choices are not cached yet, then deliver choices arriving asynchronously.
        app.open_setting_row(2);
        app.got_choices(
            "qwen".into(),
            Ok(Choices {
                models: vec![
                    Choice { value: "own:alpha-1".into(), name: "Alpha One".into() },
                    Choice { value: "own:beta-2".into(), name: "Beta Two".into() },
                ],
                efforts: vec![Choice { value: "low".into(), name: "Low".into() }, Choice { value: "high".into(), name: "High".into() }],
                default_model: None,
                current_model: Some("own:alpha-1".into()),
                current_effort: Some("high".into()),
                model_error: None,
            }),
        );
        // Matched full value gets check mark and initial selection.
        assert_eq!(app.settings.choice_sel, 1);
        let mut screen = Screen::new(180, 40);
        view::draw(&mut app, &mut screen);
        let text = screen.text();
        assert!(text.contains("▶ ✓ Alpha One") && !text.contains("▶ ✓ what Hermes uses"), "{text}");

        // Choosing the already-current model changes nothing and writes no backup.
        app.key(Key::Enter);
        assert!(app.settings.open_row.is_none());
        assert_eq!(std::fs::read_to_string(temp.0.join("settings.json")).unwrap(), json);
        assert!(!temp.0.join("settings.json.bak").exists());

        // Effort matched via current_effort starts on "high" too.
        app.open_setting_row(3);
        assert_eq!(app.settings.choice_sel, 2);
        view::draw(&mut app, &mut screen);
        assert!(screen.text().contains("▶ ✓ High"), "{}", screen.text());

        // Value not in harness's list gets its own row right after "what Hermes uses", checked and selected.
        let missing_json = json.replacen("\"alpha-1\"", "\"gone-99\"", 1);
        std::fs::write(temp.0.join("settings.json"), &missing_json).unwrap();
        app.settings.settings = Some(Settings::read(&temp.0).unwrap());
        app.settings.cache.insert(
            "qwen".into(),
            Ok(Choices {
                models: vec![Choice { value: "own:alpha-1".into(), name: "Alpha One".into() }],
                efforts: Vec::new(),
                default_model: None,
                current_model: None,
                current_effort: None,
                model_error: Some("no model called gone-99".into()),
            }),
        );
        app.open_setting_row(2);
        assert_eq!(app.settings.choice_sel, 1);
        let (opts, _, _) = app.settings.open_choices();
        assert_eq!(opts[0].name, "what Hermes uses");
        assert_eq!(opts[1].value, "gone-99");
        assert_eq!(opts[1].name, "gone-99 (not in Hermes's list)");
        view::draw(&mut app, &mut screen);
        let text = screen.text();
        assert!(text.contains("▶ ✓ gone-99 (not in Hermes's list)") && !text.contains("list)  gone-99"), "{text}");

        // Choosing that row changes nothing and just goes back.
        app.key(Key::Enter);
        assert!(app.settings.open_row.is_none());
        assert_eq!(std::fs::read_to_string(temp.0.join("settings.json")).unwrap(), missing_json);
    }

    #[test]
    fn settings_screen_fits_in_any_window_with_wide_chars() {
        let s = Settings::from(
            r#"{"owner":"Alex","lead":"claude","reviewer":"qwen","agents":[
                {"name":"claude","harness":"claude","model":"opus"},
                {"name":"qwen","harness":"hermes","model":"own:日本語-model-name-that-is-very-long"}
            ]}"#,
        )
        .unwrap();
        for (width, height) in [(1, 1), (24, 3), (60, 12), (80, 24), (119, 40), (120, 6), (180, 40), (212, 88)] {
            for open in [false, true] {
                let mut app = settings_app(width, s.clone());
                app.show_settings = true;
                if open {
                    app.settings.cache.insert(
                        "qwen".into(),
                        Ok(Choices {
                            models: (0..40).map(|i| Choice { value: format!("own:model-{i}"), name: format!("Model 日本 {i}") }).collect(),
                            efforts: Vec::new(),
                            default_model: None,
                            current_model: None,
                            current_effort: None,
                            model_error: None,
                        }),
                    );
                    app.open_setting_row(2);
                    app.settings.choice_sel = 25;
                }
                let mut screen = Screen::new(width, height);
                view::draw(&mut app, &mut screen);
                assert!(screen.text().lines().count() <= height);
            }
        }
    }

    #[test]
    fn renders_mock_settings_views() {
        let s = Settings::from(
            r#"{"owner":"Alex","lead":"claude","reviewer":"checker","agents":[
                {"name":"claude","harness":"claude"},
                {"name":"qwen","harness":"hermes","model":"custom:local-srv:demo-model-a:q4"},
                {"name":"antigravity","harness":"agy","model":"demo-agy-pro","effort":"high"},
                {"name":"checker","harness":"hermes","model":"custom:open-srv:demo-flash-1"}
            ]}"#,
        )
        .unwrap();
        let mut app = settings_app(212, s);
        app.settings.root = Some(std::path::PathBuf::from("/tmp/bobs-test"));
        app.show_settings = true;
        app.settings.row = 2; // QWEN Model
        let mut screen = Screen::new(212, 88);
        view::draw(&mut app, &mut screen);
        let list_text = screen.text();
        assert!(list_text.contains("SETTINGS") && list_text.contains("QWEN") && list_text.contains("Everything else is in "));

        app.settings.cache.insert(
            "qwen".into(),
            Ok(Choices {
                models: vec![
                    Choice { value: "custom:local-srv:demo-model-a:q4".into(), name: "Demo Model A".into() },
                    Choice { value: "custom:local-srv:demo-model-b:q8".into(), name: "Demo Model B".into() },
                    Choice { value: "custom:cloud-srv:demo-fast-1".into(), name: "Demo Fast 1".into() },
                    Choice { value: "custom:cloud-srv:demo-pro-2".into(), name: "Demo Pro 2".into() },
                ],
                efforts: Vec::new(),
                default_model: None,
                current_model: Some("custom:local-srv:demo-model-a:q4".into()),
                current_effort: None,
                model_error: None,
            }),
        );
        app.open_setting_row(2);
        app.settings.filter = "demo-model".into();
        view::draw(&mut app, &mut screen);
        let choices_text = screen.text();
        assert!(choices_text.contains("filter: demo-model") && choices_text.contains("Demo Model A"));
        assert!(!choices_text.contains("Demo Fast 1"));

        if let Some(dir) = std::env::var_os("BOBS_MOCK_DIR") {
            let dir = std::path::PathBuf::from(dir);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("mock_settings.txt"), format!("{list_text}\n")).unwrap();
            std::fs::write(dir.join("mock_choices.txt"), format!("{choices_text}\n")).unwrap();
        }
    }
}
