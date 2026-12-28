//! Draws the board: the header, the cards on the left, the chat on the right, and the line at the bottom.

use super::App;
use super::add_card::{AddStep, add_pane};
use super::data::{Entry, HistoryStats, Kind, Resources, StreamKind, StreamLine, WEATHER_EVERY, chat, state};
use super::settings_screen::settings_pane;
use crate::agents::{self, Agent};
use crate::agy_quota::{self, AgyQuota, Bucket};
use crate::clock::{self, Local, ago, now, span};
use crate::desk::Card;
use crate::jobs::ASKS;
use crate::models::match_model;
use crate::paths::{desk, places};
use crate::ui::screen::{Screen, Span, Style, clip, text_width};
use crate::ui::wrap::{clean, wrap};
use serde_json::Value;
use std::path::Path;
use std::sync::PoisonError;

/// In a narrower window there's one column.
pub const NARROW: usize = 120;
/// Minimum width to show the thinking pane beside the cards and chat.
pub const WIDE: usize = 180;
const HEADER: usize = 5;
/// Dollars left to spend before the header flags it.
const LOW: f64 = 2.0;

fn style_of(state: &str) -> Style {
    match state {
        "RUNNING" => Style::GOOD,
        "WAITING" => Style::WARN,
        "BLOCKED" => Style::ASK,
        "ERROR" | "STALE" => Style::BAD,
        "DONE" => Style::DONE,
        "IDLE" => Style::DIM,
        "GROUP" => Style::AGENT,
        _ => Style::TEXT,
    }
}

fn badge(state: &str) -> &str {
    if state == "GROUP" { "BROADCAST" } else { state }
}

pub fn capitalized(name: &str) -> String {
    let mut letters = name.chars();
    letters.next().map_or(String::new(), |c| c.to_uppercase().collect::<String>() + letters.as_str())
}

fn length(spans: &[Span]) -> usize {
    spans.iter().map(|(_, t)| text_width(t)).sum()
}

pub(super) fn piece(style: Style, text: impl Into<String>) -> Span {
    (style, text.into())
}

fn gigabytes(bytes: u64) -> f64 {
    bytes as f64 / f64::from(1 << 30)
}

fn used_of((used, total): (u64, u64)) -> String {
    format!("{:.1}/{:.0}G", gigabytes(used), gigabytes(total))
}

/// The pieces with a separator between them.
fn joined(rows: Vec<Vec<Span>>, between: &Span) -> Vec<Span> {
    let mut out = Vec::new();
    for (i, row) in rows.into_iter().enumerate() {
        if i > 0 {
            out.push(between.clone());
        }
        out.extend(row);
    }
    out
}

pub fn draw(app: &mut App, s: &mut Screen) {
    s.clear();
    // Clear hitboxes every frame because pane visibility and row positions change with window size.
    app.clear_button = None;
    app.thinking_button = None;
    app.close_thinking_button = None;
    app.settings_button = None;
    app.close_settings_button = None;
    app.settings.row_hits.clear();
    app.add_button = None;
    app.close_add_button = None;
    app.add.row_hits.clear();
    if s.height < 3 || s.width < 24 {
        return;
    }
    let time = now();
    let narrow = s.width < NARROW;
    app.full_chat &= narrow;
    header(app, s, time);
    s.fill(0, HEADER, s.width, '═', if narrow { Style::HELP } else { Style::ACCENT });
    let top = HEADER + 1;
    let room = (s.height - 1).saturating_sub(top);
    // Add-card takes precedence over settings, which takes precedence over the chat pane.
    let draw_right = |app: &mut App, s: &mut Screen, area: Area| {
        if app.show_add {
            add_pane(app, s, area);
        } else if app.show_settings {
            settings_pane(app, s, area);
        } else {
            pane(app, s, area, time);
        }
    };
    if narrow && (app.show_settings || app.show_add) {
        draw_right(app, s, Area { x: 0, y: top, width: s.width, height: room });
    } else if narrow && app.full_chat {
        pane(app, s, Area { x: 0, y: top, width: s.width, height: room }, time);
    } else if narrow {
        column(app, s, Area { x: 0, y: top, width: s.width, height: room }, false, false, time);
    } else if s.width >= WIDE && app.show_thinking {
        let left = (s.width * 29 / 100).clamp(56, 70);
        let rest = s.width - left - 2;
        let chat_w = (rest * 54 / 100).max(52);
        let think_w = rest - chat_w;
        column(app, s, Area { x: 0, y: top, width: left, height: room }, true, true, time);
        draw_right(app, s, Area { x: left + 1, y: top, width: chat_w, height: room });
        thinking_pane(app, s, Area { x: left + 1 + chat_w + 1, y: top, width: think_w, height: room });
    } else {
        let left = (s.width * 37 / 100).min(s.width - 50).max(60);
        column(app, s, Area { x: 0, y: top, width: left, height: room }, true, false, time);
        draw_right(app, s, Area { x: left + 1, y: top, width: s.width - left - 1, height: room });
    }
    bottom(app, s, narrow, time);
}

/// Screen rectangle in terminal columns and rows.
#[derive(Clone, Copy)]
pub(super) struct Area {
    pub(super) x: usize,
    pub(super) y: usize,
    pub(super) width: usize,
    pub(super) height: usize,
}

// ---- the header: clock, weather, jobs with the time left, how busy the desktop is, and what needs you ----

fn header(app: &mut App, s: &mut Screen, time: f64) {
    let on = app.shown.watcher_is_on();
    let clock = Local::at(time as i64);
    let left = [piece(Style::WHITE, " BOBS"), piece(Style::DIM, format!("  ·  {}", places().settings.computer))];
    let watcher = if on { piece(Style::GOOD, "● watcher on") } else { piece(Style::BAD, "● watcher OFF") };
    let right = [watcher, piece(Style::TEXT, format!("   {}  ", clock.day())), piece(Style::WHITE, format!("{} ", clock.clock_seconds()))];
    let end = s.width - 1;
    let after = s.spans(0, 0, s.width, &left);
    if let Some(x) = end.checked_sub(length(&right)).filter(|x| *x > after + 2) {
        s.spans(x, 0, s.width, &right);
        let btn = "[ settings ]";
        let btn_w = text_width(btn);
        if let Some(bx) = x.checked_sub(btn_w + 3).filter(|bx| *bx > after + 2) {
            s.put(bx, 0, end, btn, if app.show_settings { Style::ACCENT } else { Style::BRIGHT });
            app.settings_button = Some((0, bx, bx + btn_w - 1));
            // Place [ add card ] to the left so [ settings ] keeps priority when header room is tight.
            let abtn = "[ add card ]";
            let abtn_w = text_width(abtn);
            if let Some(ax) = bx.checked_sub(abtn_w + 2).filter(|ax| *ax > after + 2) {
                s.put(ax, 0, end, abtn, if app.show_add { Style::ACCENT } else { Style::BRIGHT });
                app.add_button = Some((0, ax, ax + abtn_w - 1));
            }
        }
    }
    for (y, row) in [weather(app, time), jobs(app, time), system(app), needs(app, time)].iter().enumerate() {
        s.spans(0, y + 1, end, row);
    }
}

fn weather(app: &App, time: f64) -> Vec<Span> {
    let mut row = vec![piece(Style::DIM, " WEATHER  ")];
    if places().settings.weather.trim().is_empty() {
        row.push(piece(Style::DIM, "off (set \"weather\" in settings.json)"));
        return row;
    }
    let online = app.online.lock().unwrap_or_else(PoisonError::into_inner);
    let Some(w) = &online.weather else {
        let why = online.weather_error.as_ref().map_or("loading…".into(), |e| format!("unavailable ({})", clip(&clean(e), 60)));
        row.push(piece(Style::DIM, why));
        return row;
    };
    let get = |name: &str| match &w[name] {
        Value::String(text) => clean(text),
        other => other.to_string(),
    };
    let (temp_u, wind_u) = if w["us"].as_bool().unwrap_or(false) { ("F", "mph") } else { ("C", "km/h") };
    row.extend([
        piece(Style::BRIGHT, format!("{}°{temp_u} {}", get("temp"), get("desc"))),
        piece(Style::TEXT, format!("  feels {}°  ·  today {}–{}°", get("feels"), get("lo"), get("hi"))),
        piece(Style::TEXT, format!("  ·  rain {}%  ·  wind {} {wind_u}", get("rain"), get("wind"))),
        piece(Style::DIM, format!("  ·  {}", get("place"))),
    ]);
    let age = time - w["_at"].as_f64().unwrap_or(0.0);
    if age > 2.0 * WEATHER_EVERY {
        row.push(piece(Style::DIM, format!(" (as of {} ago)", span(age))));
    }
    row
}

fn jobs(app: &App, time: f64) -> Vec<Span> {
    let one = |(name, card): &(String, Card)| {
        let (state, _) = state(name, card, time);
        if card.get("job").is_empty() || !matches!(state.as_str(), "RUNNING" | "WAITING" | "BLOCKED" | "STALE") {
            return None;
        }
        let at = |key: &str| crate::clock::parse_iso(card.get(key)).map(|t| t as f64);
        let elapsed = at("started").map(|t| time - t);
        let (chunk, of): (u32, u32) = (card.get("chunk").parse().unwrap_or(0), card.get("chunks").parse().unwrap_or(0));
        let done = f64::from(chunk) - if state == "RUNNING" { 0.5 } else { 0.0 };
        // Without an estimate, it's the average chunk so far.
        let from_chunks = elapsed.filter(|_| of > 0 && done > 0.0).map(|e| e / done * (f64::from(of) - done));
        let left = at("eta").map(|t| t - time).or(from_chunks);
        let mut row = vec![
            piece(Style::BRIGHT, format!("{} ", capitalized(name))),
            piece(Style::TEXT, format!("{} ", clean(card.get("job")))),
            piece(style_of(&state), badge(&state)),
        ];
        if chunk > 0 {
            row.push(piece(Style::DIM, format!("  ch {chunk}{}", if of > 0 { format!("/{of}") } else { String::new() })));
        }
        if let Some(elapsed) = elapsed {
            row.push(piece(Style::DIM, format!("  {} in", span(elapsed.max(0.0)))));
        }
        match left {
            Some(left) if left > 0.0 => row.push(piece(Style::ACCENT, format!("  ~{} left", span(left)))),
            Some(_) => row.push(piece(Style::ACCENT, "  overdue")),
            None if elapsed.is_some() => row.push(piece(Style::DIM, "  (no estimate)")),
            None => {}
        }
        Some(row)
    };
    let all: Vec<Vec<Span>> = app.shown.cards.iter().skip(1).filter_map(one).collect();
    let mut row = vec![piece(Style::DIM, " JOBS     ")];
    if all.is_empty() {
        row.push(piece(Style::TEXT, "nothing running"));
    }
    row.extend(joined(all, &piece(Style::LINE, "   │   ")));
    row
}

fn system(app: &App) -> Vec<Span> {
    let r = &app.shown.resources;
    let online = app.online.lock().unwrap_or_else(PoisonError::into_inner);
    let mut all = Vec::new();
    let mut text = |t: String| all.push(vec![piece(Style::TEXT, t)]);
    if let Some(cpu) = r.cpu {
        text(format!("CPU {cpu:.0}%"));
    }
    if let Some(memory) = r.memory {
        text(format!("RAM {}", used_of(memory)));
    }
    for g in &r.gpus {
        if let Some(busy) = g.busy {
            text(format!("GPU {busy}%"));
        }
        if let Some(mem) = g.memory {
            text(format!("VRAM {}", used_of(mem)));
        }
    }
    if let Some(free) = r.disk {
        text(format!("disk {:.1}T free", gigabytes(free) / 1024.0));
    }
    match &online.agy_quota {
        Some(Ok(quota)) => {
            let style = if quota.is_low() { Style::BAD } else { Style::GOOD };
            all.push(vec![piece(Style::TEXT, "Antigravity "), piece(style, quota.summary())]);
        }
        Some(Err(err)) => {
            let short = if err.is_empty() { "unreachable".into() } else { clip(&clean(err), 40) };
            all.push(vec![piece(Style::TEXT, "Antigravity "), piece(Style::BAD, short)]);
        }
        None => {}
    }
    match &online.model_server {
        Some(Ok(server)) => {
            let label = format!("{} ", server.label());
            let loaded: Vec<&str> = server.models.iter().filter(|m| m.state == "loaded").map(|m| m.id.as_str()).collect();
            if !loaded.is_empty() {
                all.push(vec![piece(Style::TEXT, label), piece(Style::GOOD, format!("up, {}", clean(&loaded.join(", "))))]);
            } else if let Some(loading) = server.models.iter().find(|m| m.state == "loading") {
                all.push(vec![piece(Style::TEXT, label), piece(Style::ACCENT, format!("loading {}", clean(&loading.id)))]);
            } else {
                all.push(vec![piece(Style::TEXT, label), piece(Style::BAD, "up, no model loaded")]);
            }
        }
        Some(Err(_)) => all.push(vec![piece(Style::TEXT, "model server "), piece(Style::BAD, "OFF")]),
        None => {}
    }
    match &online.credit {
        Some(Ok(credit)) => {
            let mut money = credit.balance.map_or("balance unknown".into(), |b| format!("${b:.2} left of ${} loaded", credit.loaded));
            if let Some((left, budget, _)) = &credit.budget {
                money += &format!(", ${left:.2} of ${budget}/mo budget");
            }
            let low = credit.spendable().is_some_and(|s| s < LOW);
            all.push(vec![piece(Style::TEXT, "OpenRouter "), piece(if low { Style::BAD } else { Style::GOOD }, money)]);
        }
        Some(Err(_)) => all.push(vec![piece(Style::TEXT, "OpenRouter "), piece(Style::BAD, "unreachable")]),
        None => {}
    }
    let (active, new) = app.shown.lessons;
    all.push(vec![piece(Style::TEXT, format!("lessons {active} active{}", if new > 0 { format!(", {new} new") } else { String::new() }))]);
    let mut row = vec![piece(Style::DIM, " SYSTEM   ")];
    row.extend(joined(all, &piece(Style::DIM, "  ·  ")));
    row
}

fn needs(app: &App, time: f64) -> Vec<Span> {
    let mut all = Vec::new();
    for (name, card) in app.shown.cards.iter().skip(1) {
        let (state, _) = state(name, card, time);
        if matches!(state.as_str(), "BLOCKED" | "ERROR" | "STALE") {
            let note = piece(Style::TEXT, format!(": {}", clip(&clean(card.get("note")), 60)));
            all.push(vec![piece(style_of(&state), format!("{} {state}", capitalized(name))), note]);
        } else if state == "RUNNING" && card.get("note").starts_with(ASKS) {
            all.push(vec![piece(Style::ASK, format!("{} {}", capitalized(name), clip(&clean(card.get("note")), 100)))]);
        }
    }
    let mut bad = |text: String| all.push(vec![piece(Style::BAD, text)]);
    if !app.shown.watcher_is_on() {
        bad("watcher is off (bobs service on, or bobs watch)".into());
    }
    let online = app.online.lock().unwrap_or_else(PoisonError::into_inner);
    if matches!(online.model_server, Some(Err(_))) {
        let who = agents::names(agents::all().iter().filter(|a| a.local));
        bad(if who.is_empty() { "model server is closed".into() } else { format!("model server is closed, so {who} can't work") });
    }
    if let Some(left) = online.credit.as_ref().and_then(|c| c.as_ref().ok()?.spendable()).filter(|l| *l < LOW) {
        bad(format!("OpenRouter money is low (${left:.2} left to spend)"));
    }
    let low = online.agy_quota.as_ref().and_then(|q| q.as_ref().ok()).map(AgyQuota::low_gemini).unwrap_or_default();
    if !low.is_empty() {
        let parts: Vec<String> = low
            .iter()
            .map(|b| {
                let pct = b.remaining_fraction.clamp(0.0, 1.0) * 100.0;
                let reset = b.reset_label().map_or(String::new(), |r| format!(", resets {r}"));
                format!("{} {pct:.1}% left{reset}", b.window_label())
            })
            .collect();
        bad(format!("Antigravity Gemini quota is low ({})", parts.join(", ")));
    }
    let mut row = vec![piece(Style::DIM, " NEEDS YOU ")];
    if all.is_empty() {
        row.push(piece(Style::GOOD, "✓ nothing"));
    }
    row.extend(joined(all, &piece(Style::LINE, "   │   ")));
    row
}

// ---- the cards ----

fn column(app: &App, s: &mut Screen, area: Area, telemetry: bool, show_stats: bool, time: f64) {
    let cards = &app.shown.cards;
    let chosen = app.chosen_index();
    let inner = area.width.saturating_sub(4);
    let wanted: Vec<usize> = cards
        .iter()
        .map(|(name, card)| {
            let note = wrap(&clean(or_dash(card.get("note"))), inner.max(12)).len().clamp(1, 3);
            if show_stats {
                let extra = if name == "group" {
                    group_stats_rows(app, inner, time).len()
                } else {
                    let top = if agents::named(name).is_some() { 2 } else { 0 } + 1;
                    let stats = agent_stats_rows(app, name, card, agents::named(name), inner, 6, time).len();
                    top + stats
                };
                note + extra
            } else {
                let activity = app.shown.activity.get(name).map_or(0, Vec::len);
                note + 1 + if agents::named(name).is_some() { 2 } else { 0 } + (activity + 1).min(4)
            }
        })
        .collect();
    let (first, heights, spare) = share(&wanted, area.height, chosen, telemetry);
    let mut y = area.y;
    for (i, height) in heights.iter().enumerate() {
        draw_card(app, s, Area { y, height: *height, ..area }, first + i, show_stats, time);
        y += height;
    }
    if spare >= 4 {
        draw_telemetry(app, s, Area { y: area.y + area.height - spare, height: spare, ..area }, time);
    }
}

fn or_dash(text: &str) -> &str {
    if text.is_empty() { "-" } else { text }
}

/// Share the rows between the cards. Returns the first card that's shown, their heights, and the rows for the telemetry box.
fn share(wanted: &[usize], rows: usize, chosen: usize, telemetry: bool) -> (usize, Vec<usize>, usize) {
    let n = wanted.len();
    if n == 0 || rows < 3 {
        return (0, Vec::new(), 0);
    }
    let mut spare = if telemetry && rows >= n * 8 + 7 { 5 } else { 0 };
    let rows = rows - spare;
    // Too many cards: show those around the chosen one.
    let shown = n.min(rows / 3).max(1);
    let first = chosen.saturating_sub(shown / 2).min(n - shown);
    let mut heights = vec![3; shown];
    let mut left = rows.saturating_sub(3 * shown);
    let sel = chosen - first;
    let mut grow = |heights: &mut Vec<usize>, i: usize, to: usize| {
        let more = left.min(to.saturating_sub(heights[i]));
        heights[i] += more;
        left -= more;
        more > 0
    };
    for i in (0..shown).filter(|i| *i != sel) {
        grow(&mut heights, i, 4);
    }
    grow(&mut heights, sel, (2 + wanted[chosen].max(3)).clamp(6, 16));
    for i in (0..shown).filter(|i| *i != sel) {
        grow(&mut heights, i, (2 + wanted[first + i]).clamp(5, 14));
    }
    // What's left goes round, a row at a time.
    let limit = |i: usize| if i == sel { 22 } else { 14 };
    while (0..shown).fold(false, |any, i| {
        let to = (heights[i] + 1).min(limit(i));
        grow(&mut heights, i, to) || any
    }) {}
    if telemetry && spare == 0 && left >= 5 {
        spare = left.min(6);
    }
    (first, heights, spare)
}

/// A box's border, drawn in the accent color when chosen.
pub(super) fn frame(s: &mut Screen, area: Area, chosen: bool) {
    let Area { x, y, width, height } = area;
    let (corners, across, down, style) = if chosen {
        (['╔', '╗', '╚', '╝'], '═', '║', Style::ACCENT)
    } else {
        (['┌', '┐', '└', '┘'], '─', '│', Style::LINE)
    };
    let end = x + width;
    for (row, left, right) in [(y, corners[0], corners[1]), (y + height - 1, corners[2], corners[3])] {
        s.fill(x, row, end, across, style);
        s.put(x, row, end, &left.to_string(), style);
        s.put(end - 1, row, end, &right.to_string(), style);
    }
    for row in y + 1..y + height - 1 {
        s.put(x, row, end, &down.to_string(), style);
        s.put(end - 1, row, end, &down.to_string(), style);
    }
}

fn pulse(state: &str, time: f64) -> &'static str {
    match (state, time as i64 % 2) {
        ("RUNNING", 0) => "● ",
        ("RUNNING", _) => "○ ",
        _ => "",
    }
}

fn draw_card(app: &App, s: &mut Screen, area: Area, index: usize, show_stats: bool, time: f64) {
    let (name, card) = &app.shown.cards[index];
    let (state, updated) = state(name, card, time);
    let chosen = index == app.chosen_index();
    let Area { x, y, width, height } = area;
    if height < 3 || width < 20 {
        return;
    }
    frame(s, area, chosen);
    let end = x + width - 1;

    // The top border has the name, the state, the job if there's room, and how long ago it was updated.
    let mut title = vec![piece(Style::TEXT, " ")];
    if chosen {
        title.push(piece(Style::ACCENT, "▶ "));
    }
    title.push(piece(Style::DIM, format!("{} ", index + 1)));
    title.push(piece(if chosen { Style::WHITE } else { Style::BRIGHT }, format!("{} ", name.to_uppercase())));
    title.push(piece(style_of(&state), format!("[{}{}]", pulse(&state, time), badge(&state))));
    let room = (width - 3).saturating_sub(length(&title));
    let job = if card.get("job").is_empty() { String::new() } else { format!(" {}", clean(card.get("job"))) };
    let chunk = if card.get("chunk").is_empty() { String::new() } else { format!(" ch{}", clean(card.get("chunk"))) };
    let wanted = text_width(&job) + text_width(&chunk);
    // The long form if there's room, then the short one. The whole name of the job is worth more than the time.
    let long = format!(" updated {} ", ago(time - updated));
    let short = format!(" {} ", ago(time - updated));
    let mut age = [long, short.clone()].into_iter().find(|a| wanted + text_width(a) + 2 <= room);
    if age.is_none() && wanted > room {
        age = Some(short);
    }
    let room = room.saturating_sub(age.as_ref().map_or(0, |a| text_width(a) + 2));
    let for_job = room.saturating_sub(text_width(&chunk));
    if wanted <= room || for_job >= 5 {
        title.push(piece(Style::TEXT, clip(&job, for_job)));
        title.push(piece(Style::DIM, chunk));
    } else {
        title.push(piece(Style::TEXT, clip(&job, room)));
    }
    title.push(piece(Style::TEXT, " "));
    let after = s.spans(x + 2, y, end, &title);
    let age = age.unwrap_or_default();
    if let Some(at) = end.checked_sub(1 + text_width(&age)).filter(|at| *at >= after) {
        s.put(at, y, end, &age, if chosen { Style::TEXT } else { Style::DIM });
    }
    for (i, line) in body(app, name, card, agents::named(name), width - 4, height - 2, show_stats, time).iter().enumerate() {
        s.spans(x + 2, y + 1 + i, end - 1, line);
    }
}

fn labeled_styled(label: &str, style: Style, text: &str, width: usize) -> Vec<Span> {
    let lw = text_width(label);
    vec![piece(Style::DIM, clip(label, width)), piece(style, clip(text, width.saturating_sub(lw)))]
}

/// `160K` for 163840 and `200K` for 200000: whole units of either kind if it's an exact number of them, otherwise rounded.
fn format_tokens(n: u64) -> String {
    if n >= 1_048_576 && n.is_multiple_of(1_048_576) {
        format!("{}M", n / 1_048_576)
    } else if n >= 1_000_000 && n.is_multiple_of(1_000_000) {
        format!("{}M", n / 1_000_000)
    } else if n >= 1024 && n.is_multiple_of(1024) {
        format!("{}K", n / 1024)
    } else if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1_048_576.0)
    } else if n >= 1000 {
        format!("{}K", n / 1000)
    } else {
        n.to_string()
    }
}

fn reset_short(bucket: &Bucket, today_date: &str) -> Option<String> {
    let at = clock::parse_iso(bucket.reset_time.as_deref()?)?;
    let local = Local::at(at);
    if local.date() == today_date { Some(local.clock()) } else { Some(format!("{} {}", local.month_day(), local.clock())) }
}

fn reply_span(seconds: i64) -> String {
    let s = seconds.max(0);
    match s {
        ..60 => format!("{s}s"),
        60..3600 => {
            let (m, sec) = (s / 60, s % 60);
            if sec == 0 { format!("{m}m") } else { format!("{m}m {sec}s") }
        }
        _ => span(s as f64),
    }
}

fn plural(count: usize, word: &str) -> String {
    if count == 1 { format!("{count} {word}") } else { format!("{count} {word}s") }
}

/// Shows local load readiness, Antigravity Gemini quota, or OpenRouter balance; empty for other agents.
fn ready_or_left_rows(app: &App, agent: Option<&Agent>, width: usize, today_date: &str) -> Vec<Vec<Span>> {
    let Some(agent) = agent else { return Vec::new() };
    let online = app.online.lock().unwrap_or_else(PoisonError::into_inner);
    if agent.local {
        return match &online.model_server {
            Some(Err(_)) => vec![labeled_styled("READY ", Style::BAD, "model server is off", width)],
            Some(Ok(server)) => {
                let (style, text) = match match_model(&server.models, &agent.model) {
                    Some(m) if m.state == "loaded" => {
                        let msg = m.context_length.map_or("loaded".into(), |c| format!("loaded, {} context", format_tokens(c)));
                        (Style::GOOD, msg)
                    }
                    Some(m) if m.state == "loading" => (Style::ACCENT, "loading now, takes about a minute".into()),
                    _ => (Style::TEXT, "not loaded, so the next answer starts slower".into()),
                };
                vec![labeled_styled("READY ", style, &text, width)]
            }
            None => Vec::new(),
        };
    }
    if agy_quota::is_agy(agent) {
        let Some(Ok(quota)) = &online.agy_quota else { return Vec::new() };
        let Some(gemini) = quota.groups.iter().find(|g| g.is_gemini()) else { return Vec::new() };
        return gemini
            .buckets
            .iter()
            .enumerate()
            .map(|(i, b)| {
                let pct = b.remaining_fraction.clamp(0.0, 1.0) * 100.0;
                let reset = reset_short(b, today_date).map_or(String::new(), |r| format!(", resets {r}"));
                let text = format!("{pct:.0}% {}{reset}", b.window_label());
                let style = if b.remaining_fraction < agy_quota::LOW_FRACTION { Style::BAD } else { Style::GOOD };
                labeled_styled(if i == 0 { "LEFT  " } else { "      " }, style, &text, width)
            })
            .collect();
    }
    if agent.model.to_ascii_lowercase().contains("openrouter") {
        let Some(Ok(credit)) = &online.credit else { return Vec::new() };
        let Some(balance) = credit.balance else { return Vec::new() };
        let style = if credit.spendable().is_some_and(|s| s < LOW) { Style::BAD } else { Style::GOOD };
        let text = format!("${balance:.2} of ${} loaded", credit.loaded);
        return vec![labeled_styled("LEFT  ", style, &text, width)];
    }
    Vec::new()
}

/// Renders recent jobs when at least 2 rows are free (one for the divider heading, one for a job).
fn recent_jobs_rows(stats: &HistoryStats, width: usize, spare: usize, today_date: &str) -> Vec<Vec<Span>> {
    if spare < 2 || stats.recent_jobs.is_empty() {
        return Vec::new();
    }
    let shown: Vec<_> = stats.recent_jobs.iter().take(spare - 1).collect();
    let when_of = |ts: i64| {
        let local = Local::at(ts);
        if local.date() == today_date { local.clock() } else { local.month_day() }
    };
    let took_of = |took: Option<i64>| took.map_or_else(|| "-".into(), |s| span(s as f64));
    let rows: Vec<_> = shown.iter().map(|j| (clean(&j.name), j.state.as_str(), took_of(j.took), when_of(j.at))).collect();
    let state_w = rows.iter().map(|(_, st, _, _)| text_width(st)).max().unwrap_or(0).max(4);
    let took_w = rows.iter().map(|(_, _, t, _)| text_width(t)).max().unwrap_or(0).max(2);
    let when_w = rows.iter().map(|(_, _, _, w)| text_width(w)).max().unwrap_or(0).max(6);
    let fixed = state_w + took_w + when_w + 6;
    let name_w = width.saturating_sub(fixed).max(4);
    let mut out = vec![vec![piece(Style::DIM, clip("·· recent jobs ··", width))]];
    for (job, st, took, when) in rows {
        let name = clip(&job, name_w);
        let name_pad = " ".repeat(name_w.saturating_sub(text_width(&name)));
        let st_pad = " ".repeat(state_w.saturating_sub(text_width(st)));
        let took_pad = " ".repeat(took_w.saturating_sub(text_width(&took)));
        let when_pad = " ".repeat(when_w.saturating_sub(text_width(&when)));
        let line = vec![
            piece(Style::TEXT, format!("{name}{name_pad}  ")),
            piece(style_of(st), format!("{st}{st_pad}")),
            piece(Style::TEXT, format!("  {took_pad}{took}")),
            piece(Style::DIM, format!("  {when_pad}{when}")),
        ];
        out.push(line);
    }
    out
}

fn agent_stats_rows(app: &App, name: &str, card: &Card, agent: Option<&Agent>, width: usize, max_jobs: usize, time: f64) -> Vec<Vec<Span>> {
    let today_date = Local::at(time as i64).date();
    let mut out = ready_or_left_rows(app, agent, width, &today_date);
    if state(name, card, time).0 == "RUNNING"
        && let Some(ctx) = app.shown.contexts.get(name)
        && ctx.total > 0
    {
        let pct = (u128::from(ctx.used).saturating_mul(100) / u128::from(ctx.total)).min(100);
        let text = format!("{} of {} context ({pct}%)", format_tokens(ctx.used), format_tokens(ctx.total));
        out.push(labeled_styled("USED  ", Style::TEXT, &text, width));
    }
    if let Some(stats) = app.shown.stats.get(name) {
        let mut parts = Vec::new();
        if stats.jobs_today > 0 {
            parts.push(plural(stats.jobs_today, "job"));
        }
        if stats.answers_today > 0 {
            parts.push(plural(stats.answers_today, "answer"));
        }
        if stats.working_today > 0 {
            parts.push(format!("{} working", span(stats.working_today as f64)));
        }
        if !parts.is_empty() {
            out.push(labeled_styled("TODAY ", Style::TEXT, &parts.join(" · "), width));
        }
        if let Some(reply) = stats.last_reply {
            let local = Local::at(reply.at);
            let when = if local.date() == today_date {
                format!("at {}", local.clock())
            } else {
                format!("{} {}", local.month_day(), local.clock())
            };
            let text = format!("took {}, {when}", reply_span(reply.took));
            out.push(labeled_styled("REPLY ", Style::TEXT, &text, width));
        }
        out.extend(recent_jobs_rows(stats, width, max_jobs, &today_date));
    }
    out
}

/// Builds summary rows for the group card; STUCK is colored by the worst state (ERROR/STALE > BLOCKED > WAITING).
fn group_stats_rows(app: &App, width: usize, time: f64) -> Vec<Vec<Span>> {
    let mut busy = Vec::new();
    let mut stuck = Vec::new();
    let mut stuck_severity: u8 = 0;
    let mut free = Vec::new();
    for (name, card) in app.shown.cards.iter().skip(1) {
        let (st, _) = state(name, card, time);
        match st.as_str() {
            "RUNNING" => {
                let job = clean(card.get("job"));
                busy.push(if job.is_empty() { capitalized(name) } else { format!("{} ({job})", capitalized(name)) });
            }
            "WAITING" | "BLOCKED" | "ERROR" | "STALE" => {
                let sev = match st.as_str() {
                    "ERROR" | "STALE" => 3,
                    "BLOCKED" => 2,
                    _ => 1,
                };
                stuck_severity = stuck_severity.max(sev);
                stuck.push(format!("{} ({st})", capitalized(name)));
            }
            _ => free.push(capitalized(name)),
        }
    }
    let mut out = Vec::new();
    if !busy.is_empty() {
        out.push(labeled_styled("BUSY  ", Style::GOOD, &busy.join(", "), width));
    }
    if !stuck.is_empty() {
        let style = match stuck_severity {
            3 => Style::BAD,
            2 => Style::ASK,
            _ => Style::WARN,
        };
        out.push(labeled_styled("STUCK ", style, &stuck.join(", "), width));
    }
    if !free.is_empty() {
        out.push(labeled_styled("FREE  ", Style::TEXT, &free.join(", "), width));
    }
    if app.shown.group_today > 0 {
        out.push(labeled_styled("TODAY ", Style::TEXT, &plural(app.shown.group_today, "message"), width));
    }
    if let Some((count, who, when)) = &app.shown.group {
        out.push(vec![piece(Style::DIM, clip(&format!("{count} messages · last from {} at {when}", clean(who)), width))]);
    }
    out
}

/// What it's doing, what it runs on, its role, what it uses, and its last steps (or stats while the thinking pane is open).
#[allow(clippy::too_many_arguments)]
fn body(
    app: &App,
    name: &str,
    card: &Card,
    agent: Option<&Agent>,
    width: usize,
    height: usize,
    show_stats: bool,
    time: f64,
) -> Vec<Vec<Span>> {
    let note = wrap(&clean(or_dash(card.get("note"))), width);
    let mut lines: Vec<Vec<Span>> = note.into_iter().take(3).map(|l| vec![piece(Style::BRIGHT, l)]).collect();
    let labeled = |label: &str, text: &str| vec![piece(Style::DIM, label), piece(Style::TEXT, clip(text, width.saturating_sub(6)))];
    if let Some(a) = agent {
        let model = a.shown_model(app.shown.models.get(name).map(String::as_str));
        lines.extend([labeled("MODEL ", &model), labeled("ROLE  ", a.role.as_str())]);
    } else if let Some(model) = app.shown.models.get(name).filter(|m| !m.is_empty()) {
        lines.push(labeled("MODEL ", model));
    }
    if name == "group" {
        if show_stats {
            lines.extend(group_stats_rows(app, width, time));
        } else if let Some((count, who, when)) = &app.shown.group {
            lines.push(vec![piece(Style::DIM, clip(&format!("{count} messages · last from {} at {when}", clean(who)), width))]);
        }
    } else if show_stats {
        lines.push(resources(&app.shown.resources, name));
        let spare_before = height.saturating_sub(lines.len());
        let rows = agent_stats_rows(app, name, card, agent, width, 0, time);
        let jobs_spare = spare_before.saturating_sub(rows.len());
        lines.extend(rows);
        if let Some(stats) = app.shown.stats.get(name) {
            let today_date = Local::at(time as i64).date();
            lines.extend(recent_jobs_rows(stats, width, jobs_spare, &today_date));
        }
    } else {
        lines.push(resources(&app.shown.resources, name));
        let none = Vec::new();
        let steps = app.shown.activity.get(name).unwrap_or(&none);
        let spare = height.saturating_sub(lines.len());
        if spare >= 2 && !steps.is_empty() {
            lines.push(vec![piece(Style::DIM, "·· recent activity ··")]);
            lines.extend(steps[steps.len().saturating_sub(spare - 1)..].iter().map(|l| vec![piece(Style::DIM, clip(l, width))]));
        }
    }
    lines.truncate(height);
    lines
}

fn resources(r: &Resources, name: &str) -> Vec<Span> {
    let size = |bytes: u64| if bytes >= 1 << 30 { format!("{:.1}G", gigabytes(bytes)) } else { format!("{}M", bytes >> 20) };
    let mut parts = match r.agents.get(name) {
        Some(a) => {
            vec![vec![piece(Style::TEXT, format!("CPU {:.0}%", a.cpu))], vec![piece(Style::TEXT, format!("RAM {}", size(a.memory)))]]
        }
        None => vec![vec![piece(Style::DIM, "no processes running")]],
    };
    if agents::named(name).is_some_and(|a| a.local) {
        for g in &r.gpus {
            if let Some(busy) = g.busy {
                parts.push(vec![piece(Style::TEXT, format!("GPU {busy}%"))]);
            }
            if let Some(mem) = g.memory {
                parts.push(vec![piece(Style::TEXT, format!("VRAM {}", used_of(mem)))]);
            }
        }
    }
    let mut row = vec![piece(Style::DIM, "RES ")];
    row.extend(joined(parts, &piece(Style::DIM, " · ")));
    row
}

fn draw_telemetry(app: &App, s: &mut Screen, area: Area, time: f64) {
    frame(s, area, false);
    let Area { x, y, width, height } = area;
    s.put(x + 2, y, x + width - 1, " SYS // TELEMETRY ", Style::BRIGHT);
    let states: Vec<String> = app.shown.cards.iter().map(|(n, c)| state(n, c, time).0).collect();
    let counted = ["RUNNING", "WAITING", "BLOCKED", "ERROR", "STALE", "DONE", "IDLE", "GROUP"].into_iter().filter_map(|state| {
        let count = states.iter().filter(|s| *s == state).count();
        (count > 0).then(|| vec![piece(style_of(state), format!("{count} {state}"))])
    });
    let mut first = vec![piece(Style::DIM, "STATES   ")];
    first.extend(joined(counted.collect(), &piece(Style::DIM, "  ·  ")));
    let on = app.shown.watcher_is_on();
    let heartbeat = app.shown.watcher.map_or("no heartbeat".into(), |age| format!("heartbeat {}s ago", age as i64));
    let second = vec![piece(Style::DIM, "WATCHER  "), piece(if on { Style::GOOD } else { Style::BAD }, heartbeat)];
    let r = &app.shown.resources;
    let mut third = vec![piece(Style::DIM, "HOST     "), piece(Style::BRIGHT, places().settings.computer.clone())];
    let mut add = |label: &str, text: String| third.extend([piece(Style::DIM, format!("    {label}  ")), piece(Style::TEXT, text)]);
    if let Some(memory) = r.memory {
        add("RAM", used_of(memory));
    }
    for g in &r.gpus {
        if let Some(busy) = g.busy {
            add("GPU", format!("{busy}%"));
        }
        if let Some(mem) = g.memory {
            add("VRAM", used_of(mem));
        }
    }
    for (i, row) in [first, second, third].iter().take(height - 2).enumerate() {
        s.spans(x + 2, y + 1 + i, x + width - 2, row);
    }
}

// ---- the chat ----

/// Where a chat is scrolled to. It follows new lines unless it was scrolled up.
#[derive(Clone, Copy, Debug)]
pub struct Scroll {
    pub follow: bool,
    pub top: usize,
    /// How far it can go, and how many lines fit. Known once it's drawn.
    pub most: usize,
    pub page: usize,
}

impl Default for Scroll {
    fn default() -> Self {
        Scroll { follow: true, top: 0, most: 0, page: 20 }
    }
}

impl Scroll {
    pub fn by(&mut self, lines: isize) {
        self.top = self.top.saturating_add_signed(lines).min(self.most);
        self.follow = self.top >= self.most;
    }

    /// The first of the lines to show, now that there are this many.
    fn fit(&mut self, lines: usize, page: usize) -> usize {
        (self.most, self.page) = (lines.saturating_sub(page), page);
        if self.follow || self.top >= self.most {
            (self.top, self.follow) = (self.most, true);
        }
        self.top
    }
}

/// A chat as it was last laid out, so that it's only read again when it changed.
#[derive(Default)]
pub struct Laid {
    /// The chat and the width, and when the file was changed and how long it is.
    of: Option<(String, usize)>,
    file: Option<(std::time::SystemTime, u64)>,
    lines: Vec<Vec<Span>>,
}

impl Laid {
    fn update(&mut self, name: &str, path: &Path, width: usize) {
        let file = path.metadata().ok().and_then(|m| Some((m.modified().ok()?, m.len())));
        let of = Some((name.to_string(), width));
        if (&self.of, &self.file) != (&of, &file) {
            self.lines = layout(chat(path).as_deref(), width);
            (self.of, self.file) = (of, file);
        }
    }
}

fn pane(app: &mut App, s: &mut Screen, area: Area, time: f64) {
    let Area { x, y, width, height } = area;
    if height < 5 || width < 24 {
        return;
    }
    let Some((name, card)) = app.shown.cards.get(app.chosen_index()).cloned() else { return };
    let (state, _) = state(&name, &card, time);
    frame(s, area, false);
    let end = x + width - 1;
    let after = s.put(x + 2, y, end, &format!(" CHAT // {} ", name.to_uppercase()), Style::WHITE);
    let shown = format!(" [{}{}] ", pulse(&state, time), badge(&state));
    let right = |text: &str| end.checked_sub(1 + text_width(text));
    if let Some(at) = right(&shown).filter(|at| *at > after) {
        s.put(at, y, end, &shown, style_of(&state));
    }
    let who = if name == "group" { "everyone".into() } else { capitalized(&name) };
    let clear_btn = "[ clear chat ]";
    let think_btn = "[ thinking ]";
    let clear_at = right(clear_btn).map(|at| at.saturating_sub(1));
    let think_at = if s.width >= WIDE { clear_at.and_then(|c| c.checked_sub(text_width(think_btn) + 1)) } else { None };
    let text_end = think_at.or(clear_at).unwrap_or(end).saturating_sub(1).max(x + 2);
    let prefix = format!("You and {who}");
    let avail = text_end.saturating_sub(x + 2 + text_width(&prefix));
    let help =
        ["   Enter writes a message   c clears the chat (it's archived first)", "   ⏎ msg · c clear · t think", "   ⏎ msg · c clear", ""]
            .into_iter()
            .find(|h| text_width(h) <= avail)
            .unwrap_or("");
    let after = s.spans(x + 2, y + 1, text_end, &[piece(Style::WHITE, prefix), piece(Style::DIM, help)]);
    if let Some(at) = think_at.filter(|at| *at > after) {
        let style = if app.show_thinking { Style::ACCENT } else { Style::BRIGHT };
        s.put(at, y + 1, end, think_btn, style);
        app.thinking_button = Some((y + 1, at, at + text_width(think_btn) - 1));
    }
    if let Some(at) = clear_at.filter(|at| *at > after) {
        s.put(at, y + 1, end, clear_btn, Style::BRIGHT);
        app.clear_button = Some((y + 1, at, at + text_width(clear_btn) - 1));
    }

    app.laid.update(&name, &desk().chat_file(&name), width - 4);
    let page = height - 4;
    let scroll = app.scrolls.entry(name).or_default();
    let top = scroll.fit(app.laid.lines.len(), page);
    s.fill(x, y + 2, end, '─', Style::LINE);
    s.put(x, y + 2, end, "├", Style::LINE);
    s.put(end, y + 2, end + 1, "┤", Style::LINE);
    s.put(x + 2, y + 2, end, " MESSAGES ", Style::BRIGHT);
    if let Some(percent) = (top * 100).checked_div(scroll.most) {
        let (text, style) = if scroll.follow {
            (" ▼ LIVE ".to_string(), Style::GOOD)
        } else {
            (format!("[▲ {}% ▼]", percent.min(99)), Style::SCROLL)
        };
        if let Some(at) = right(&text).filter(|at| *at > x + 14) {
            s.put(at, y + 2, end, &text, style);
        }
        if !scroll.follow {
            s.put(x + 3, y + height - 1, end, " End to follow live ", Style::DIM);
        }
    }
    for (i, line) in app.laid.lines.iter().skip(top).take(page).enumerate() {
        s.spans(x + 2, y + 3 + i, end - 1, line);
    }
}

/// A chat as lines that fit.
fn layout(entries: Option<&[Entry]>, width: usize) -> Vec<Vec<Span>> {
    let Some(entries) = entries else { return vec![vec![piece(Style::DIM, "(no messages yet. Press Enter to write one.)")]] };
    if entries.is_empty() {
        return vec![vec![piece(Style::DIM, "(no messages yet. Press Enter to write one.)")]];
    }
    let mut out = Vec::new();
    let mut style = Style::TEXT; // the lines after a message's first have its color
    for entry in entries {
        match entry.kind {
            Kind::Blank => out.push(Vec::new()),
            Kind::More => out.push(vec![piece(Style::DIM, clip(&entry.text, width))]),
            Kind::Heading => out.extend(wrap(&entry.text, width).into_iter().map(|l| vec![piece(Style::BRIGHT, l)])),
            Kind::Message => {
                let mine = entry.who.eq_ignore_ascii_case("you") || entry.who.eq_ignore_ascii_case(&places().settings.owner);
                style = if mine { Style::BRIGHT } else { Style::TEXT };
                let mut start = vec![piece(Style::DIM, format!("{}  ", entry.time))];
                if !entry.who.is_empty() {
                    start.push(piece(if mine { Style::BRIGHT } else { Style::AGENT }, format!("{}: ", entry.who)));
                }
                // The first line starts after the name, the others at the left with a small indent.
                let used = length(&start);
                let words = wrap(&entry.text, width.saturating_sub(used).max(8));
                let rest = words.iter().skip(1).map(String::as_str).collect::<Vec<_>>().join(" ");
                start.extend(words.first().map(|w| piece(style, w)));
                out.push(start);
                out.extend(wrap(&rest, width.saturating_sub(2)).into_iter().map(|l| vec![piece(style, format!("  {l}"))]));
            }
            Kind::Bullet | Kind::Text => {
                let text = entry.text.trim_start_matches(' ');
                let lead = (entry.text.len() - text.len()).min(width / 4);
                let mark = if entry.kind == Kind::Bullet { text.find(' ').map_or(0, |i| i + 1) } else { 0 };
                let (mark, text) = text.split_at(mark);
                let lines = wrap(text, width.saturating_sub(lead + mark.len()).max(8));
                for (i, line) in lines.into_iter().enumerate() {
                    let before = if i == 0 { mark.to_string() } else { " ".repeat(mark.len()) };
                    out.push(vec![piece(Style::TEXT, " ".repeat(lead)), piece(Style::ACCENT, before), piece(style, line)]);
                }
            }
        }
    }
    out
}

// ---- the thinking pane ----

fn format_stream_lines(name: &str, entries: &[StreamLine], width: usize) -> Vec<Vec<Span>> {
    let width = width.max(2);
    if entries.is_empty() {
        let msg = format!("nothing yet: it fills while {} works", capitalized(name));
        return wrap(&msg, width).into_iter().map(|l| vec![piece(Style::DIM, l)]).collect();
    }
    let mut out = Vec::new();
    for entry in entries {
        match entry.kind {
            StreamKind::Separator => {
                out.push(vec![piece(Style::LINE, clip(&entry.text, width))]);
            }
            StreamKind::Thought => {
                out.extend(wrap(&entry.text, width).into_iter().map(|l| vec![piece(Style::DIM, l)]));
            }
            StreamKind::Step => {
                let text = format!("▸ {}", entry.text);
                out.extend(wrap(&text, width).into_iter().map(|l| vec![piece(Style::DIM, l)]));
            }
        }
    }
    out
}

fn draw_stream_rows(s: &mut Screen, x: usize, y: usize, width: usize, height: usize, name: &str, entries: &[StreamLine]) {
    if height == 0 || width == 0 {
        return;
    }
    let lines = format_stream_lines(name, entries, width);
    let skip = lines.len().saturating_sub(height);
    for (i, line) in lines.iter().skip(skip).take(height).enumerate() {
        s.spans(x, y + i, x + width, line);
    }
}

/// Draws the live thinking stream for the chosen card, or splits the pane evenly across all agents on the group card.
fn thinking_pane(app: &mut App, s: &mut Screen, area: Area) {
    let Area { x, y, width, height } = area;
    if height < 5 || width < 24 {
        return;
    }
    let Some((name, _)) = app.shown.cards.get(app.chosen_index()).cloned() else { return };
    frame(s, area, false);
    let end = x + width - 1;
    let close = "[ close ]";
    let close_at = end.checked_sub(1 + text_width(close));
    let title = format!(" THINKING // {} ", name.to_uppercase());
    let title_end = close_at.unwrap_or(end).saturating_sub(2).max(x + 2);
    let after = s.put(x + 2, y, title_end, &title, Style::WHITE);
    if let Some(at) = close_at.filter(|at| *at > after) {
        s.put(at - 1, y, end, " ", Style::TEXT);
        s.put(at, y, end, close, Style::BRIGHT);
        s.put(at + text_width(close), y, end, " ", Style::TEXT);
        app.close_thinking_button = Some((y, at, at + text_width(close) - 1));
    }

    let inner_x = x + 2;
    let inner_w = width.saturating_sub(4);
    let inner_h = height.saturating_sub(2);
    let empty = Vec::new();
    if name != "group" {
        let entries = app.shown.streams.get(&name).unwrap_or(&empty);
        draw_stream_rows(s, inner_x, y + 1, inner_w, inner_h, &name, entries);
        return;
    }
    let agents: Vec<String> = app.shown.cards.iter().skip(1).map(|(n, _)| n.clone()).collect();
    if agents.is_empty() {
        s.put(inner_x, y + 1, inner_x + inner_w, "no agents", Style::DIM);
        return;
    }
    let n = agents.len();
    let base = inner_h / n;
    let extra = inner_h % n;
    let mut row = y + 1;
    for (i, agent) in agents.iter().enumerate() {
        let sec_h = base + usize::from(i < extra);
        if sec_h == 0 {
            continue;
        }
        if i > 0 {
            s.fill(x, row, end, '─', Style::LINE);
            s.put(x, row, end, "├", Style::LINE);
            s.put(end, row, end + 1, "┤", Style::LINE);
        } else {
            s.fill(inner_x, row, inner_x + inner_w, '─', Style::LINE);
        }
        let label = format!(" {} ", agent.to_uppercase());
        s.put(inner_x, row, end - 1, &label, Style::AGENT);
        if sec_h > 1 {
            let entries = app.shown.streams.get(agent).unwrap_or(&empty);
            draw_stream_rows(s, inner_x, row + 1, inner_w, sec_h - 1, agent, entries);
        }
        row += sec_h;
    }
}

/// Adjusts `scroll` just enough to keep `sel` inside a list viewport of `page` rows.
pub(super) fn keep_visible(sel: usize, scroll: &mut usize, page: usize) {
    if page == 0 || sel < *scroll {
        *scroll = sel;
    } else if sel >= *scroll + page {
        *scroll = sel + 1 - page;
    }
}

// ---- the bottom line ----

fn bottom(app: &App, s: &mut Screen, narrow: bool, time: f64) {
    let (y, end) = (s.height - 1, s.width - 1);
    if let (Some(text), Some(name)) = (&app.writing, app.chosen()) {
        let settings = &places().settings;
        let mut before = format!("{}@{} ▸ {name} ❯ ", settings.owner.to_lowercase(), settings.computer);
        if text_width(&before) > s.width / 2 {
            before = format!("▸ {name} ❯ ");
        }
        let x = s.put(0, y, end, &before, Style::ACCENT);
        // Show the end of it if it doesn't fit, and leave a place for the cursor.
        let text = clean(&text.replace('\n', " ⏎ "));
        let room = end.saturating_sub(x + 1);
        let mut from = text.as_str();
        while text_width(from) > room {
            from = &from[from.chars().next().map_or(0, char::len_utf8)..];
        }
        let x = s.put(x, y, end, from, Style::WHITE);
        s.put(x, y, end, " ", Style::CURSOR);
        return;
    }
    if let Some((text, _)) = app.flash.as_ref().filter(|(_, until)| time < *until) {
        s.put(0, y, end, &format!(" {} ", clip(&clean(text), s.width.saturating_sub(3))), Style::FLASH);
        return;
    }
    let keys: &[(&str, &str)] = if app.show_add {
        match app.add.step {
            AddStep::Program if app.add.typing_cmd => &[("Enter", "use"), ("Esc", "back")],
            AddStep::Program => &[("↑↓", "pick"), ("Enter", "choose"), ("Esc", "close")],
            AddStep::Model => &[("↑↓", "pick"), ("type", "filter"), ("Enter", "choose"), ("Esc", "back")],
            AddStep::Name => &[("Enter", "next"), ("Esc", "back")],
            AddStep::Role => &[("Enter", "add"), ("Esc", "back")],
        }
    } else if app.show_settings && app.settings.open_row.is_some() {
        &[("↑↓", "pick"), ("type", "filter"), ("Enter", "choose"), ("Esc", "back")]
    } else if app.show_settings {
        &[("↑↓", "pick"), ("Enter", "open"), ("Esc/s", "close")]
    } else if app.full_chat {
        &[("↑↓/PgUp/PgDn", "scroll"), ("Home/End", "jump"), ("q/Esc", "back")]
    } else if narrow {
        &[("↑↓", "select"), ("⏎", "message"), ("v", "view"), ("c", "clear chat"), ("a", "add card"), ("s", "settings"), ("q", "quit")]
    } else if s.width >= WIDE {
        let think_help = if app.show_thinking { "hide thinking" } else { "thinking" };
        &[
            ("↑↓", "select"),
            ("⏎", "message"),
            ("PgUp/PgDn", "scroll"),
            ("Home/End", "jump"),
            ("1-9", "jump"),
            ("c", "clear chat"),
            ("t", think_help),
            ("a", "add card"),
            ("r", "remove"),
            ("s", "settings"),
            ("q", "quit"),
        ]
    } else {
        &[
            ("↑↓", "select"),
            ("⏎", "message"),
            ("PgUp/PgDn", "scroll"),
            ("Home/End", "jump"),
            ("1-9", "jump"),
            ("c", "clear chat"),
            ("t", "thinking 180+"),
            ("a", "add card"),
            ("r", "remove"),
            ("s", "settings"),
            ("q", "quit"),
        ]
    };
    let sep = if keys.iter().map(|(k, w)| text_width(k) + 1 + text_width(w)).sum::<usize>() + keys.len().saturating_sub(1) * 3 < s.width {
        "   "
    } else {
        "  "
    };
    let mut row = vec![piece(Style::TEXT, " ")];
    for (i, (key, what)) in keys.iter().enumerate() {
        row.extend([piece(Style::TEXT, if i > 0 { sep } else { "" }), piece(Style::BRIGHT, *key), piece(Style::HELP, format!(" {what}"))]);
    }
    s.spans(0, y, end, &row);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::ModelInfo;

    #[test]
    fn cards_share_the_rows_and_never_take_more() {
        for n in 1..9 {
            for rows in 0..90 {
                for chosen in 0..n {
                    for telemetry in [false, true] {
                        let wanted: Vec<usize> = (0..n).map(|i| 3 + i % 6).collect();
                        let (first, heights, spare) = share(&wanted, rows, chosen, telemetry);
                        assert!(heights.iter().sum::<usize>() + spare <= rows, "{n} {rows} {chosen}");
                        assert!(heights.iter().all(|h| (3..=22).contains(h)));
                        assert!(rows < 3 || (first..first + heights.len()).contains(&chosen));
                        assert!(first + heights.len() <= n && (telemetry || spare == 0));
                    }
                }
            }
        }
    }

    fn plain(lines: &[Vec<Span>]) -> Vec<String> {
        lines.iter().map(|l| l.iter().map(|(_, t)| t.as_str()).collect()).collect()
    }

    #[test]
    fn a_chat_is_laid_out_with_its_names_and_bullets() {
        let entry = |kind, who: &str, text: &str| Entry { kind, time: "Dec 20, 3:21 PM".into(), who: who.into(), text: text.into() };
        let all = [
            entry(Kind::Message, "Qwen", "one two three four five six seven eight"),
            entry(Kind::Bullet, "", "- alpha beta gamma delta epsilon zeta"),
            entry(Kind::Text, "", "  x"),
        ];
        let want = [
            "Dec 20, 3:21 PM  Qwen: one two",
            "  three four five six seven",
            "  eight",
            "- alpha beta gamma delta epsilon",
            "  zeta",
            "  x",
        ];
        assert_eq!(plain(&layout(Some(&all), 32)), want.map(|l| l.trim_end().to_string()));
        assert!(plain(&layout(None, 60))[0].contains("no messages yet"));
        for width in 1..60 {
            for line in plain(&layout(Some(&all[1..]), width.max(16))) {
                assert!(text_width(&line) <= width.max(16), "{width}: {line}");
            }
        }
    }

    #[test]
    fn scrolling_stays_in_the_chat() {
        let mut scroll = Scroll::default();
        assert_eq!(scroll.fit(100, 20), 80);
        scroll.by(-30);
        assert_eq!((scroll.top, scroll.follow, scroll.fit(110, 20)), (50, false, 50), "it stays where it is when lines come");
        scroll.by(-500);
        assert_eq!(scroll.top, 0);
        scroll.by(500);
        assert!(scroll.follow);
        assert_eq!(scroll.fit(5, 20), 0);
    }

    #[test]
    fn token_and_reply_span_formatting() {
        assert_eq!(format_tokens(163_840), "160K");
        assert_eq!(format_tokens(1_048_576), "1M");
        assert_eq!(format_tokens(170_457), "170K");
        assert_eq!(format_tokens(1_000_000), "1M");
        assert_eq!(format_tokens(950), "950");
        assert_eq!(reply_span(42), "42s");
        assert_eq!(reply_span(96), "1m 36s");
        assert_eq!(reply_span(120), "2m");
        assert_eq!(reply_span(3900), "1h 05m");
    }

    #[test]
    fn ready_and_left_rows_for_each_agent_kind() {
        use crate::agy_quota::{Bucket, Group};
        use crate::credit::Credit;
        use std::sync::{Arc, Mutex};

        let now_s = crate::clock::parse_iso("2026-12-28T16:00:00Z").unwrap();
        let today = Local::at(now_s).date();
        let mk_agent = |v: Value| Agent::from(&v).unwrap();
        let local = mk_agent(
            serde_json::json!({"name": "qwen", "harness": "hermes", "profile": "qwen", "model": "custom:local:alpha/m1", "local": true}),
        );
        let agy = mk_agent(serde_json::json!({"name": "antigravity", "harness": "agy"}));
        let or = mk_agent(
            serde_json::json!({"name": "checker", "harness": "hermes", "profile": "checker", "model": "custom:openrouter:demo/m2"}),
        );
        let claude = mk_agent(serde_json::json!({"name": "claude", "harness": "claude"}));

        let make_app = |online: super::super::data::Online| App { online: Arc::new(Mutex::new(online)), ..App::default() };
        let lm = |models: Vec<ModelInfo>| crate::models::ServerModels { is_lm_studio: true, models };

        // Local: loaded, loading, not loaded, server off.
        let loaded = make_app(super::super::data::Online {
            model_server: Some(Ok(lm(vec![ModelInfo { id: "alpha/m1".into(), state: "loaded".into(), context_length: Some(163_840) }]))),
            ..Default::default()
        });
        let rows = ready_or_left_rows(&loaded, Some(&local), 60, &today);
        assert_eq!(plain(&rows), vec!["READY loaded, 160K context"]);
        assert_eq!(rows[0][1].0, Style::GOOD);

        let loading = make_app(super::super::data::Online {
            model_server: Some(Ok(lm(vec![ModelInfo { id: "alpha/m1".into(), state: "loading".into(), context_length: None }]))),
            ..Default::default()
        });
        let rows = ready_or_left_rows(&loading, Some(&local), 60, &today);
        assert_eq!(plain(&rows), vec!["READY loading now, takes about a minute"]);
        assert_eq!(rows[0][1].0, Style::ACCENT);

        let unloaded = make_app(super::super::data::Online {
            model_server: Some(Ok(lm(vec![ModelInfo { id: "alpha/m1".into(), state: "not-loaded".into(), context_length: None }]))),
            ..Default::default()
        });
        let rows = ready_or_left_rows(&unloaded, Some(&local), 60, &today);
        assert_eq!(plain(&rows), vec!["READY not loaded, so the next answer starts slower"]);
        assert_eq!(rows[0][1].0, Style::TEXT);

        let off = make_app(super::super::data::Online { model_server: Some(Err("down".into())), ..Default::default() });
        let rows = ready_or_left_rows(&off, Some(&local), 60, &today);
        assert_eq!(plain(&rows), vec!["READY model server is off"]);
        assert_eq!(rows[0][1].0, Style::BAD);

        // Antigravity: normal and low, week (future date) and 5h (same day).
        let quota = AgyQuota {
            groups: vec![Group {
                name: "Gemini Models".into(),
                buckets: vec![
                    Bucket { window: "weekly".into(), remaining_fraction: 0.82, reset_time: Some("2026-12-29T20:26:00Z".into()) },
                    Bucket { window: "5h".into(), remaining_fraction: 0.12, reset_time: Some("2026-12-28T18:44:00Z".into()) },
                ],
            }],
        };
        let agy_app = make_app(super::super::data::Online { agy_quota: Some(Ok(quota)), ..Default::default() });
        let rows = ready_or_left_rows(&agy_app, Some(&agy), 60, &today);
        let text = plain(&rows);
        assert_eq!(text.len(), 2);
        assert!(text[0].starts_with("LEFT  82% week, resets Dec 29 "), "{}", text[0]);
        assert!(text[1].starts_with("      12% 5h, resets ") && !text[1].contains("Dec "), "{}", text[1]);
        assert_eq!((rows[0][1].0, rows[1][1].0), (Style::GOOD, Style::BAD));

        // OpenRouter: normal and low.
        let or_ok = make_app(super::super::data::Online {
            credit: Some(Ok(Credit { balance: Some(7.25), loaded: 20.0, used: 12.75, budget: None })),
            ..Default::default()
        });
        let rows = ready_or_left_rows(&or_ok, Some(&or), 60, &today);
        assert_eq!(plain(&rows), vec!["LEFT  $7.25 of $20 loaded"]);
        assert_eq!(rows[0][1].0, Style::GOOD);

        let or_low = make_app(super::super::data::Online {
            credit: Some(Ok(Credit { balance: Some(1.5), loaded: 10.0, used: 8.5, budget: None })),
            ..Default::default()
        });
        let rows = ready_or_left_rows(&or_low, Some(&or), 60, &today);
        assert_eq!(plain(&rows), vec!["LEFT  $1.50 of $10 loaded"]);
        assert_eq!(rows[0][1].0, Style::BAD);

        // Lead (Claude): nothing shown.
        assert!(ready_or_left_rows(&or_ok, Some(&claude), 60, &today).is_empty());
    }

    #[test]
    fn system_row_shows_loading_model_in_accent() {
        use std::sync::{Arc, Mutex};
        let make = |is_lm_studio: bool, models: Vec<ModelInfo>| {
            let app = App {
                online: Arc::new(Mutex::new(super::super::data::Online {
                    model_server: Some(Ok(crate::models::ServerModels { is_lm_studio, models })),
                    ..Default::default()
                })),
                ..App::default()
            };
            system(&app)
        };
        let loading = make(true, vec![ModelInfo { id: "alpha-model".into(), state: "loading".into(), context_length: None }]);
        let text: String = loading.iter().map(|(_, t)| t.as_str()).collect();
        assert!(text.contains("LM Studio loading alpha-model"), "{text}");
        let span = loading.iter().find(|(_, t)| t == "loading alpha-model").unwrap();
        assert_eq!(span.0, Style::ACCENT);

        let generic = make(false, vec![ModelInfo { id: "alpha-model".into(), state: "loaded".into(), context_length: None }]);
        let gtext: String = generic.iter().map(|(_, t)| t.as_str()).collect();
        assert!(gtext.contains("model server up, alpha-model") && !gtext.contains("LM Studio"), "{gtext}");

        let empty = make(true, vec![]);
        assert!(empty.iter().any(|(st, t)| *st == Style::BAD && t == "up, no model loaded"));

        let loaded = make(true, vec![ModelInfo { id: "alpha-model".into(), state: "loaded".into(), context_length: Some(163_840) }]);
        assert!(loaded.iter().any(|(st, t)| *st == Style::GOOD && t == "up, alpha-model"));
    }

    #[test]
    fn cards_unchanged_when_pane_closed_and_stats_shown_when_open() {
        use super::super::data::{ContextUse, JobEntry, ReplyEntry, Snapshot};
        let now_s = crate::clock::parse_iso("2026-12-28T16:00:00Z").unwrap();
        let mut card = Card::default();
        card.set("state", "RUNNING");
        card.set("updated", crate::clock::iso(now_s));
        card.set("job", "fill_sheet");
        card.set("note", "Updating rows");
        let mut shown = Snapshot { cards: vec![("group".into(), Card::default()), ("qwen".into(), card.clone())], ..Default::default() };
        shown.activity.insert("qwen".into(), vec!["9:50 AM  RUNNING fill_sheet: starting".into()]);
        shown.contexts.insert("qwen".into(), ContextUse { used: 170_457, total: 1_048_576 });
        shown.stats.insert(
            "qwen".into(),
            HistoryStats {
                jobs_today: 2,
                answers_today: 6,
                working_today: 14 * 60,
                last_reply: Some(ReplyEntry { took: 96, at: now_s - 60 }),
                recent_jobs: vec![JobEntry { name: "fill_sheet".into(), state: "DONE".into(), took: Some(240), at: now_s - 300 }],
            },
        );
        let app = App { shown, ..App::default() };
        let qwen = Agent::from(&serde_json::json!({"name": "qwen", "harness": "hermes", "profile": "qwen"})).unwrap();

        let closed = plain(&body(&app, "qwen", &card, Some(&qwen), 58, 14, false, now_s as f64));
        assert!(closed.iter().any(|l| l.contains("·· recent activity ··")), "{closed:?}");
        assert!(!closed.iter().any(|l| l.contains("TODAY") || l.contains("recent jobs")), "{closed:?}");

        let open = plain(&body(&app, "qwen", &card, Some(&qwen), 58, 14, true, now_s as f64));
        assert!(!open.iter().any(|l| l.contains("·· recent activity ··")), "{open:?}");
        assert!(open.iter().any(|l| l.contains("USED  170K of 1M context (16%)")), "{open:?}");
        assert!(open.iter().any(|l| l.contains("TODAY 2 jobs · 6 answers · 14m working")), "{open:?}");
        assert!(open.iter().any(|l| l.contains("REPLY took 1m 36s, at ")), "{open:?}");
        assert!(open.iter().any(|l| l.contains("·· recent jobs ··")), "{open:?}");
        assert!(open.iter().any(|l| l.contains("fill_sheet") && l.contains("DONE") && l.contains("4m")), "{open:?}");

        // Zero parts omitted from TODAY, and non-today REPLY includes month_day().
        let old_reply_at = crate::clock::parse_iso("2026-12-20T13:53:00Z").unwrap();
        let old_local = Local::at(old_reply_at);
        let mut shown2 = Snapshot { cards: vec![("group".into(), Card::default()), ("qwen".into(), card.clone())], ..Default::default() };
        shown2.stats.insert(
            "qwen".into(),
            HistoryStats {
                jobs_today: 0,
                answers_today: 6,
                working_today: 17 * 60,
                last_reply: Some(ReplyEntry { took: 25, at: old_reply_at }),
                recent_jobs: Vec::new(),
            },
        );
        let app2 = App { shown: shown2, ..App::default() };
        let open2 = plain(&body(&app2, "qwen", &card, Some(&qwen), 58, 14, true, now_s as f64));
        assert!(open2.iter().any(|l| l == "TODAY 6 answers · 17m working"), "{open2:?}");
        let want_reply = format!("REPLY took 25s, {} {}", old_local.month_day(), old_local.clock());
        assert!(open2.iter().any(|l| l == &want_reply), "want {want_reply:?} in {open2:?}");

        // All zeros omits TODAY completely.
        let mut shown3 = Snapshot { cards: vec![("group".into(), Card::default()), ("qwen".into(), card.clone())], ..Default::default() };
        shown3.stats.insert("qwen".into(), HistoryStats::default());
        let app3 = App { shown: shown3, ..App::default() };
        let open3 = plain(&body(&app3, "qwen", &card, Some(&qwen), 58, 14, true, now_s as f64));
        assert!(!open3.iter().any(|l| l.starts_with("TODAY ")), "{open3:?}");
    }

    #[test]
    fn group_card_shows_busy_free_today_and_last_message() {
        use super::super::data::Snapshot;
        let now_s = crate::clock::parse_iso("2026-12-28T16:00:00Z").unwrap();
        let mk = |st: &str, job: &str| {
            let mut c = Card::default();
            c.set("state", st);
            c.set("job", job);
            c.set("updated", crate::clock::iso(now_s));
            c
        };
        let mut group = mk("GROUP", "");
        group.set("note", "Everyone sees it.");
        let shown = Snapshot {
            cards: vec![
                ("group".into(), group.clone()),
                ("claude".into(), mk("IDLE", "")),
                ("qwen".into(), mk("DONE", "")),
                ("antigravity".into(), mk("RUNNING", "card_stats")),
                ("checker".into(), mk("IDLE", "")),
            ],
            group: Some((12, "Antigravity".into(), "9:55 AM".into())),
            group_today: 12,
            ..Default::default()
        };
        let app = App { shown, ..App::default() };
        let open = plain(&body(&app, "group", &group, None, 58, 12, true, now_s as f64));
        assert_eq!(
            open,
            vec![
                "Everyone sees it.",
                "BUSY  Antigravity (card_stats)",
                "FREE  Claude, Qwen, Checker",
                "TODAY 12 messages",
                "12 messages · last from Antigravity at 9:55 AM",
            ]
        );
        let closed = plain(&body(&app, "group", &group, None, 58, 12, false, now_s as f64));
        assert_eq!(closed, vec!["Everyone sees it.", "12 messages · last from Antigravity at 9:55 AM"]);

        // WAITING, BLOCKED, ERROR, and STALE go on STUCK between BUSY and FREE with the worst state's color.
        let shown_stuck = Snapshot {
            cards: vec![
                ("group".into(), group.clone()),
                ("claude".into(), mk("IDLE", "")),
                ("qwen".into(), mk("BLOCKED", "")),
                ("antigravity".into(), mk("RUNNING", "card_stats")),
                ("checker".into(), mk("WAITING", "")),
            ],
            group: Some((12, "Antigravity".into(), "9:55 AM".into())),
            group_today: 12,
            ..Default::default()
        };
        let app_stuck = App { shown: shown_stuck, ..App::default() };
        let rows_stuck = body(&app_stuck, "group", &group, None, 58, 12, true, now_s as f64);
        assert_eq!(
            plain(&rows_stuck),
            vec![
                "Everyone sees it.",
                "BUSY  Antigravity (card_stats)",
                "STUCK Qwen (BLOCKED), Checker (WAITING)",
                "FREE  Claude",
                "TODAY 12 messages",
                "12 messages · last from Antigravity at 9:55 AM",
            ]
        );
        assert_eq!(rows_stuck[2][1].0, Style::ASK, "BLOCKED beats WAITING");

        // ERROR beats BLOCKED -> Style::BAD.
        let mut stale_card = mk("RUNNING", "old_job");
        stale_card.set("updated", crate::clock::iso(now_s - 600));
        let shown_err = Snapshot {
            cards: vec![
                ("group".into(), group.clone()),
                ("qwen".into(), mk("BLOCKED", "")),
                ("checker".into(), mk("ERROR", "")),
                ("antigravity".into(), stale_card),
            ],
            ..Default::default()
        };
        let app_err = App { shown: shown_err, ..App::default() };
        let rows_err = body(&app_err, "group", &group, None, 58, 12, true, now_s as f64);
        assert_eq!(plain(&rows_err), vec!["Everyone sees it.", "STUCK Qwen (BLOCKED), Checker (ERROR), Antigravity (STALE)"]);
        assert_eq!(rows_err[1][1].0, Style::BAD, "ERROR/STALE is worst");

        // Only WAITING -> Style::WARN.
        let shown_wait =
            Snapshot { cards: vec![("group".into(), group.clone()), ("checker".into(), mk("WAITING", ""))], ..Default::default() };
        let app_wait = App { shown: shown_wait, ..App::default() };
        let rows_wait = body(&app_wait, "group", &group, None, 58, 12, true, now_s as f64);
        assert_eq!(plain(&rows_wait), vec!["Everyone sees it.", "STUCK Checker (WAITING)"]);
        assert_eq!(rows_wait[1][1].0, Style::WARN);
    }

    #[test]
    fn long_stats_and_wide_chars_clip_to_card_width() {
        use super::super::data::{JobEntry, Snapshot};
        let now_s = crate::clock::parse_iso("2026-12-28T16:00:00Z").unwrap();
        let mut card = Card::default();
        card.set("state", "RUNNING");
        card.set("updated", crate::clock::iso(now_s));
        card.set("job", "日本語のとても長いジョブ名");
        card.set("note", "Note with 日本語 characters");
        let mut shown = Snapshot { cards: vec![("group".into(), Card::default()), ("qwen".into(), card.clone())], ..Default::default() };
        shown.stats.insert(
            "qwen".into(),
            HistoryStats {
                jobs_today: 3,
                answers_today: 5,
                working_today: 1200,
                last_reply: None,
                recent_jobs: vec![JobEntry {
                    name: "日本語のとても長いジョブ名_レポート_最終版".into(),
                    state: "DONE".into(),
                    took: Some(360),
                    at: now_s - 60,
                }],
            },
        );
        let mut app = App { width: 190, show_thinking: true, shown, ..App::default() };
        let mut s = Screen::new(190, 40);
        draw(&mut app, &mut s);
        let lines = plain(&body(&app, "qwen", &card, None, 36, 10, true, now_s as f64));
        for line in lines {
            assert!(text_width(&line) <= 36, "overflowed ({} > 36): {line}", text_width(&line));
        }
        // Check rendered card border on the right side of the left column stays intact at display column left_w - 1.
        let left_w = (190 * 29 / 100).clamp(56, 70);
        for row in s.text().lines().skip(6).take(30) {
            if !row.starts_with('│') && !row.starts_with('║') {
                continue;
            }
            let (mut col, mut border_char) = (0, None);
            for ch in row.chars() {
                if col == left_w - 1 {
                    border_char = Some(ch);
                    break;
                }
                col += crate::ui::screen::width(ch);
            }
            assert!(matches!(border_char, Some('│' | '║')), "left border missing at col {}: {row:?}", left_w - 1);
        }
    }
}
