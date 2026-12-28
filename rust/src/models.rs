//! The models on the local model server, for the board and `bobs doctor`: LM Studio's `/api/v0/models`, or another server's `/v1/models`.

use crate::net;
use crate::paths::places;
use serde_json::Value;
use std::time::Duration;

/// One model reported by the model server, with its load state and loaded context length if known.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelInfo {
    pub id: String,
    pub state: String,
    pub context_length: Option<u64>,
}

/// Models returned by the server, and whether it answered like LM Studio (`/api/v0/models`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerModels {
    pub is_lm_studio: bool,
    pub models: Vec<ModelInfo>,
}

impl ServerModels {
    pub fn label(&self) -> &'static str {
        if self.is_lm_studio { "LM Studio" } else { "model server" }
    }
}

/// Parse models from LM Studio's `/api/v0/models` or OpenAI's `/v1/models` response.
fn parse_models(all: &Value) -> Vec<ModelInfo> {
    all["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| {
            let id = m["id"].as_str()?.to_string();
            let state = match m["state"].as_str() {
                Some(s) => s.to_string(),
                None if m["state"].is_null() => "loaded".to_string(),
                None => return None,
            };
            let context_length = m["loaded_context_length"].as_u64();
            Some(ModelInfo { id, state, context_length })
        })
        .collect()
}

/// Every model the model server knows about, for the board.
pub fn server_models() -> Result<ServerModels, String> {
    let (server, wait) = (&places().settings.model_server, Duration::from_secs(4));
    // LM Studio lists every model it has at /api/v0/models and says which ones are loaded. Other servers use /v1/models.
    if let Ok(all) = net::get(&format!("{server}/api/v0/models"), &[], wait)
        && all["data"].is_array()
    {
        return Ok(ServerModels { is_lm_studio: true, models: parse_models(&all) });
    }
    let all = net::get(&format!("{server}/v1/models"), &[], wait)?;
    Ok(ServerModels { is_lm_studio: false, models: parse_models(&all) })
}

/// The models that the model server has loaded, for `bobs doctor`.
pub fn loaded_models() -> Result<(bool, Vec<String>), String> {
    let info = server_models()?;
    Ok((info.is_lm_studio, info.models.into_iter().filter(|m| m.state == "loaded").map(|m| m.id).collect()))
}

/// Matches an agent's configured model against server ids (exact, or by `:`/`/` suffix); empty picks loaded/loading.
pub fn match_model<'a>(models: &'a [ModelInfo], target: &str) -> Option<&'a ModelInfo> {
    if target.is_empty() {
        return models.iter().find(|m| m.state == "loaded").or_else(|| models.iter().find(|m| m.state == "loading"));
    }
    if let Some(exact) = models.iter().find(|m| m.id == target) {
        return Some(exact);
    }
    let tail = target.rsplit(':').next().unwrap_or(target);
    models.iter().find(|m| {
        target.strip_suffix(&m.id).is_some_and(|p| p.ends_with(':') || p.ends_with('/'))
            || m.id.strip_suffix(target).is_some_and(|p| p.ends_with(':') || p.ends_with('/'))
            || (tail != target && (m.id == tail || m.id.strip_suffix(tail).is_some_and(|p| p.ends_with('/'))))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parse_models_reads_states_and_context_length() {
        let v0 = json!({
            "data": [
                {"id": "alpha-small", "state": "loaded", "loaded_context_length": 163_840},
                {"id": "beta-medium", "state": "loading"},
                {"id": "gamma-large", "state": "not-loaded"}
            ]
        });
        let parsed = parse_models(&v0);
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[0], ModelInfo { id: "alpha-small".into(), state: "loaded".into(), context_length: Some(163_840) });
        assert_eq!(parsed[1], ModelInfo { id: "beta-medium".into(), state: "loading".into(), context_length: None });
        assert_eq!(parsed[2], ModelInfo { id: "gamma-large".into(), state: "not-loaded".into(), context_length: None });

        // OpenAI /v1/models compatibility: missing `state` means loaded.
        let v1 = json!({"data": [{"id": "plain-model"}]});
        assert_eq!(parse_models(&v1), vec![ModelInfo { id: "plain-model".into(), state: "loaded".into(), context_length: None }]);
    }
}
