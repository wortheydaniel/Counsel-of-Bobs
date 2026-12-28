//! What's left of the Antigravity (`agy`) quota, for the board, if an agent uses `agy` and it's installed.

use crate::agents::{Agent, Kind};
use crate::clock::{self, Local};
use crate::harness::program::{Line, Program};
use crate::paths::places;
use crate::text::{first, one_line};
use serde_json::Value;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

/// Remaining fraction in a Gemini bucket below which the board flags it.
pub const LOW_FRACTION: f64 = 0.15;
/// How long `agy usage --json` may run before it's stopped.
const TIMEOUT: Duration = Duration::from_secs(10);
/// Most stdout we'll keep from `agy usage --json`.
const MAX_OUTPUT: usize = 1 << 20;

/// One quota window (such as weekly or 5-hour) inside a model group.
#[derive(Clone, Debug, PartialEq)]
pub struct Bucket {
    /// Window name from `agy`, such as `"weekly"` or `"5h"`.
    pub window: String,
    /// Unrounded remaining fraction in `0.0..=1.0`.
    pub remaining_fraction: f64,
    /// UTC ISO timestamp when the bucket resets, if `agy` reported one (missing when unused).
    pub reset_time: Option<String>,
}

impl Bucket {
    pub fn window_label(&self) -> &str {
        match self.window.as_str() {
            "weekly" => "week",
            other => other,
        }
    }

    /// Local date and time for `reset_time`, if present and valid.
    pub fn reset_label(&self) -> Option<String> {
        let raw = self.reset_time.as_deref()?;
        clock::parse_iso(raw).map(|at| Local::at(at).day_clock())
    }

    fn percent(&self) -> f64 {
        self.remaining_fraction.clamp(0.0, 1.0) * 100.0
    }
}

/// One model group returned by `agy usage --json` (such as Gemini Models or Claude and GPT models).
#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    pub name: String,
    pub buckets: Vec<Bucket>,
}

impl Group {
    pub fn is_gemini(&self) -> bool {
        self.name.to_ascii_lowercase().starts_with("gemini")
    }

    pub fn short_name(&self) -> &str {
        let lower = self.name.to_ascii_lowercase();
        if lower.starts_with("gemini") {
            "Gemini"
        } else if lower.contains("claude") && lower.contains("gpt") {
            "Claude/GPT"
        } else {
            &self.name
        }
    }

    fn summary(&self) -> String {
        let untouched = !self.buckets.is_empty() && self.buckets.iter().all(|b| b.remaining_fraction >= 1.0 && b.reset_time.is_none());
        if untouched {
            return format!("{} 100%", self.short_name());
        }
        let parts: Vec<String> = self.buckets.iter().map(|b| format!("{:.0}% {}", b.percent(), b.window_label())).collect();
        format!("{} {}", self.short_name(), parts.join(" "))
    }
}

/// Structured Antigravity quota parsed from `command.data.groups[].buckets[]`.
#[derive(Clone, Debug, PartialEq)]
pub struct AgyQuota {
    pub groups: Vec<Group>,
}

impl AgyQuota {
    /// Parses `agy usage --json` output using `command.data.groups[].buckets[]` only (never the rounded `response` text).
    pub fn parse(text: &str) -> Result<Self, String> {
        let value: Value = serde_json::from_str(text).map_err(|_| "bad JSON from agy".to_string())?;
        if let Some(status) = value.get("status").and_then(Value::as_str)
            && status != "SUCCESS"
        {
            return Err(format!("agy status {status}"));
        }
        let groups = value.pointer("/command/data/groups").and_then(Value::as_array).ok_or("agy output missing command.data.groups")?;
        if groups.is_empty() {
            return Err("agy output had no quota groups".into());
        }
        let mut parsed = Vec::with_capacity(groups.len());
        for group in groups {
            let name = group.get("name").and_then(Value::as_str).filter(|n| !n.trim().is_empty()).ok_or("agy group missing name")?;
            let buckets = group.get("buckets").and_then(Value::as_array).filter(|b| !b.is_empty()).ok_or("agy group missing buckets")?;
            let mut parsed_buckets = Vec::with_capacity(buckets.len());
            for bucket in buckets {
                let window =
                    bucket.get("window").and_then(Value::as_str).filter(|w| !w.trim().is_empty()).ok_or("agy bucket missing window")?;
                let remaining_fraction = bucket
                    .get("remaining_fraction")
                    .and_then(Value::as_f64)
                    .filter(|f| f.is_finite() && (0.0..=1.0).contains(f))
                    .ok_or("agy bucket has invalid remaining_fraction")?;
                let reset_time = match bucket.get("reset_time") {
                    None | Some(Value::Null) => None,
                    Some(Value::String(s)) if s.trim().is_empty() => None,
                    Some(Value::String(s)) => Some(s.trim().to_string()),
                    Some(_) => return Err("agy bucket has invalid reset_time".into()),
                };
                parsed_buckets.push(Bucket { window: window.to_string(), remaining_fraction, reset_time });
            }
            parsed.push(Group { name: name.to_string(), buckets: parsed_buckets });
        }
        Ok(AgyQuota { groups: parsed })
    }

    /// Gemini buckets strictly below [`LOW_FRACTION`]. Other groups (Claude/GPT) are displayed but never alert.
    pub fn low_gemini(&self) -> Vec<&Bucket> {
        self.groups.iter().filter(|g| g.is_gemini()).flat_map(|g| &g.buckets).filter(|b| b.remaining_fraction < LOW_FRACTION).collect()
    }

    pub fn is_low(&self) -> bool {
        !self.low_gemini().is_empty()
    }

    /// Compact summary for the board's SYSTEM row. The row is cut at the screen's edge, so resets are only in the low-quota alert.
    pub fn summary(&self) -> String {
        self.groups.iter().map(Group::summary).collect::<Vec<_>>().join(", ")
    }
}

/// Whether this agent uses the `agy` harness.
pub fn is_agy(agent: &Agent) -> bool {
    agent.kind == Kind::Acp && agent.command.first().is_some_and(|c| c.rsplit('/').next() == Some("agy"))
}

/// Whether any configured agent uses the `agy` harness.
pub fn uses_agy(agents: &[Agent]) -> bool {
    agents.iter().any(is_agy)
}

fn test_source() -> Option<PathBuf> {
    // Only for this program's own tests, which have a pretend agy program or JSON fixture.
    if cfg!(debug_assertions) { std::env::var_os("BOBS_TEST_AGY").filter(|p| !p.is_empty()).map(PathBuf::from) } else { None }
}

fn find_agy() -> Option<PathBuf> {
    crate::paths::find_program("agy", "AGY_BIN").filter(|p| p.is_file())
}

/// Whether a quota check should run at all on this computer.
pub fn available() -> bool {
    uses_agy(&places().settings.agents) && (test_source().is_some() || find_agy().is_some())
}

/// `None` when no agent uses `agy` or the `agy` binary isn't found.
pub fn quota() -> Option<Result<AgyQuota, String>> {
    if !uses_agy(&places().settings.agents) {
        return None;
    }
    if let Some(source) = test_source() {
        return Some(fetch_test_source(&source, TIMEOUT));
    }
    let bin = find_agy()?;
    Some(run_usage(&bin, TIMEOUT).and_then(|text| AgyQuota::parse(&text)))
}

fn is_executable(path: &Path) -> bool {
    path.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// Debug test hook: executes `source` if it's an executable program, otherwise reads it as a JSON fixture.
fn fetch_test_source(source: &Path, patience: Duration) -> Result<AgyQuota, String> {
    if !source.is_file() {
        return Err(format!("missing {}", source.display()));
    }
    let is_json = source.extension().is_some_and(|e| e.eq_ignore_ascii_case("json"));
    let text = if !is_json && is_executable(source) {
        run_usage(source, patience)?
    } else {
        std::fs::read_to_string(source).map_err(|e| format!("couldn't read {}: {e}", source.display()))?
    };
    AgyQuota::parse(&text)
}

/// Runs `<program> usage --json` with a hard timeout so a hung `agy` can never hang the board.
fn run_usage(program: &Path, patience: Duration) -> Result<String, String> {
    let mut command = Command::new(program);
    command.args(["usage", "--json"]);
    let mut running = Program::start(&mut command, false).map_err(|e| format!("agy didn't start: {e}"))?;
    let start = Instant::now();
    let mut output = Vec::new();
    loop {
        if start.elapsed() >= patience {
            drop(running);
            return Err("timed out".into());
        }
        match running.line() {
            Line::Text(bytes) => {
                if output.len().saturating_add(bytes.len()) > MAX_OUTPUT {
                    drop(running);
                    return Err("agy output too large".into());
                }
                output.extend_from_slice(&bytes);
            }
            Line::Quiet => {}
            Line::End => break,
        }
    }
    let errors = running.errors();
    let left = patience.saturating_sub(start.elapsed()).max(Duration::from_secs(1));
    let code = running.finish(left);
    if code != Some(0) {
        let last = errors.lines().rfind(|l| !l.trim().is_empty()).unwrap_or("");
        let cleaned = one_line(last);
        let why = first(&cleaned, 120);
        return Err(if why.is_empty() { format!("exit {}", code.map_or("?".into(), |c| c.to_string())) } else { why.into() });
    }
    Ok(String::from_utf8_lossy(&output).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desk::Temp;
    use serde_json::json;
    use std::fs;

    /// Made-up fixture with distinct numbers/timestamps from any real account output.
    /// `response` intentionally disagrees with `command.data` to verify we never parse `response`.
    fn fixture() -> String {
        json!({
            "status": "SUCCESS",
            "response": "Gemini Models\tWeekly Limit Remaining\t10%\t2027-01-05T19:15:00Z\n",
            "command": {
                "name": "usage",
                "data": {
                    "groups": [
                        {
                            "name": "Gemini Models",
                            "buckets": [
                                {
                                    "id": "g-week",
                                    "window": "weekly",
                                    "remaining_fraction": 0.73429182736455,
                                    "reset_time": "2027-01-05T19:15:00Z"
                                },
                                {
                                    "id": "g-5h",
                                    "window": "5h",
                                    "remaining_fraction": 0.61803398874989,
                                    "reset_time": "2027-01-02T14:40:00Z"
                                }
                            ]
                        },
                        {
                            "name": "Claude and GPT models",
                            "buckets": [
                                {"id": "c-week", "window": "weekly", "remaining_fraction": 1},
                                {"id": "c-5h", "window": "5h", "remaining_fraction": 1}
                            ]
                        }
                    ]
                }
            }
        })
        .to_string()
    }

    fn quota_with(gemini_week: f64, gemini_5h: f64, claude_week: f64, reset: Option<&str>) -> AgyQuota {
        AgyQuota {
            groups: vec![
                Group {
                    name: "Gemini Models".into(),
                    buckets: vec![
                        Bucket { window: "weekly".into(), remaining_fraction: gemini_week, reset_time: reset.map(str::to_string) },
                        Bucket { window: "5h".into(), remaining_fraction: gemini_5h, reset_time: None },
                    ],
                },
                Group {
                    name: "Claude and GPT models".into(),
                    buckets: vec![Bucket { window: "weekly".into(), remaining_fraction: claude_week, reset_time: None }],
                },
            ],
        }
    }

    #[test]
    fn parses_both_groups_without_rounding_and_allows_missing_reset() {
        let q = AgyQuota::parse(&fixture()).unwrap();
        assert_eq!(q.groups.len(), 2);
        assert_eq!(q.groups[0].name, "Gemini Models");
        assert_eq!(q.groups[0].buckets[0].remaining_fraction, 0.73429182736455);
        assert_eq!(q.groups[0].buckets[0].reset_time.as_deref(), Some("2027-01-05T19:15:00Z"));
        assert_eq!(q.groups[0].buckets[1].remaining_fraction, 0.61803398874989);
        assert_eq!(q.groups[1].name, "Claude and GPT models");
        assert_eq!(q.groups[1].buckets[0].remaining_fraction, 1.0);
        assert_eq!(q.groups[1].buckets[0].reset_time, None);
        let summary = q.summary();
        assert_eq!(summary, "Gemini 73% week 62% 5h, Claude/GPT 100%");
        assert!(!q.is_low());
    }

    #[test]
    fn summary_omits_missing_reset_and_shows_used_claude_group() {
        let q = quota_with(0.84, 0.92, 0.80, None);
        assert_eq!(q.summary(), "Gemini 84% week 92% 5h, Claude/GPT 80% week");
        assert!(!q.summary().contains("resets"));
    }

    #[test]
    fn bad_json_and_missing_fields_return_errors() {
        let missing_fraction = json!({"command": {"data": {"groups": [{"name": "Gemini Models", "buckets": [{"window": "weekly"}]}]}}});
        let out_of_range = json!({"command": {"data": {"groups": [{"name": "Gemini Models", "buckets": [{"window": "weekly", "remaining_fraction": 1.5}]}]}}});
        let bad_reset = json!({"command": {"data": {"groups": [{"name": "Gemini Models", "buckets": [{"window": "weekly", "remaining_fraction": 0.5, "reset_time": 123}]}]}}});
        let failed_status = json!({"status": "ERROR", "command": {"data": {"groups": []}}});
        let empty_groups = json!({"command": {"data": {"groups": []}}});
        let empty_buckets = json!({"command": {"data": {"groups": [{"name": "Gemini Models", "buckets": []}]}}});
        for bad in [
            "".into(),
            "{not json".into(),
            "{}".into(),
            r#"{"command": {}}"#.into(),
            missing_fraction.to_string(),
            out_of_range.to_string(),
            bad_reset.to_string(),
            failed_status.to_string(),
            empty_groups.to_string(),
            empty_buckets.to_string(),
        ] {
            assert!(AgyQuota::parse(&bad).is_err(), "expected error for {bad}");
        }
    }

    #[test]
    fn low_quota_threshold_is_strictly_below_fifteen_percent() {
        assert_eq!(LOW_FRACTION, 0.15);
        assert!(quota_with(0.1499, 0.90, 1.0, None).is_low());
        assert!(!quota_with(0.15, 0.90, 1.0, None).is_low());
        assert!(!quota_with(0.1501, 0.90, 1.0, None).is_low());
        assert!(quota_with(0.90, 0.1499, 1.0, None).is_low());
        assert!(!quota_with(0.90, 0.15, 1.0, None).is_low());
        let claude_low = quota_with(0.90, 0.90, 0.05, None);
        assert!(!claude_low.is_low(), "Claude/GPT must not trigger low alert");
        assert!(claude_low.summary().contains("Claude/GPT 5% week"));
    }

    #[test]
    fn only_enabled_when_an_agent_uses_agy() {
        let agent = |entry: Value| Agent::from(&entry).unwrap();
        let claude = agent(json!({"name": "claude", "harness": "claude"}));
        let without_agy = [claude.clone(), agent(json!({"name": "qwen", "harness": "hermes", "profile": "qwen"}))];
        let with_agy = [claude, agent(json!({"name": "antigravity", "harness": "agy"}))];
        assert!(!uses_agy(&[]));
        assert!(!uses_agy(&without_agy));
        assert!(uses_agy(&with_agy));
    }

    fn script(temp: &Temp, name: &str, body: &str) -> PathBuf {
        temp.program(name, &format!("#!/bin/bash\n{body}\n"))
    }

    #[test]
    fn timeout_kills_a_hung_process() {
        let temp = Temp::new();
        let hung = script(&temp, "hung_agy", "sleep 30");
        let start = Instant::now();
        let err = run_usage(&hung, Duration::from_millis(300)).unwrap_err();
        assert!(err.contains("timed out"), "{err}");
        assert!(start.elapsed() < Duration::from_secs(4), "took {:?}", start.elapsed());
    }

    #[test]
    fn test_hook_reads_json_fixture_and_runs_pretend_program() {
        let temp = Temp::new();
        let json_path = temp.0.join("fixture.json");
        fs::write(&json_path, fixture()).unwrap();
        let from_file = fetch_test_source(&json_path, TIMEOUT).unwrap();
        assert_eq!(from_file.groups[0].buckets[0].remaining_fraction, 0.73429182736455);

        let prog = script(&temp, "fake_agy", &format!("cat '{}'", json_path.display()));
        let from_prog = fetch_test_source(&prog, TIMEOUT).unwrap();
        assert_eq!(from_prog, from_file);

        let failing = script(&temp, "fail_agy", "echo 'auth expired' >&2; exit 1");
        let err = fetch_test_source(&failing, TIMEOUT).unwrap_err();
        assert!(err.contains("auth expired"), "{err}");
    }
}
