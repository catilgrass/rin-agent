//! User model configuration IO and provider model-list fetching.

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use reqwest::StatusCode;
use reqwest::blocking::Client;
use reqwest::header::{ACCEPT, AUTHORIZATION, HeaderMap, HeaderName, HeaderValue};
use rin_core::models::{FetchedModel, MODELS_FILE, ModelProtocol, ModelsConfig, models_url};
use serde_json::Value;

use crate::storage::Storage;
use crate::storage::atomic::write_atomic;

const FETCH_TIMEOUT: Duration = Duration::from_secs(15);
const ANTHROPIC_VERSION: &str = "2023-06-01";
const ERROR_SNIPPET_CHARS: usize = 300;

/// Loads the user model configuration from backend storage.
pub fn load_config(storage: &Storage) -> Result<ModelsConfig, String> {
    let Some(path) = models_path(storage) else {
        return Ok(ModelsConfig::default());
    };
    load_config_at(&path)
}

/// Saves the user model configuration to backend storage.
pub fn save_config(storage: &Storage, config: &ModelsConfig) -> Result<(), String> {
    let Some(path) = models_path(storage) else {
        return Err("Cannot determine the config directory".to_string());
    };
    save_config_at(&path, config)
}

/// Fetches the model list from a provider endpoint.
pub fn fetch_models(
    protocol: ModelProtocol,
    base_url: &str,
    api_key: Option<&str>,
) -> Result<Vec<FetchedModel>, String> {
    let url = models_url(protocol, base_url);
    let client = Client::builder()
        .connect_timeout(FETCH_TIMEOUT)
        .timeout(FETCH_TIMEOUT)
        .user_agent(concat!("rin/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|error| format!("cannot create HTTP client: {error}"))?;
    let mut headers = HeaderMap::new();
    headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
    match protocol {
        ModelProtocol::OpenAiCompatible => {
            if let Some(key) = non_empty(api_key) {
                let value = HeaderValue::from_str(&format!("Bearer {key}"))
                    .map_err(|error| format!("invalid API key header: {error}"))?;
                headers.insert(AUTHORIZATION, value);
            }
        }
        ModelProtocol::AnthropicCompatible => {
            headers.insert(
                HeaderName::from_static("anthropic-version"),
                HeaderValue::from_static(ANTHROPIC_VERSION),
            );
            if let Some(key) = non_empty(api_key) {
                let value = HeaderValue::from_str(&key)
                    .map_err(|error| format!("invalid API key header: {error}"))?;
                headers.insert(HeaderName::from_static("x-api-key"), value);
            }
        }
    }
    let mut request = client.get(&url).headers(headers);
    if protocol == ModelProtocol::AnthropicCompatible
        && !url.starts_with("https://api.deepseek.com")
    {
        request = request.query(&[("limit", "1000")]);
    }
    let response = request
        .send()
        .map_err(|error| format!("request to `{url}` failed: {error}"))?;
    let status = response.status();
    let text = response
        .text()
        .map_err(|error| format!("cannot read response from `{url}`: {error}"))?;
    if !status.is_success() {
        return Err(http_error(status, &text));
    }
    parse_models_response(&text)
}

fn models_path(storage: &Storage) -> Option<PathBuf> {
    storage.config_dir().map(|dir| dir.join(MODELS_FILE))
}

fn load_config_at(path: &Path) -> Result<ModelsConfig, String> {
    match fs::read_to_string(path) {
        Ok(text) if text.trim().is_empty() => Ok(ModelsConfig::default()),
        Ok(text) => serde_json::from_str(&text)
            .map_err(|error| format!("invalid model config at `{}`: {error}", path.display())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(ModelsConfig::default()),
        Err(error) => Err(format!(
            "cannot read model config at `{}`: {error}",
            path.display()
        )),
    }
}

fn save_config_at(path: &Path, config: &ModelsConfig) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| {
            format!(
                "cannot create config directory `{}`: {error}",
                parent.display()
            )
        })?;
    }
    let mut text = serde_json::to_string_pretty(config)
        .map_err(|error| format!("cannot encode model config: {error}"))?;
    text.push('\n');
    write_atomic(path, text.as_bytes())
        .map_err(|error| format!("cannot write model config at `{}`: {error}", path.display()))
}

fn parse_models_response(text: &str) -> Result<Vec<FetchedModel>, String> {
    let value: Value =
        serde_json::from_str(text).map_err(|error| format!("invalid model listing: {error}"))?;
    let mut models = Vec::new();
    let mut seen = BTreeSet::new();
    if let Some(rows) = value
        .get("data")
        .and_then(Value::as_array)
        .or_else(|| value.as_array())
    {
        for row in rows {
            if let Some(id) = row.get("id").and_then(Value::as_str) {
                push_listing_model(&mut models, &mut seen, id, row);
            }
        }
    } else if let Some(rows) = value.get("models").and_then(Value::as_array) {
        for row in rows {
            let methods = row.get("supportedGenerationMethods");
            if let Some(methods) = methods.and_then(Value::as_array)
                && !methods
                    .iter()
                    .any(|method| method.as_str() == Some("generateContent"))
            {
                continue;
            }
            let Some(id) = row.get("name").and_then(Value::as_str) else {
                continue;
            };
            let id = id.trim();
            let id = id.strip_prefix("models/").unwrap_or(id);
            push_listing_model(&mut models, &mut seen, id, row);
        }
    } else if let Some(rows) = value.get("models").and_then(Value::as_object) {
        for (key, row) in rows {
            if !row.is_object() {
                continue;
            }
            let id = if key.trim().is_empty() {
                row.get("id").and_then(Value::as_str).unwrap_or("")
            } else {
                key.trim()
            };
            push_listing_model(&mut models, &mut seen, id, row);
        }
    } else {
        return Err("model listing has no `data` or `models` list".to_string());
    }
    models.sort_by(|left, right| left.id.cmp(&right.id));
    Ok(models)
}

fn push_listing_model(
    models: &mut Vec<FetchedModel>,
    seen: &mut BTreeSet<String>,
    id: &str,
    row: &Value,
) {
    let id = id.trim();
    if id.is_empty() || !seen.insert(id.to_string()) {
        return;
    }
    let name = first_label(row, &["display_name", "displayName", "name"]);
    let context_window = first_capacity(
        row,
        &[
            "contextWindow",
            "context_window",
            "context_length",
            "max_input_tokens",
            "inputTokenLimit",
        ],
    )
    .or_else(|| {
        row.pointer("/limit/context")
            .and_then(Value::as_u64)
            .and_then(|value| u32::try_from(value).ok())
            .filter(|value| *value > 0)
    })
    .unwrap_or(0);
    models.push(FetchedModel {
        id: id.to_string(),
        name,
        context_window,
    });
}

fn first_label(row: &Value, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|key| {
        row.get(*key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|label| !label.is_empty())
            .map(str::to_string)
    })
}

fn first_capacity(row: &Value, keys: &[&str]) -> Option<u32> {
    keys.iter().find_map(|key| {
        row.get(*key)
            .and_then(Value::as_u64)
            .and_then(|value| u32::try_from(value).ok())
            .filter(|value| *value > 0)
    })
}

fn non_empty(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

fn http_error(status: StatusCode, body: &str) -> String {
    if let Ok(value) = serde_json::from_str::<Value>(body)
        && let Some(message) = value.pointer("/error/message").and_then(Value::as_str)
    {
        return format!("provider returned {status}: {message}");
    }
    let snippet: String = body.trim().chars().take(ERROR_SNIPPET_CHARS).collect();
    if snippet.is_empty() {
        format!("provider returned {status}")
    } else {
        format!("provider returned {status}: {snippet}")
    }
}

#[cfg(test)]
mod tests {
    use super::{load_config_at, parse_models_response, save_config_at};
    use rin_core::models::{
        CustomModel, CustomProvider, ModelProtocol, ModelSelection, ModelsConfig, ReasoningEffort,
    };
    use std::collections::BTreeMap;
    use std::path::PathBuf;
    use tempfile::tempdir;

    fn custom_config() -> ModelsConfig {
        ModelsConfig {
            selected: Some(ModelSelection {
                provider: "local".to_string(),
                model: "local-model".to_string(),
                effort: ReasoningEffort::Max,
            }),
            providers: vec![CustomProvider {
                id: "local".to_string(),
                name: "Local".to_string(),
                protocol: ModelProtocol::AnthropicCompatible,
                base_url: "http://localhost:8000".to_string(),
                api_key: Some("secret".to_string()),
                models: vec![CustomModel {
                    id: "local-model".to_string(),
                    name: None,
                    context_window: 0,
                }],
            }],
            builtin: BTreeMap::new(),
        }
    }

    #[test]
    fn round_trips_the_model_config() {
        let dir = tempdir().expect("temp dir");
        let path: PathBuf = dir.path().join("rin").join("models.json");
        let config = custom_config();
        save_config_at(&path, &config).expect("saves config");
        assert_eq!(load_config_at(&path).expect("loads config"), config);
        assert_eq!(
            load_config_at(&dir.path().join("missing.json")).expect("loads missing"),
            ModelsConfig::default()
        );
        std::fs::write(&path, "not json").expect("writes invalid config");
        assert!(load_config_at(&path).is_err());
    }

    #[test]
    fn parses_model_listings() {
        let models = parse_models_response(
            r#"{"data":[{"id":"b"},{"id":"a","display_name":"Alpha","context_window":128000},{"id":"a"}]}"#,
        )
        .expect("parses listing");
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].id, "a");
        assert_eq!(models[0].name.as_deref(), Some("Alpha"));
        assert_eq!(models[0].context_window, 128_000);
        assert_eq!(models[1].id, "b");
        let gemini = parse_models_response(
            r#"{"models":[{"name":"models/gemini-4-carbon","displayName":"Gemini 4 Carbon","inputTokenLimit":1048576,"supportedGenerationMethods":["generateContent"]},{"name":"models/embedding-1","supportedGenerationMethods":["embedContent"]}]}"#,
        )
        .expect("parses gemini listing");
        assert_eq!(gemini.len(), 1);
        assert_eq!(gemini[0].id, "gemini-4-carbon");
        assert_eq!(gemini[0].name.as_deref(), Some("Gemini 4 Carbon"));
        assert_eq!(gemini[0].context_window, 1_048_576);
        let map = parse_models_response(
            r#"{"models":{"glm-5.4":{"name":"GLM-5.4","limit":{"context":200000}},"meta":42}}"#,
        )
        .expect("parses models map");
        assert_eq!(map.len(), 1);
        assert_eq!(map[0].id, "glm-5.4");
        assert_eq!(map[0].context_window, 200_000);
        assert!(parse_models_response("{}").is_err());
        assert!(parse_models_response("not json").is_err());
    }
}
