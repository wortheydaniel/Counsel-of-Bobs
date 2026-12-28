//! What's left on OpenRouter, for the board, if there's a key on this computer.
//!
//! bobs itself never sends any work there: that's up to the harnesses of the agents that use it.

use crate::net;
use crate::paths::places;
use serde_json::Value;
use std::time::Duration;

fn api(path: &str) -> String {
    // Only for this program's own tests, which have a pretend OpenRouter.
    let test = if cfg!(debug_assertions) { std::env::var("BOBS_TEST_OPENROUTER").ok() } else { None };
    format!("{}/{path}", test.as_deref().unwrap_or("https://openrouter.ai/api/v1"))
}

/// From `OPENROUTER_API_KEY`, `~/.config/bobs/openrouter-key`, `~/.config/bobs/openrouter.env`, or `~/.hermes/` if an agent uses Hermes.
fn key() -> Option<String> {
    let set = std::env::var("OPENROUTER_API_KEY").ok().filter(|k| !k.trim().is_empty()).map(|k| k.trim().to_string());
    if set.is_some() {
        return set;
    }
    let home = &places().home;
    let config = std::env::var_os("XDG_CONFIG_HOME").map(std::path::PathBuf::from).filter(|p| p.is_absolute());
    let config = config.unwrap_or_else(|| home.join(".config"));
    if let Some(found) = bearer_in(&crate::paths::read(&config.join("bobs/openrouter-key"))) {
        return Some(found);
    }
    let mut files = vec![config.join("bobs/openrouter.env")];
    if crate::agents::all().iter().any(|a| a.harness == "Hermes") {
        files.push(home.join(".hermes/.env"));
        files.extend(std::fs::read_dir(home.join(".hermes/profiles")).into_iter().flatten().flatten().map(|p| p.path().join(".env")));
    }
    files.into_iter().find_map(|f| key_in(&crate::paths::read(&f)))
}

fn bearer_in(text: &str) -> Option<String> {
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("header").and_then(|r| r.trim_start().strip_prefix('=')) {
            let val = rest.trim().trim_matches(['"', '\'']);
            if let Some(tok) = val.strip_prefix("Authorization: Bearer ")
                && !tok.trim().is_empty()
            {
                return Some(tok.trim().to_string());
            }
        }
    }
    None
}

fn key_in(env: &str) -> Option<String> {
    let value = env.lines().find_map(|l| l.split_once('=').filter(|(k, v)| k.trim() == "OPENROUTER_API_KEY" && !v.trim().is_empty()))?.1;
    Some(value.trim().trim_matches(['"', '\'']).to_string())
}

/// Money on the OpenRouter account and the key's monthly budget, in dollars. The key's flat cap isn't money, so it isn't here.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Credit {
    /// Left to spend, of all that was ever loaded.
    pub balance: Option<f64>,
    pub loaded: f64,
    pub used: f64,
    /// Left of this month's budget, the budget, and when it starts again.
    pub budget: Option<(f64, f64, String)>,
}

impl Credit {
    /// What can be spent right now.
    pub fn spendable(&self) -> Option<f64> {
        let budget = self.budget.as_ref().map(|b| b.0);
        self.balance.into_iter().chain(budget).reduce(f64::min)
    }

    fn read(credits: &Value, key: &Value) -> Self {
        let (loaded, used) = (credits["data"]["total_credits"].as_f64(), credits["data"]["total_usage"].as_f64());
        let budget = &key["data"]["effective_budget"];
        let monthly = budget["reset_interval"].as_str().is_some_and(|r| !r.is_empty());
        let resets = budget["resets_at"].as_str().map_or("", |r| crate::text::first(r, 10)).to_string();
        Credit {
            balance: loaded.zip(used).map(|(l, u)| l - u),
            loaded: loaded.unwrap_or(0.0),
            used: used.unwrap_or(0.0),
            budget: budget["remaining_usd"].as_f64().zip(budget["limit_usd"].as_f64()).filter(|_| monthly).map(|(l, b)| (l, b, resets)),
        }
    }
}

/// `None` without a key: then nobody here uses it.
pub fn credit() -> Option<Result<Credit, String>> {
    let (headers, patience) = ([("Authorization", format!("Bearer {}", key()?))], Duration::from_secs(10));
    let get = |what: &str| net::get(&api(what), &headers, patience);
    Some(get("credits").and_then(|credits| Ok(Credit::read(&credits, &get("key")?))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_smaller_of_balance_and_budget_counts() {
        let credits = json!({"data": {"total_credits": 10, "total_usage": 1.44}});
        let key = json!({"data": {"effective_budget": {"reset_interval": "monthly", "limit_usd": 10, "remaining_usd": 3.5, "resets_at": "2027-01-01T00:00:00Z"}}});
        let both = Credit::read(&credits, &key);
        assert_eq!((both.spendable(), both.budget.unwrap().2.as_str()), (Some(3.5), "2027-01-01"));
        assert_eq!(Credit::read(&credits, &json!({"data": {}})).spendable(), Some(10.0 - 1.44));
        assert_eq!(Credit::read(&Value::Null, &Value::Null).spendable(), None);
    }

    #[test]
    fn the_key_is_found_in_env_or_curl_config() {
        assert_eq!(key_in("A=1\nOPENROUTER_API_KEY=\n OPENROUTER_API_KEY = 'sk-or-x' \n").as_deref(), Some("sk-or-x"));
        assert_eq!(key_in("OTHER_OPENROUTER_API_KEY=x"), None);
        assert_eq!(bearer_in("header = \"Authorization: Bearer sk-or-y\"\n").as_deref(), Some("sk-or-y"));
    }
}
