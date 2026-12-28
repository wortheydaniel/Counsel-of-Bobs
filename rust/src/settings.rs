//! What can be changed without building again: `settings.json` in bobs' folder. What it leaves out keeps the value here.

use crate::agents::Agent;
use serde_json::Value;
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    /// Your first name. The agents use it. Empty: your login name.
    pub owner: String,
    /// One sentence that the agents should know about you.
    pub about_owner: String,
    /// What the team mostly works on.
    pub work: String,
    /// The computer's name on the board. Empty: its own name.
    pub computer: String,
    /// A city or postal code for weather. Empty: no weather lookup (no request goes to the internet).
    pub weather: String,
    /// Your local model server's address, without `/v1`, for the line on the board. Empty: no such line.
    pub model_server: String,
    /// A folder the agents work on besides bobs' own folder. Empty: only bobs' own folder.
    pub work_folder: String,
    /// Files and folders with your standing rules. Every agent gets them with every job.
    pub rules: Vec<String>,
    /// Who hands out the work and answers the group last. Empty: the first agent in `agents`.
    pub lead: String,
    /// Who gets the review jobs, and keeps the team lessons short.
    pub reviewer: String,
    /// The team, in the order of its cards.
    pub agents: Vec<Agent>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            owner: String::new(),
            about_owner: String::new(),
            work: String::new(),
            computer: String::new(),
            weather: String::new(),
            model_server: String::new(),
            work_folder: String::new(),
            rules: vec!["rules".into()],
            lead: String::new(),
            reviewer: String::new(),
            agents: Vec::new(),
        }
    }
}

impl Settings {
    /// A file that's missing or broken counts as empty, so a typo never stops the board. `bobs doctor` says what's wrong with it.
    pub fn load(root: &Path) -> Self {
        Self::read(root).unwrap_or_default().with_names()
    }

    pub fn read(root: &Path) -> Result<Self, String> {
        let path = root.join("settings.json");
        let Ok(text) = std::fs::read_to_string(&path) else { return Ok(Self::default()) };
        Self::from(&text).map_err(|e| format!("settings.json: {e}"))
    }

    /// The names that were left out, from the computer.
    fn with_names(mut self) -> Self {
        if self.owner.is_empty() {
            let login = std::env::var("USER").unwrap_or_default();
            let mut letters = login.chars();
            self.owner = letters.next().map_or("the owner".into(), |first| first.to_uppercase().chain(letters).collect());
        }
        if self.computer.is_empty() {
            let name = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
            self.computer = if name.trim().is_empty() { "desktop".into() } else { name.trim().into() };
        }
        self
    }

    /// Who an agent works for, for its instructions.
    pub fn whose_helper(&self) -> String {
        let about = self.about_owner.trim().trim_end_matches('.');
        let about = if about.is_empty() { String::new() } else { format!(" ({about})") };
        format!("{}'s helper{about}", self.owner)
    }

    /// The effective lead agent name: explicit `lead`, or the first agent when `lead` is empty.
    pub fn effective_lead(&self) -> Option<&str> {
        if !self.lead.is_empty() {
            return Some(&self.lead);
        }
        self.agents.first().map(|a| a.name.as_str())
    }

    pub(crate) fn from(text: &str) -> Result<Self, String> {
        let all: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
        let all = all.as_object().ok_or("it has to be one { ... }")?;
        let mut s = Self::default();
        for (name, value) in all {
            let to = match name.as_str() {
                "agents" => {
                    let list = value.as_array().ok_or("agents has to be a list, [ ... ]")?;
                    s.agents = list.iter().map(Agent::from).collect::<Result<_, _>>()?;
                    continue;
                }
                "rules" => {
                    s.rules = texts(name, value)?;
                    continue;
                }
                "owner" => &mut s.owner,
                "about_owner" => &mut s.about_owner,
                "work" => &mut s.work,
                "computer" => &mut s.computer,
                "weather" => &mut s.weather,
                "model_server" => &mut s.model_server,
                "work_folder" => &mut s.work_folder,
                "lead" => &mut s.lead,
                "reviewer" => &mut s.reviewer,
                other => return Err(format!("there's no setting called {other}")),
            };
            *to = value.as_str().ok_or(format!("{name} has to be text"))?.to_string();
        }
        s.model_server.truncate(s.model_server.trim_end_matches('/').trim_end_matches("/v1").len());
        s.check()?;
        Ok(s)
    }

    /// Change or remove one text setting (`model`/`effort` on an agent, or `lead`/`reviewer` at top level)
    /// while leaving every other byte of `settings.json` unchanged.
    pub fn set_value(root: &Path, agent: Option<&str>, key: &str, value: Option<&str>) -> Result<Self, String> {
        let path = root.join("settings.json");
        if !path.is_file() {
            return Err("settings.json isn't there yet; add an agent first".into());
        }
        let text = std::fs::read_to_string(&path).map_err(|e| format!("couldn't read settings.json: {e}"))?;
        let (edited, new) = edit_checked(&text, agent, key, value)?;
        save_checked(root, &text, &edited)?;
        Ok(new)
    }

    /// Add an agent to the end of `agents` in `settings.json`, matching the file's style and leaving every other byte unchanged.
    /// Creates `settings.json` with just the new agent (which becomes the lead) if it doesn't exist yet.
    pub fn add_agent(root: &Path, entry: &NewAgent) -> Result<Self, String> {
        let path = root.join("settings.json");
        if !path.is_file() {
            let (edited, new) = new_file_with_agent(entry)?;
            crate::paths::replace_private(&path, edited.as_bytes()).map_err(|e| format!("couldn't save settings.json: {e}"))?;
            return Ok(new);
        }
        let text = std::fs::read_to_string(&path).map_err(|e| format!("couldn't read settings.json: {e}"))?;
        let (edited, new) = add_agent_checked(&text, entry)?;
        save_checked(root, &text, &edited)?;
        Ok(new)
    }

    /// Remove an agent from `agents` in `settings.json` while leaving every other byte unchanged.
    pub fn remove_agent(root: &Path, name: &str) -> Result<Self, String> {
        let path = root.join("settings.json");
        if !path.is_file() {
            return Err("settings.json isn't there yet; add an agent first".into());
        }
        let text = std::fs::read_to_string(&path).map_err(|e| format!("couldn't read settings.json: {e}"))?;
        let (edited, new) = remove_agent_checked(&text, name)?;
        save_checked(root, &text, &edited)?;
        Ok(new)
    }

    fn check(&self) -> Result<(), String> {
        let is_there = |name: &str| self.agents.iter().any(|a| a.name == name);
        for (i, agent) in self.agents.iter().enumerate() {
            if self.agents[..i].iter().any(|a| a.name == agent.name) {
                return Err(format!("there are two agents called {}", agent.name));
            }
        }
        if !self.lead.is_empty() && !is_there(&self.lead) {
            return Err(format!("the lead is {}, but there's no such agent", self.lead));
        }
        if !self.reviewer.is_empty() && !is_there(&self.reviewer) {
            return Err(format!("the reviewer is {}, but there's no such agent", self.reviewer));
        }
        Ok(())
    }
}

/// A new agent entry to append to `agents` in `settings.json`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NewAgent {
    pub name: String,
    pub harness: String,
    /// Hermes profile name; ignored for other harnesses.
    pub profile: String,
    /// ACP executable and arguments; used only when `harness` is `"acp"`.
    pub command: Vec<String>,
    pub model: String,
    pub local: bool,
    /// What it's for, as the other agents see it. Left out of the file when empty.
    pub role: String,
}

impl NewAgent {
    pub(crate) fn to_value(&self) -> Value {
        let mut map = serde_json::Map::new();
        for (k, v) in self.entries() {
            map.insert(k.into(), v);
        }
        Value::Object(map)
    }

    /// Ordered `(key, value)` JSON pairs for this entry, omitting empty optionals.
    fn entries(&self) -> Vec<(&'static str, Value)> {
        let mut out = vec![("name", Value::String(self.name.clone())), ("harness", Value::String(self.harness.clone()))];
        if self.harness == "hermes" && !self.profile.is_empty() {
            out.push(("profile", Value::String(self.profile.clone())));
        } else if self.harness == "acp" {
            out.push(("command", Value::Array(self.command.iter().cloned().map(Value::String).collect())));
        }
        if !self.model.is_empty() {
            out.push(("model", Value::String(self.model.clone())));
        }
        if self.local {
            out.push(("local", Value::Bool(true)));
        }
        if !self.role.is_empty() {
            out.push(("role", Value::String(self.role.clone())));
        }
        out
    }

    fn fields(&self) -> Result<Vec<(&'static str, String)>, String> {
        self.entries()
            .into_iter()
            .map(|(k, v)| {
                let s = match v {
                    Value::Array(items) => {
                        let enc: Vec<String> =
                            items.iter().map(serde_json::to_string).collect::<Result<_, _>>().map_err(|e| e.to_string())?;
                        format!("[{}]", enc.join(", "))
                    }
                    other => serde_json::to_string(&other).map_err(|e| e.to_string())?,
                };
                Ok((k, s))
            })
            .collect()
    }
}

/// Backs up the old bytes to `settings.json.bak` and atomically replaces `settings.json` only if something changed.
fn save_checked(root: &Path, old_text: &str, edited: &str) -> Result<(), String> {
    if edited != old_text {
        crate::paths::replace_private(&root.join("settings.json.bak"), old_text.as_bytes())
            .map_err(|e| format!("couldn't back up settings.json: {e}"))?;
        crate::paths::replace_private(&root.join("settings.json"), edited.as_bytes())
            .map_err(|e| format!("couldn't save settings.json: {e}"))?;
    }
    Ok(())
}

/// Formatting detected from the existing file so inserted entries match it.
struct ObjStyle<'a> {
    nl: &'a str,
    elem_indent: String,
    field_indent: String,
    colon: &'a str,
    comma: &'a str,
    one_line: bool,
}

fn format_obj(fields: &[(&str, String)], st: &ObjStyle<'_>) -> String {
    let pairs: Vec<String> = fields.iter().map(|(k, v)| format!("\"{k}\"{}{v}", st.colon)).collect();
    if st.one_line {
        format!("{{{}}}", pairs.join(st.comma))
    } else {
        let sep = format!(",{}{}", st.nl, st.field_indent);
        format!("{{{}{}{}{}{}}}", st.nl, st.field_indent, pairs.join(&sep), st.nl, st.elem_indent)
    }
}

fn detect_sep(snippet: &str) -> (&str, &str) {
    (if snippet.contains("\": ") { ": " } else { ":" }, if snippet.contains(", \"") { ", " } else { "," })
}

/// Byte spans `(start, end)` of each object in the JSON array starting at `arr_start`.
fn array_elements(text: &str, arr_start: usize) -> Result<Vec<(usize, usize)>, String> {
    let bytes = text.as_bytes();
    if bytes.get(arr_start) != Some(&b'[') {
        return Err("agents has to be a list".into());
    }
    let (mut i, mut out) = (skip_ws(text, arr_start + 1), Vec::new());
    while i < bytes.len() && bytes[i] != b']' {
        let (_, end) = object_members(text, i)?;
        out.push((i, end));
        i = skip_ws(text, end);
        if bytes.get(i) == Some(&b',') {
            i = skip_ws(text, i + 1);
        } else if bytes.get(i) != Some(&b']') {
            return Err("expected ',' or ']'".into());
        }
    }
    if bytes.get(i) != Some(&b']') {
        return Err("expected ']'".into());
    }
    Ok(out)
}

/// Builds `[entry]` matching the file's line endings and spacing.
fn format_single_array(fields: &[(&str, String)], text: &str, root_indent: &str) -> String {
    let (nl, one_line, (colon, comma)) = (if text.contains("\r\n") { "\r\n" } else { "\n" }, !text.contains('\n'), detect_sep(text));
    let ei = format!("{root_indent}  ");
    let st = ObjStyle { nl, elem_indent: ei.clone(), field_indent: format!("{ei}  "), colon, comma, one_line };
    let a = format_obj(fields, &st);
    if one_line { format!("[{a}]") } else { format!("[{nl}{ei}{a}{nl}{root_indent}]") }
}

fn new_file_with_agent(entry: &NewAgent) -> Result<(String, Settings), String> {
    let edited = format!("{{\n  \"agents\": {}\n}}\n", format_single_array(&entry.fields()?, "\n", "  "));
    let new = Settings::from(&edited).map_err(|e| format!("refused to save invalid settings.json: {e}"))?;
    let expected = Settings { agents: vec![Agent::from(&entry.to_value())?], ..Settings::default() };
    if new != expected {
        return Err("the edit would have changed something else, so nothing was written".into());
    }
    Ok((edited, new))
}

/// Safety check: re-parses the edited text and confirms only the intended agent was added.
fn add_agent_checked(text: &str, entry: &NewAgent) -> Result<(String, Settings), String> {
    let added_agent = Agent::from(&entry.to_value())?;
    let old = Settings::from(text).map_err(|e| format!("settings.json: {e}"))?;
    let edited = add_agent_text(text, entry)?;
    let new = Settings::from(&edited).map_err(|e| format!("refused to save invalid settings.json: {e}"))?;
    let mut expected = old;
    expected.agents.push(added_agent);
    if new != expected {
        return Err("the edit would have changed something else, so nothing was written".into());
    }
    Ok((edited, new))
}

/// Inserts `entry` into the raw JSON text, preserving surrounding bytes and element layout (one-line vs multi-line).
fn add_agent_text(text: &str, entry: &NewAgent) -> Result<String, String> {
    let nl = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let fields = entry.fields()?;
    let root_start = skip_ws(text, 0);
    let (root_members, root_end) = object_members(text, root_start)?;
    let Some(agents_m) = root_members.iter().find(|m| m.key == "agents") else {
        let (colon, comma) = detect_sep(text);
        let root_indent = root_members.last().filter(|l| is_own_line(text, l.key_start)).map_or("  ", |l| leading_ws(text, l.key_start));
        let pair = format!("\"agents\"{colon}{}", format_single_array(&fields, text, root_indent));
        let Some(last) = root_members.last() else {
            let inner = root_start + 1;
            return Ok(format!("{}{pair}{}", &text[..inner], &text[root_end.saturating_sub(1).max(inner)..]));
        };
        return Ok(insert_after_member(text, last, &pair, nl, comma));
    };
    let elems = array_elements(text, agents_m.val_start)?;
    let Some(&(last_s, last_e)) = elems.last() else {
        let root_indent = if is_own_line(text, agents_m.key_start) { leading_ws(text, agents_m.key_start) } else { "  " };
        return Ok(format!(
            "{}{}{}",
            &text[..agents_m.val_start],
            format_single_array(&fields, text, root_indent),
            &text[agents_m.val_end..]
        ));
    };
    let last_slice = &text[last_s..last_e];
    let elem_one_line = !last_slice.contains('\n');
    let (colon, comma) = detect_sep(last_slice);
    let elem_indent = leading_ws(text, last_s).to_string();
    let field_indent = object_members(text, last_s)
        .ok()
        .and_then(|(ms, _)| ms.first().map(|m| leading_ws(text, m.key_start).to_string()))
        .filter(|_| !elem_one_line)
        .unwrap_or_else(|| format!("{elem_indent}  "));
    let st = ObjStyle { nl, elem_indent: elem_indent.clone(), field_indent, colon, comma, one_line: elem_one_line };
    let formatted = format_obj(&fields, &st);
    if text[agents_m.val_start..agents_m.val_end].contains('\n') && is_own_line(text, last_s) {
        Ok(format!("{},{nl}{elem_indent}{formatted}{}", &text[..last_e], &text[last_e..]))
    } else {
        let gap = if elems.len() > 1 && text[elems[elems.len() - 2].1..last_s].contains(", ") { " " } else { "" };
        Ok(format!("{},{gap}{formatted}{}", &text[..last_e], &text[last_e..]))
    }
}

/// Safety check: re-parses the edited text and confirms only the named agent was removed.
fn remove_agent_checked(text: &str, name: &str) -> Result<(String, Settings), String> {
    let old = Settings::from(text).map_err(|e| format!("settings.json: {e}"))?;
    let edited = remove_agent_text(text, name)?;
    let new = Settings::from(&edited).map_err(|e| format!("refused to save invalid settings.json: {e}"))?;
    let mut expected = old;
    expected.agents.retain(|a| !a.name.eq_ignore_ascii_case(name));
    if new != expected {
        return Err("the edit would have changed something else, so nothing was written".into());
    }
    Ok((edited, new))
}

/// Removes the agent object matching `name` (case-insensitive) from raw JSON text.
fn remove_agent_text(text: &str, name: &str) -> Result<String, String> {
    let (root_members, _) = object_members(text, skip_ws(text, 0))?;
    let agents_m = root_members.iter().find(|m| m.key == "agents").ok_or("settings.json has no agents list")?;
    let elems = array_elements(text, agents_m.val_start)?;
    let idx = elems
        .iter()
        .position(|&(s, _)| {
            object_members(text, s).ok().is_some_and(|(ms, _)| {
                ms.iter().find(|m| m.key == "name").is_some_and(|nm| {
                    serde_json::from_str::<String>(&text[nm.val_start..nm.val_end]).is_ok_and(|p| p.eq_ignore_ascii_case(name))
                })
            })
        })
        .ok_or_else(|| format!("there's no agent called {name} in settings.json"))?;
    let (s, e) = elems[idx];
    Ok(remove_span(text, s, e, idx.checked_sub(1).map(|i| elems[i].1)))
}

/// Inserts `"key": value` after member `a`, matching multi-line indentation or single-line comma style.
fn insert_after_member(text: &str, a: &Member, pair: &str, nl: &str, inline_comma: &str) -> String {
    let after = skip_ws(text, a.val_end);
    let has_comma = text.as_bytes().get(after) == Some(&b',');
    let rest_end = skip_hws(text, if has_comma { after + 1 } else { a.val_end });
    if let Some(nl_len) = newline_len(&text[rest_end..])
        && is_own_line(text, a.key_start)
    {
        let (indent, insert_at) = (leading_ws(text, a.key_start), rest_end + nl_len);
        if has_comma {
            return format!("{}{indent}{pair},{nl}{}", &text[..insert_at], &text[insert_at..]);
        }
        return format!("{},{}{indent}{pair}{nl}{}", &text[..a.val_end], &text[a.val_end..insert_at], &text[insert_at..]);
    }
    format!("{}{inline_comma}{pair}{}", &text[..a.val_end], &text[a.val_end..])
}

/// Deletes the span `[start..end]` and cleans up whichever comma belonged to it (trailing, or leading if last).
fn remove_span(text: &str, start: usize, end: usize, prev_end: Option<usize>) -> String {
    let after = skip_ws(text, end);
    let has_comma = text.as_bytes().get(after) == Some(&b',');
    let rest_end = skip_hws(text, if has_comma { after + 1 } else { end });
    let nl_len = newline_len(&text[rest_end..]);
    if is_own_line(text, start) && (nl_len.is_some() || rest_end == text.len()) {
        let (ls, le) = (line_start(text, start), rest_end + nl_len.unwrap_or(0));
        if !has_comma && let Some(prev_comma) = prev_end.map(|p| skip_ws(text, p)).filter(|&c| text.as_bytes().get(c) == Some(&b',')) {
            return format!("{}{}{}", &text[..prev_comma], &text[prev_comma + 1..ls], &text[le..]);
        }
        return format!("{}{}", &text[..ls], &text[le..]);
    }
    if has_comma {
        return format!("{}{}", &text[..start], &text[skip_hws(text, after + 1)..]);
    }
    if let Some(prev_comma) = prev_end.map(|p| skip_ws(text, p)).filter(|&c| text.as_bytes().get(c) == Some(&b',')) {
        return format!("{}{}", &text[..prev_comma], &text[end..]);
    }
    format!("{}{}", &text[..start], &text[end..])
}

/// A list of texts.
pub fn texts(name: &str, value: &Value) -> Result<Vec<String>, String> {
    let all = value.as_array().and_then(|a| a.iter().map(|v| Some(v.as_str()?.to_string())).collect::<Option<Vec<_>>>());
    all.ok_or(format!("{name} has to be a list, such as [\"one\", \"two\"]"))
}

/// Where one `"key": value` of a JSON object is in the text.
///
/// The file is the owner's: written out again by `serde_json`, it would lose its order, spacing and line breaks. So a change goes into the
/// text itself, and the `_checked` functions read the result back before it's saved.
struct Member {
    key: String,
    key_start: usize,
    val_start: usize,
    val_end: usize,
}

/// Safety check: re-parses the edited text and confirms no other setting changed.
fn edit_checked(text: &str, agent: Option<&str>, key: &str, value: Option<&str>) -> Result<(String, Settings), String> {
    let old = Settings::from(text).map_err(|e| format!("settings.json: {e}"))?;
    let edited = edit_text(text, agent, key, value)?;
    let new = Settings::from(&edited).map_err(|e| format!("refused to save invalid settings.json: {e}"))?;
    let mut expected = old;
    let new_val = value.unwrap_or("");
    match (agent, key) {
        (None, "lead") => expected.lead = new_val.to_string(),
        (None, "reviewer") => expected.reviewer = new_val.to_string(),
        (Some(name), "model") => {
            expected.agents.iter_mut().find(|a| a.name == name).ok_or(format!("there's no agent called {name}"))?.model =
                new_val.to_string();
        }
        (Some(name), "effort") => {
            expected.agents.iter_mut().find(|a| a.name == name).ok_or(format!("there's no agent called {name}"))?.effort =
                new_val.to_string();
        }
        _ => return Err(format!("can't change {key}")),
    }
    if new != expected {
        return Err("the edit would have changed something else, so nothing was written".into());
    }
    Ok((edited, new))
}

/// Edits one key inside the root object or an agent object while leaving all other bytes untouched.
fn edit_text(text: &str, agent: Option<&str>, key: &str, value: Option<&str>) -> Result<String, String> {
    let root_start = skip_ws(text, 0);
    let (root_members, _) = object_members(text, root_start)?;
    let root_end = text.len();
    let (members, obj_start, obj_end) = match agent {
        None => (root_members, root_start, root_end),
        Some(name) => {
            let start = find_agent_object(text, &root_members, name)?;
            let (m, end) = object_members(text, start)?;
            (m, start, end)
        }
    };
    let found = members.iter().position(|m| m.key == key);
    let Some(value) = value else {
        let Some(idx) = found else { return Ok(text.to_string()) };
        return Ok(remove_member(text, &members, idx));
    };
    let encoded = serde_json::to_string(value).map_err(|e| e.to_string())?;
    if let Some(idx) = found {
        let m = &members[idx];
        return Ok(format!("{}{encoded}{}", &text[..m.val_start], &text[m.val_end..]));
    }
    let anchor = if agent.is_some() {
        members.iter().position(|m| m.key == "harness").or_else(|| members.len().checked_sub(1))
    } else {
        members.len().checked_sub(1)
    };
    let pair = format!("{}: {encoded}", serde_json::to_string(key).map_err(|e| e.to_string())?);
    let Some(anchor_idx) = anchor else {
        let inner = obj_start + 1;
        let close = obj_end.saturating_sub(1).max(inner);
        return Ok(format!("{}{pair}{}", &text[..inner], &text[close..]));
    };
    let nl = if text.contains("\r\n") { "\r\n" } else { "\n" };
    Ok(insert_after_member(text, &members[anchor_idx], &pair, nl, ", "))
}

fn remove_member(text: &str, members: &[Member], idx: usize) -> String {
    let m = &members[idx];
    remove_span(text, m.key_start, m.val_end, idx.checked_sub(1).map(|i| members[i].val_end))
}

fn find_agent_object(text: &str, root: &[Member], agent: &str) -> Result<usize, String> {
    let agents = root.iter().find(|m| m.key == "agents").ok_or("settings.json has no agents list")?;
    for (start, _) in array_elements(text, agents.val_start)? {
        let (members, _) = object_members(text, start)?;
        if let Some(name) = members.iter().find(|m| m.key == "name")
            && let Ok(parsed) = serde_json::from_str::<String>(&text[name.val_start..name.val_end])
            && parsed.eq_ignore_ascii_case(agent)
        {
            return Ok(start);
        }
    }
    Err(format!("there's no agent called {agent} in settings.json"))
}

/// Returns the members and closing byte offset of the JSON object starting at `start`.
fn object_members(text: &str, start: usize) -> Result<(Vec<Member>, usize), String> {
    let bytes = text.as_bytes();
    if bytes.get(start) != Some(&b'{') {
        return Err("expected '{'".into());
    }
    let (mut i, mut out) = (skip_ws(text, start + 1), Vec::new());
    while i < bytes.len() && bytes[i] != b'}' {
        let key_start = i;
        let (key_end, key) = scan_string(text, i)?;
        i = skip_ws(text, key_end);
        if bytes.get(i) != Some(&b':') {
            return Err("expected ':'".into());
        }
        let val_start = skip_ws(text, i + 1);
        let val_end = scan_value_end(text, val_start)?;
        out.push(Member { key, key_start, val_start, val_end });
        i = skip_ws(text, val_end);
        if bytes.get(i) == Some(&b',') {
            i = skip_ws(text, i + 1);
        } else if bytes.get(i) != Some(&b'}') {
            return Err("expected ',' or '}'".into());
        }
    }
    if bytes.get(i) != Some(&b'}') {
        return Err("expected '}'".into());
    }
    Ok((out, i + 1))
}

fn scan_string(text: &str, start: usize) -> Result<(usize, String), String> {
    let bytes = text.as_bytes();
    if bytes.get(start) != Some(&b'"') {
        return Err("expected string".into());
    }
    let mut i = start + 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b'"' => {
                let end = i + 1;
                let parsed = serde_json::from_str::<String>(&text[start..end]).map_err(|e| e.to_string())?;
                return Ok((end, parsed));
            }
            _ => i += 1,
        }
    }
    Err("unterminated string".into())
}

/// Where the value that starts at `start` ends, whatever kind it is.
fn scan_value_end(text: &str, start: usize) -> Result<usize, String> {
    let bytes = text.as_bytes();
    match bytes.get(start) {
        Some(b'"') => scan_string(text, start).map(|(end, _)| end),
        Some(b'{' | b'[') => {
            let mut i = start + 1;
            let mut depth = 1usize;
            while i < bytes.len() && depth > 0 {
                match bytes[i] {
                    b'"' => i = scan_string(text, i)?.0,
                    b'{' | b'[' => {
                        depth += 1;
                        i += 1;
                    }
                    b'}' | b']' => {
                        depth -= 1;
                        i += 1;
                    }
                    _ => i += 1,
                }
            }
            if depth == 0 { Ok(i) } else { Err("unterminated container".into()) }
        }
        Some(_) => {
            let mut i = start;
            while i < bytes.len() && !matches!(bytes[i], b',' | b'}' | b']' | b' ' | b'\t' | b'\r' | b'\n') {
                i += 1;
            }
            Ok(i)
        }
        None => Err("unexpected end of JSON".into()),
    }
}

fn skip_ws(text: &str, mut i: usize) -> usize {
    let bytes = text.as_bytes();
    while i < bytes.len() && matches!(bytes[i], b' ' | b'\t' | b'\r' | b'\n') {
        i += 1;
    }
    i
}

fn skip_hws(text: &str, mut i: usize) -> usize {
    let bytes = text.as_bytes();
    while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') {
        i += 1;
    }
    i
}

fn newline_len(rest: &str) -> Option<usize> {
    if rest.starts_with("\r\n") {
        Some(2)
    } else if rest.starts_with('\n') {
        Some(1)
    } else {
        None
    }
}

fn line_start(text: &str, pos: usize) -> usize {
    text[..pos].rfind('\n').map_or(0, |i| i + 1)
}

fn leading_ws(text: &str, pos: usize) -> &str {
    let start = line_start(text, pos);
    let end = skip_hws(text, start);
    &text[start..end]
}

/// True if only spaces or tabs appear before `pos` on its line.
fn is_own_line(text: &str, pos: usize) -> bool {
    let start = line_start(text, pos);
    text[start..pos].bytes().all(|b| matches!(b, b' ' | b'\t'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_default_has_no_agents_and_no_weather() {
        let s = Settings::default();
        assert!(s.agents.is_empty());
        assert!(s.lead.is_empty());
        assert!(s.effective_lead().is_none());
        assert!(s.weather.is_empty());
        assert!(s.model_server.is_empty());
        assert!(!s.with_names().owner.is_empty() && !Settings::default().with_names().computer.is_empty());
    }

    #[test]
    fn only_what_is_there_changes() {
        let s = Settings::from(r#"{"weather": "00000", "model_server": "http://localhost:1234/v1/", "computer": "desk"}"#).unwrap();
        assert_eq!((s.weather.as_str(), s.model_server.as_str(), s.computer.as_str()), ("00000", "http://localhost:1234", "desk"));
        assert!(s.agents.is_empty());
        let with_lead =
            Settings::from(r#"{"agents": [{"name": "qwen", "harness": "hermes"}, {"name": "claude", "harness": "claude"}]}"#).unwrap();
        assert_eq!(with_lead.effective_lead(), Some("qwen"), "first agent leads when lead is omitted");
        for bad in ["{", "[]", r#"{"wether": "x"}"#, r#"{"weather": 5}"#, r#"{"rules": "x"}"#, r#"{"lead": "qwen"}"#] {
            assert!(Settings::from(bad).is_err(), "{bad}");
        }
        let two = r#"{"agents": [{"name": "claude", "harness": "claude"}, {"name": "claude", "harness": "agy"}]}"#;
        assert!(Settings::from(two).unwrap_err().contains("two agents"));
    }

    #[test]
    fn edit_and_check_cases() {
        use crate::desk::Temp;
        let orig = "{\n  \"owner\": \"Alex\",\n  \"reviewer\": \"checker\",\n  \"agents\": [\n    {\n      \"name\": \"claude\",\n      \"harness\": \"claude\",\n      \"about\": \"uses \\\"}\\\" inside {text}\"\n    },\n    {\n      \"name\": \"qwen\",\n      \"harness\": \"hermes\",\n      \"model\": \"alpha-1\",\n      \"notes\": [\"a}\", \"b\"]\n    },\n    {\n      \"name\": \"checker\",\n      \"harness\": \"hermes\",\n      \"effort\": \"high\"\n    }\n  ]\n}\n";
        let escaped = "m\"\\}\n日本";
        let changed = edit_checked(orig, Some("qwen"), "model", Some(escaped)).unwrap().0;
        let want_val = serde_json::to_string(escaped).unwrap();
        assert_eq!(changed, orig.replacen("\"alpha-1\"", &want_val, 1));
        let added = edit_checked(orig, Some("claude"), "effort", Some("high")).unwrap().0;
        let needle = "\"harness\": \"claude\",\n";
        let at = orig.find(needle).unwrap() + needle.len();
        assert_eq!(added, format!("{}      \"effort\": \"high\",\n{}", &orig[..at], &orig[at..]));
        let rm_mid = edit_checked(orig, Some("qwen"), "model", None).unwrap().0;
        assert_eq!(rm_mid, orig.replacen("      \"model\": \"alpha-1\",\n", "", 1));
        let rm_last = edit_checked(orig, Some("checker"), "effort", None).unwrap().0;
        assert_eq!(rm_last, orig.replacen(",\n      \"effort\": \"high\"\n", "\n", 1));
        let lead = edit_checked(orig, None, "lead", Some("qwen")).unwrap().0;
        assert_eq!(lead, orig.replacen("  ]\n}\n", "  ],\n  \"lead\": \"qwen\"\n}\n", 1));
        let rm_rev = edit_checked(orig, None, "reviewer", None).unwrap().0;
        assert_eq!(rm_rev, orig.replacen("  \"reviewer\": \"checker\",\n", "", 1));
        let re_add_rev = edit_checked(&rm_rev, None, "reviewer", Some("qwen")).unwrap().0;
        assert!(re_add_rev.ends_with("  ],\n  \"reviewer\": \"qwen\"\n}\n"), "{re_add_rev}");
        let one = r#"{"owner":"Alex","lead":"claude","reviewer":"checker","agents":[{"name":"claude","harness":"claude"},{"name":"checker","harness":"hermes","model":"m1"}]}"#;
        let one_add = edit_checked(one, Some("claude"), "model", Some("sonnet")).unwrap().0;
        assert_eq!(
            one_add,
            r#"{"owner":"Alex","lead":"claude","reviewer":"checker","agents":[{"name":"claude","harness":"claude", "model": "sonnet"},{"name":"checker","harness":"hermes","model":"m1"}]}"#
        );
        let one_rm_rev = edit_checked(one, None, "reviewer", None).unwrap().0;
        assert_eq!(
            one_rm_rev,
            r#"{"owner":"Alex","lead":"claude","agents":[{"name":"claude","harness":"claude"},{"name":"checker","harness":"hermes","model":"m1"}]}"#
        );
        let one_rm_last = edit_checked(one, Some("checker"), "model", None).unwrap().0;
        assert_eq!(
            one_rm_last,
            r#"{"owner":"Alex","lead":"claude","reviewer":"checker","agents":[{"name":"claude","harness":"claude"},{"name":"checker","harness":"hermes"}]}"#
        );
        let temp = Temp::new();
        assert!(Settings::set_value(&temp.0, None, "lead", Some("qwen")).unwrap_err().contains("isn't there yet"));
        std::fs::write(temp.0.join("settings.json"), orig).unwrap();
        assert!(Settings::set_value(&temp.0, None, "lead", Some("nobody")).is_err());
        assert_eq!(std::fs::read_to_string(temp.0.join("settings.json")).unwrap(), orig);
        assert!(!temp.0.join("settings.json.bak").exists());
        Settings::set_value(&temp.0, Some("qwen"), "model", Some("beta-2")).unwrap();
        assert_eq!(std::fs::read_to_string(temp.0.join("settings.json.bak")).unwrap(), orig);
        assert!(std::fs::read_to_string(temp.0.join("settings.json")).unwrap().contains("\"beta-2\""));
    }

    #[test]
    fn add_and_remove_agent_preserve_bytes_and_style() {
        use crate::desk::Temp;
        use std::os::unix::fs::PermissionsExt;
        let entry = |name: &str, harness: &str, profile: &str, model: &str, local: bool, role: &str| NewAgent {
            name: name.into(),
            harness: harness.into(),
            profile: profile.into(),
            command: Vec::new(),
            model: model.into(),
            local,
            role: role.into(),
        };

        let orig = "{\n  \"owner\": \"Alex\",\n  \"about_owner\": \"keep \\\"}\\\" {exact}\",\n  \"lead\": \"claude\",\n  \"reviewer\": \"checker\",\n  \"agents\": [\n    {\n      \"name\": \"claude\",\n      \"harness\": \"claude\"\n    },\n    {\n      \"name\": \"qwen\",\n      \"harness\": \"hermes\",\n      \"profile\": \"qwen\"\n    },\n    {\n      \"name\": \"checker\",\n      \"harness\": \"hermes\",\n      \"profile\": \"checker\"\n    }\n  ]\n}\n";
        let kim = entry("kim", "hermes", "kim", "demo-model", true, "research");
        let added = add_agent_checked(orig, &kim).unwrap().0;
        let want_tail = "    {\n      \"name\": \"checker\",\n      \"harness\": \"hermes\",\n      \"profile\": \"checker\"\n    },\n    {\n      \"name\": \"kim\",\n      \"harness\": \"hermes\",\n      \"profile\": \"kim\",\n      \"model\": \"demo-model\",\n      \"local\": true,\n      \"role\": \"research\"\n    }\n  ]\n}\n";
        assert!(added.ends_with(want_tail), "{added}");
        assert!(added.starts_with(&orig[..orig.find("  ]\n").unwrap() - 1]));

        let acp =
            NewAgent { name: "zed".into(), harness: "acp".into(), command: vec!["zed-acp".into(), "--flag".into()], ..Default::default() };
        let added_acp = add_agent_checked(orig, &acp).unwrap().0;
        assert!(added_acp.contains("\"command\": [\"zed-acp\", \"--flag\"]") && !added_acp.contains("\"role\""));

        let rm_mid = remove_agent_checked(orig, "qwen").unwrap().0;
        assert!(!rm_mid.contains("\"qwen\"") && rm_mid.contains("\"claude\"") && rm_mid.contains("\"checker\""));
        assert!(rm_mid.contains("\"keep \\\"}\\\" {exact}\""));
        assert!(remove_agent_checked(orig, "checker").is_err(), "can't remove reviewer");
        assert_eq!(remove_agent_checked(&added, "kim").unwrap().0, orig, "adding then removing last restores original bytes");
        let lead_qwen = orig.replace("\"lead\": \"claude\"", "\"lead\": \"qwen\"");
        let rm_first = remove_agent_checked(&lead_qwen, "claude").unwrap().0;
        assert!(!rm_first.contains("\"claude\"") && rm_first.contains("\"qwen\"") && rm_first.contains("\"checker\""));

        let inline = "{\n  \"owner\": \"Alex\",\n  \"agents\": [\n    {\"name\": \"claude\", \"harness\": \"claude\"}\n  ]\n}\n";
        let inline_add = add_agent_checked(inline, &entry("antigravity", "agy", "", "", false, "")).unwrap().0;
        assert!(
            inline_add
                .contains("    {\"name\": \"claude\", \"harness\": \"claude\"},\n    {\"name\": \"antigravity\", \"harness\": \"agy\"}\n")
        );

        let one = r#"{"owner":"Alex","lead":"claude","agents":[{"name":"claude","harness":"claude"},{"name":"qwen","harness":"agy"}]}"#;
        let one_add = add_agent_checked(one, &entry("kim", "agy", "", "", false, "")).unwrap().0;
        assert_eq!(
            one_add,
            r#"{"owner":"Alex","lead":"claude","agents":[{"name":"claude","harness":"claude"},{"name":"qwen","harness":"agy"},{"name":"kim","harness":"agy"}]}"#
        );
        assert_eq!(remove_agent_checked(&one_add, "kim").unwrap().0, one);

        // Missing or empty agents adds ONLY the new agent (which becomes lead).
        let no_agents = "{\n  \"owner\": \"Alex\"\n}\n";
        let from_missing = add_agent_checked(no_agents, &entry("kim", "agy", "", "", false, "")).unwrap();
        assert_eq!(from_missing.1.agents.len(), 1);
        assert_eq!(from_missing.1.effective_lead(), Some("kim"));
        let empty_agents = r#"{"owner":"Alex","agents":[]}"#;
        let from_empty = add_agent_checked(empty_agents, &entry("kim", "agy", "", "", false, "")).unwrap();
        assert_eq!(from_empty.1.agents.len(), 1);
        assert_eq!(from_empty.0, r#"{"owner":"Alex","agents":[{"name":"kim","harness":"agy"}]}"#);

        // No settings.json yet creates one with mode 0600 and just the first agent.
        let temp = Temp::new();
        let created = Settings::add_agent(&temp.0, &entry("kim", "agy", "", "", false, "helpers")).unwrap();
        assert_eq!(created.agents.len(), 1);
        assert_eq!(created.effective_lead(), Some("kim"));
        assert!(temp.0.join("settings.json").is_file() && !temp.0.join("settings.json.bak").exists());
        assert_eq!(std::fs::metadata(temp.0.join("settings.json")).unwrap().permissions().mode() & 0o777, 0o600);

        // Duplicate name fails without writing or touching .bak.
        let before = std::fs::read_to_string(temp.0.join("settings.json")).unwrap();
        assert!(Settings::add_agent(&temp.0, &entry("kim", "agy", "", "", false, "")).is_err());
        assert_eq!(std::fs::read_to_string(temp.0.join("settings.json")).unwrap(), before);
        assert!(!temp.0.join("settings.json.bak").exists());

        // Adding a second then removing it writes .bak with mode 0600.
        Settings::add_agent(&temp.0, &entry("qwen", "hermes", "", "", true, "")).unwrap();
        Settings::remove_agent(&temp.0, "qwen").unwrap();
        assert_eq!(std::fs::metadata(temp.0.join("settings.json.bak")).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(Settings::read(&temp.0).unwrap().agents.len(), 1);
    }
}
