//! Provider settings loaded from `models.json` with legacy `config.yaml` fallback.

use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use rin_core::models::{
    self, ModelProtocol, ReasoningEffort, ResolvedModel, chat_completions_url, messages_url,
};
use serde::Deserialize;

use crate::models as model_store;
use crate::storage::Storage;

const DEEPSEEK_BASE_URL: &str = "https://api.deepseek.com";
const DEEPSEEK_MODEL: &str = "deepseek-flash";
const OPENAI_BASE_URL: &str = "https://api.openai.com/v1";
const DEEPSEEK_KEY_ENV: &str = "DEEPSEEK_API_KEY";
const OPENAI_KEY_ENV: &str = "OPENAI_API_KEY";

/// Legacy provider protocol read from `config.yaml`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
pub enum Provider {
    /// `DeepSeek` chat completions.
    #[default]
    #[serde(rename = "deepseek")]
    DeepSeek,
    /// `OpenAI` chat completions and compatible endpoints.
    #[serde(rename = "openai-compatible")]
    OpenAiCompatible,
}

/// Legacy settings read from the optional YAML config file.
#[derive(Debug, Default, Deserialize)]
struct FileConfig {
    #[serde(default)]
    provider: Option<Provider>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    base_url: Option<String>,
    #[serde(default)]
    api_key: Option<String>,
}

/// Resolved settings for one chat request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderConfig {
    /// Wire protocol used to talk to the provider.
    pub protocol: ModelProtocol,
    /// Provider route identifier.
    pub provider_id: String,
    /// Model name sent in the request body.
    pub model: String,
    /// Full chat endpoint.
    pub url: String,
    /// Bearer token, omitted from requests when absent.
    pub api_key: Option<String>,
    /// Reasoning effort sent with the request.
    pub reasoning_effort: ReasoningEffort,
    /// Context window of the resolved model in tokens.
    pub context_window: u32,
}

/// Loads provider settings with optional provider, model and effort overrides.
///
/// The file is read for every request so edits apply to the next play.
///
/// # Errors
///
/// Returns an error message when the model or legacy config cannot be read or
/// parsed, the selection is unknown or a required API key is missing.
pub fn load_for(
    storage: &Storage,
    provider: Option<&str>,
    model: Option<&str>,
    effort: Option<ReasoningEffort>,
) -> Result<ProviderConfig, String> {
    let config = model_store::load_config(storage)?;
    let legacy_path = config_path(storage);
    let explicit = provider.is_some() || model.is_some();
    if explicit || config.selected.is_some() {
        let resolved = models::resolve_request(&config, provider, model, effort)?;
        let legacy_key = (resolved.provider == "deepseek")
            .then(|| legacy_api_key(storage))
            .flatten();
        return from_resolved(&resolved, legacy_key, legacy_path.as_deref());
    }
    if let Some(file) = read_legacy_file(storage)? {
        resolve_legacy(file, effort, legacy_path.as_deref())
    } else {
        let resolved = models::resolve_request(&config, None, None, effort)?;
        from_resolved(&resolved, legacy_api_key(storage), legacy_path.as_deref())
    }
}

fn config_path(storage: &Storage) -> Option<PathBuf> {
    storage.config_dir().map(|dir| dir.join("config.yaml"))
}

fn read_legacy_file(storage: &Storage) -> Result<Option<FileConfig>, String> {
    let Some(path) = config_path(storage) else {
        return Ok(None);
    };
    match fs::read_to_string(&path) {
        Ok(text) if text.trim().is_empty() => Ok(None),
        Ok(text) => serde_yaml::from_str(&text)
            .map(Some)
            .map_err(|error| format!("invalid config at {}: {error}", label(&path))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("cannot read config at {}: {error}", label(&path))),
    }
}

fn legacy_api_key(storage: &Storage) -> Option<String> {
    read_legacy_file(storage)
        .ok()
        .flatten()
        .and_then(|file| non_empty(file.api_key))
}

fn from_resolved(
    resolved: &ResolvedModel,
    legacy_key: Option<String>,
    config_path: Option<&Path>,
) -> Result<ProviderConfig, String> {
    let api_key = resolved.api_key.clone().or(legacy_key);
    if resolved.builtin && api_key.is_none() {
        let env_name = resolved.api_key_env.unwrap_or("");
        let hint = if resolved.provider == "deepseek" {
            format!(
                "set the API key in the Models page, `api_key` in {}, or `{env_name}`",
                path_label(config_path)
            )
        } else {
            format!("set the API key in the Models page or the `{env_name}` environment variable")
        };
        return Err(format!(
            "missing {} API key: {hint}",
            resolved.provider_name
        ));
    }
    let url = match resolved.protocol {
        ModelProtocol::OpenAiCompatible => chat_completions_url(&resolved.base_url),
        ModelProtocol::AnthropicCompatible => messages_url(&resolved.base_url),
    };
    Ok(ProviderConfig {
        protocol: resolved.protocol,
        provider_id: resolved.provider.clone(),
        model: resolved.model.clone(),
        url,
        api_key,
        reasoning_effort: resolved.effort,
        context_window: resolved.context_window,
    })
}

fn resolve_legacy(
    file: FileConfig,
    effort: Option<ReasoningEffort>,
    config_path: Option<&Path>,
) -> Result<ProviderConfig, String> {
    let provider = file.provider.unwrap_or_default();
    let model = match non_empty(file.model) {
        Some(model) => model,
        None => match provider {
            Provider::DeepSeek => DEEPSEEK_MODEL.to_string(),
            Provider::OpenAiCompatible => {
                return Err(format!(
                    "missing `model` for `openai-compatible` in {}",
                    path_label(config_path)
                ));
            }
        },
    };
    let default_base = match provider {
        Provider::DeepSeek => DEEPSEEK_BASE_URL,
        Provider::OpenAiCompatible => OPENAI_BASE_URL,
    };
    let base = non_empty(file.base_url).unwrap_or_else(|| default_base.to_string());
    let api_key = non_empty(file.api_key).or_else(|| environment_key(provider));
    if provider == Provider::DeepSeek && api_key.is_none() {
        return Err(format!(
            "missing DeepSeek API key: set `api_key` in {} or `{DEEPSEEK_KEY_ENV}`",
            path_label(config_path)
        ));
    }
    let provider_id = match provider {
        Provider::DeepSeek => "deepseek",
        Provider::OpenAiCompatible => "openai-compatible",
    };
    Ok(ProviderConfig {
        protocol: ModelProtocol::OpenAiCompatible,
        provider_id: provider_id.to_string(),
        model,
        url: chat_completions_url(&base),
        api_key,
        reasoning_effort: effort.unwrap_or_default(),
        context_window: models::DEFAULT_CONTEXT_WINDOW,
    })
}

fn environment_key(provider: Provider) -> Option<String> {
    let name = match provider {
        Provider::DeepSeek => DEEPSEEK_KEY_ENV,
        Provider::OpenAiCompatible => OPENAI_KEY_ENV,
    };
    non_empty(env::var(name).ok())
}

fn non_empty(value: Option<String>) -> Option<String> {
    value
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty())
}

fn label(path: &Path) -> String {
    format!("`{}`", path.display())
}

fn path_label(path: Option<&Path>) -> String {
    #[cfg(windows)]
    const DEFAULT: &str = "`~/.rin/config.yaml`";
    #[cfg(not(windows))]
    const DEFAULT: &str = "`~/.config/rin/config.yaml`";
    path.map_or_else(|| DEFAULT.to_string(), label)
}

#[cfg(test)]
mod tests {
    use super::{FileConfig, Provider, resolve_legacy};
    use rin_core::models::{ModelProtocol, ReasoningEffort};

    fn deepseek_file(api_key: &str) -> FileConfig {
        FileConfig {
            provider: None,
            model: None,
            base_url: None,
            api_key: Some(api_key.to_string()),
        }
    }

    #[test]
    fn resolves_deepseek_defaults() {
        let config = resolve_legacy(deepseek_file("key"), None, None).expect("resolves");
        assert_eq!(config.protocol, ModelProtocol::OpenAiCompatible);
        assert_eq!(config.provider_id, "deepseek");
        assert_eq!(config.model, "deepseek-flash");
        assert_eq!(config.url, "https://api.deepseek.com/chat/completions");
        assert_eq!(config.api_key.as_deref(), Some("key"));
        assert_eq!(config.reasoning_effort, ReasoningEffort::High);
    }

    #[test]
    fn resolves_compatible_endpoint() {
        let file = FileConfig {
            provider: Some(Provider::OpenAiCompatible),
            model: Some("local-model".to_string()),
            base_url: Some("http://localhost:8000/v1/".to_string()),
            api_key: None,
        };
        let config = resolve_legacy(file, Some(ReasoningEffort::Low), None).expect("resolves");
        assert_eq!(config.protocol, ModelProtocol::OpenAiCompatible);
        assert_eq!(config.provider_id, "openai-compatible");
        assert_eq!(config.model, "local-model");
        assert_eq!(config.url, "http://localhost:8000/v1/chat/completions");
        assert_eq!(config.reasoning_effort, ReasoningEffort::Low);
    }

    #[test]
    fn requires_a_model_for_compatible_endpoints() {
        let file = FileConfig {
            provider: Some(Provider::OpenAiCompatible),
            model: Some("  ".to_string()),
            base_url: None,
            api_key: None,
        };
        let error = resolve_legacy(file, None, None).expect_err("rejects");
        assert!(error.contains("missing `model` for `openai-compatible`"));
        assert!(error.contains("config.yaml"));
    }
}
