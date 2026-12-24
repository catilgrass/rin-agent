//! Built-in provider catalog and user model configuration.
//!
//! The compiled provider table comes from `models.catalog.json` through the
//! crate build script. User-defined providers and the selected model live in
//! `models.json` inside the config directory.

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use reqwest::StatusCode;
use reqwest::blocking::Client;
use reqwest::header::{ACCEPT, AUTHORIZATION, HeaderMap, HeaderName, HeaderValue};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::atomic::write_atomic;
use crate::paths::config_dir;

/// File name of the user model configuration inside the config directory.
pub const MODELS_FILE: &str = "models.json";
/// Context window assumed when a model or endpoint declares none.
pub const DEFAULT_CONTEXT_WINDOW: u32 = 1_000_000;

const FETCH_TIMEOUT: Duration = Duration::from_secs(15);
const ANTHROPIC_VERSION: &str = "2023-06-01";
const ERROR_SNIPPET_CHARS: usize = 300;

/// Reasoning effort sent with a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningEffort {
    /// Disable model reasoning.
    Off,
    /// Prefer low latency.
    Low,
    /// The default balance.
    #[default]
    High,
    /// Spend the most effort on hard tasks.
    Max,
}

impl ReasoningEffort {
    /// Every effort in escalation order.
    pub const ALL: [Self; 4] = [Self::Off, Self::Low, Self::High, Self::Max];

    /// Returns the display name.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Low => "Low",
            Self::High => "High",
            Self::Max => "Max",
        }
    }

    /// Returns the wire spelling shared across provider protocols.
    #[must_use]
    pub const fn wire(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Low => "low",
            Self::High => "high",
            Self::Max => "max",
        }
    }

    /// Returns the `reasoning_effort` value for OpenAI-compatible endpoints.
    ///
    /// `Off` omits the field because chat completions has no universal off
    /// spelling; compatible gateways then fall back to their own default.
    #[must_use]
    pub const fn openai_value(self) -> Option<&'static str> {
        match self {
            Self::Off => None,
            Self::Low | Self::High | Self::Max => Some(self.wire()),
        }
    }
}

/// Wire protocol a provider speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ModelProtocol {
    /// `OpenAI` chat completions and compatible endpoints.
    #[default]
    #[serde(rename = "openai-compatible")]
    OpenAiCompatible,
    /// Anthropic Messages and compatible endpoints.
    #[serde(rename = "anthropic-compatible")]
    AnthropicCompatible,
}

impl ModelProtocol {
    /// Returns the protocol name shown in settings.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::OpenAiCompatible => "OpenAI compatible",
            Self::AnthropicCompatible => "Anthropic compatible",
        }
    }
}

/// One model in the compiled provider catalog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BuiltInModel {
    /// Wire model identifier.
    pub id: &'static str,
    /// Display name.
    pub name: &'static str,
    /// Context window in tokens; zero falls back to [`DEFAULT_CONTEXT_WINDOW`].
    pub context_window: u32,
}

/// One provider in the compiled provider catalog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BuiltInProvider {
    /// Provider identifier.
    pub id: &'static str,
    /// Display name.
    pub name: &'static str,
    /// Wire protocol.
    pub protocol: ModelProtocol,
    /// Endpoint root.
    pub base_url: &'static str,
    /// Environment variable holding an API key.
    pub api_key_env: &'static str,
    /// Icon key read by the interface.
    pub icon: &'static str,
    /// Models shipped with the provider.
    pub models: &'static [BuiltInModel],
}

include!(concat!(env!("OUT_DIR"), "/model_catalog.rs"));

/// Returns the providers compiled from `models.catalog.json`.
#[must_use]
pub const fn builtin_providers() -> &'static [BuiltInProvider] {
    BUILT_IN_PROVIDERS
}

/// Returns the compiled provider with the given identifier.
#[must_use]
pub fn builtin_provider(id: &str) -> Option<&'static BuiltInProvider> {
    BUILT_IN_PROVIDERS.iter().find(|provider| provider.id == id)
}

/// Selection of one provider model and its reasoning effort.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelSelection {
    /// Provider identifier.
    pub provider: String,
    /// Wire model identifier.
    pub model: String,
    /// Reasoning effort sent with requests.
    #[serde(default)]
    pub effort: ReasoningEffort,
}

/// One model configured under a custom provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomModel {
    /// Wire model identifier.
    pub id: String,
    /// Optional display name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Context window in tokens; zero falls back to [`DEFAULT_CONTEXT_WINDOW`].
    #[serde(default)]
    pub context_window: u32,
}

/// One user-defined provider endpoint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomProvider {
    /// Unique provider identifier.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Wire protocol.
    pub protocol: ModelProtocol,
    /// Endpoint root.
    pub base_url: String,
    /// API key sent with requests; absent allows unauthenticated endpoints.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    /// Models discovered or declared for this provider.
    #[serde(default)]
    pub models: Vec<CustomModel>,
}

/// Saved settings for one built-in provider.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BuiltInConfig {
    /// API key saved for the provider; absent falls back to the environment variable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    /// Models fetched from the provider listing endpoint; empty keeps the compiled catalog.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<CustomModel>,
}

/// User model configuration persisted in `models.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ModelsConfig {
    /// Last selected model.
    pub selected: Option<ModelSelection>,
    /// User-defined providers.
    pub providers: Vec<CustomProvider>,
    /// Saved settings and fetched models for built-in providers, keyed by provider id.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub builtin: BTreeMap<String, BuiltInConfig>,
}

/// Resolved provider facts for one request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedModel {
    /// Provider identifier.
    pub provider: String,
    /// Provider display name.
    pub provider_name: String,
    /// Wire protocol.
    pub protocol: ModelProtocol,
    /// Endpoint root.
    pub base_url: String,
    /// Bearer credential, when the provider has one.
    pub api_key: Option<String>,
    /// Wire model identifier.
    pub model: String,
    /// Model display name.
    pub model_name: String,
    /// Reasoning effort to send.
    pub effort: ReasoningEffort,
    /// Context window in tokens.
    pub context_window: u32,
    /// Whether the provider comes from the compiled catalog.
    pub builtin: bool,
    /// Environment variable that supplies the built-in provider key.
    pub api_key_env: Option<&'static str>,
}

/// One selectable model in the picker and model settings page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelEntry {
    /// Provider identifier.
    pub provider: String,
    /// Provider display name.
    pub provider_name: String,
    /// Provider icon key.
    pub icon: &'static str,
    /// Wire protocol.
    pub protocol: ModelProtocol,
    /// Wire model identifier.
    pub model: String,
    /// Model display name.
    pub model_name: String,
    /// Context window in tokens.
    pub context_window: u32,
}

/// One model returned by a provider model listing endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchedModel {
    /// Wire model identifier.
    pub id: String,
    /// Display name when the endpoint reports one.
    pub name: Option<String>,
    /// Context window when the endpoint reports one.
    pub context_window: u32,
}

/// Returns the path of the user model configuration inside the config directory.
#[must_use]
pub fn models_path() -> Option<PathBuf> {
    config_dir().map(|dir| dir.join(MODELS_FILE))
}

/// Loads the user model configuration.
///
/// A missing directory or file yields an empty configuration.
///
/// # Errors
///
/// Returns an error message when the file exists but cannot be read or parsed.
pub fn load_models_config() -> Result<ModelsConfig, String> {
    let Some(path) = models_path() else {
        return Ok(ModelsConfig::default());
    };
    load_models_config_at(&path)
}

fn load_models_config_at(path: &Path) -> Result<ModelsConfig, String> {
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

/// Saves the user model configuration.
///
/// # Errors
///
/// Returns an error message when the config directory is unknown, the JSON
/// cannot be encoded or the file cannot be written.
pub fn save_models_config(config: &ModelsConfig) -> Result<(), String> {
    let Some(path) = models_path() else {
        return Err("Cannot determine the config directory".to_string());
    };
    save_models_config_at(&path, config)
}

fn save_models_config_at(path: &Path, config: &ModelsConfig) -> Result<(), String> {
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

/// Returns the default selection: the compiled `DeepSeek` route and its first model.
#[must_use]
pub fn default_selection() -> ModelSelection {
    let provider = builtin_provider("deepseek").or_else(|| BUILT_IN_PROVIDERS.first());
    let model = provider.and_then(|provider| provider.models.first());
    ModelSelection {
        provider: provider
            .map_or("deepseek", |provider| provider.id)
            .to_string(),
        model: model.map_or("deepseek-flash", |model| model.id).to_string(),
        effort: ReasoningEffort::High,
    }
}

/// Returns the selection to show and use when no valid choice is saved.
#[must_use]
pub fn current_selection(config: &ModelsConfig) -> ModelSelection {
    config
        .selected
        .as_ref()
        .filter(|selected| find_model(config, &selected.provider, &selected.model).is_some())
        .cloned()
        .unwrap_or_else(default_selection)
}

/// Finds one selectable model across the compiled catalog and custom providers.
#[must_use]
pub fn find_model(config: &ModelsConfig, provider: &str, model: &str) -> Option<ModelEntry> {
    available_models(config)
        .into_iter()
        .find(|entry| entry.provider == provider && entry.model == model)
}

/// Lists the selectable models of one compiled provider.
///
/// Models fetched from the provider listing replace the compiled seed list
/// until the user clears the saved models.
#[must_use]
pub fn provider_models(config: &ModelsConfig, provider: &BuiltInProvider) -> Vec<ModelEntry> {
    let fetched = config
        .builtin
        .get(provider.id)
        .map(|settings| settings.models.as_slice())
        .filter(|models| !models.is_empty());
    if let Some(models) = fetched {
        return models
            .iter()
            .map(|model| ModelEntry {
                provider: provider.id.to_string(),
                provider_name: provider.name.to_string(),
                icon: provider.icon,
                protocol: provider.protocol,
                model: model.id.clone(),
                model_name: model_display_name(model.name.as_deref(), &model.id),
                context_window: normalized_context_window(model.context_window),
            })
            .collect();
    }
    provider
        .models
        .iter()
        .map(|model| ModelEntry {
            provider: provider.id.to_string(),
            provider_name: provider.name.to_string(),
            icon: provider.icon,
            protocol: provider.protocol,
            model: model.id.to_string(),
            model_name: model.name.to_string(),
            context_window: normalized_context_window(model.context_window),
        })
        .collect()
}

/// Returns the credential of a built-in provider from its environment variable, when set.
#[must_use]
pub fn builtin_env_key(provider: &BuiltInProvider) -> Option<String> {
    (!provider.api_key_env.is_empty())
        .then(|| environment_value(provider.api_key_env))
        .flatten()
}

/// Returns the credential for a built-in provider: the saved key, else its environment variable.
#[must_use]
pub fn builtin_api_key(config: &ModelsConfig, provider: &BuiltInProvider) -> Option<String> {
    non_empty(
        config
            .builtin
            .get(provider.id)
            .and_then(|settings| settings.api_key.as_deref()),
    )
    .or_else(|| builtin_env_key(provider))
}

/// Joins fetched models with the compiled catalog.
///
/// Listing endpoints often omit display names and context windows, so missing
/// fields take the compiled values for the same model id.
#[must_use]
pub fn merge_builtin_models(
    provider: &BuiltInProvider,
    fetched: Vec<FetchedModel>,
) -> Vec<CustomModel> {
    fetched
        .into_iter()
        .map(|model| {
            let compiled = provider.models.iter().find(|entry| entry.id == model.id);
            let name = model
                .name
                .map(|name| name.trim().to_string())
                .filter(|name| !name.is_empty())
                .or_else(|| compiled.map(|entry| entry.name.to_string()));
            let context_window = if model.context_window == 0 {
                compiled.map_or(0, |entry| entry.context_window)
            } else {
                model.context_window
            };
            CustomModel {
                id: model.id,
                name,
                context_window,
            }
        })
        .collect()
}

/// Lists every selectable model, built-in providers first.
#[must_use]
pub fn available_models(config: &ModelsConfig) -> Vec<ModelEntry> {
    let mut entries = Vec::new();
    for provider in BUILT_IN_PROVIDERS {
        entries.extend(provider_models(config, provider));
    }
    for provider in &config.providers {
        for model in &provider.models {
            entries.push(ModelEntry {
                provider: provider.id.clone(),
                provider_name: provider.name.clone(),
                icon: "custom",
                protocol: provider.protocol,
                model: model.id.clone(),
                model_name: model_display_name(model.name.as_deref(), &model.id),
                context_window: normalized_context_window(model.context_window),
            });
        }
    }
    entries
}

/// Resolves a selection against the compiled catalog and custom providers.
///
/// # Errors
///
/// Returns an error message when the provider or model is unknown.
pub fn resolve_selection(
    config: &ModelsConfig,
    selection: &ModelSelection,
) -> Result<ResolvedModel, String> {
    if let Some(provider) = builtin_provider(&selection.provider) {
        let fetched = config
            .builtin
            .get(provider.id)
            .map(|settings| settings.models.as_slice())
            .filter(|models| !models.is_empty());
        let (model, model_name, context_window) = if let Some(models) = fetched {
            let Some(model) = models.iter().find(|model| model.id == selection.model) else {
                return Err(format!(
                    "model `{}` is not in provider `{}`",
                    selection.model, provider.name
                ));
            };
            (
                model.id.clone(),
                model_display_name(model.name.as_deref(), &model.id),
                normalized_context_window(model.context_window),
            )
        } else {
            let Some(model) = provider
                .models
                .iter()
                .find(|model| model.id == selection.model)
            else {
                return Err(format!(
                    "model `{}` is not in provider `{}`",
                    selection.model, provider.name
                ));
            };
            (
                model.id.to_string(),
                model.name.to_string(),
                normalized_context_window(model.context_window),
            )
        };
        return Ok(ResolvedModel {
            provider: provider.id.to_string(),
            provider_name: provider.name.to_string(),
            protocol: provider.protocol,
            base_url: provider.base_url.to_string(),
            api_key: builtin_api_key(config, provider),
            model,
            model_name,
            effort: selection.effort,
            context_window,
            builtin: true,
            api_key_env: (!provider.api_key_env.is_empty()).then_some(provider.api_key_env),
        });
    }
    let Some(provider) = config
        .providers
        .iter()
        .find(|provider| provider.id == selection.provider)
    else {
        return Err(format!("unknown provider `{}`", selection.provider));
    };
    let Some(model) = provider
        .models
        .iter()
        .find(|model| model.id == selection.model)
    else {
        return Err(format!(
            "model `{}` is not configured under provider `{}`",
            selection.model, provider.name
        ));
    };
    Ok(ResolvedModel {
        provider: provider.id.clone(),
        provider_name: provider.name.clone(),
        protocol: provider.protocol,
        base_url: provider.base_url.clone(),
        api_key: non_empty(provider.api_key.as_deref()),
        model: model.id.clone(),
        model_name: model_display_name(model.name.as_deref(), &model.id),
        effort: selection.effort,
        context_window: normalized_context_window(model.context_window),
        builtin: false,
        api_key_env: None,
    })
}

/// Resolves one request, applying explicit provider, model and effort overrides.
///
/// # Errors
///
/// Returns an error message when the provider or model is unknown.
pub fn resolve_request(
    config: &ModelsConfig,
    provider: Option<&str>,
    model: Option<&str>,
    effort: Option<ReasoningEffort>,
) -> Result<ResolvedModel, String> {
    let base = current_selection(config);
    let provider_id = if let Some(provider) = provider {
        provider.to_string()
    } else if let Some(model) = model {
        if find_model(config, &base.provider, model).is_some() {
            base.provider.clone()
        } else {
            available_models(config)
                .into_iter()
                .find(|entry| entry.model == model)
                .map_or_else(|| base.provider.clone(), |entry| entry.provider)
        }
    } else {
        base.provider.clone()
    };
    let model_id = if let Some(model) = model {
        model.to_string()
    } else if provider_id == base.provider {
        base.model.clone()
    } else {
        available_models(config)
            .into_iter()
            .find(|entry| entry.provider == provider_id)
            .map_or_else(|| base.model.clone(), |entry| entry.model)
    };
    resolve_selection(
        config,
        &ModelSelection {
            provider: provider_id,
            model: model_id,
            effort: effort.unwrap_or(base.effort),
        },
    )
}

/// Builds a unique provider identifier from a display name.
#[must_use]
pub fn unique_provider_id(name: &str, config: &ModelsConfig) -> String {
    let mut slug = String::new();
    let mut trailing_dash = false;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            trailing_dash = false;
        } else if !trailing_dash && !slug.is_empty() {
            slug.push('-');
            trailing_dash = true;
        }
    }
    let slug = slug.trim_end_matches('-').to_string();
    let base = if slug.is_empty() {
        "provider".to_string()
    } else if slug.starts_with(|ch: char| ch.is_ascii_lowercase()) {
        slug
    } else {
        format!("provider-{slug}")
    };
    if !provider_id_taken(&base, config) {
        return base;
    }
    let mut index = 2_usize;
    loop {
        let candidate = format!("{base}-{index}");
        if !provider_id_taken(&candidate, config) {
            return candidate;
        }
        index += 1;
    }
}

/// Returns the chat completions endpoint for an OpenAI-compatible base URL.
#[must_use]
pub fn chat_completions_url(base: &str) -> String {
    let trimmed = base.trim_end_matches('/');
    if trimmed.ends_with("/chat/completions") {
        trimmed.to_string()
    } else {
        format!("{trimmed}/chat/completions")
    }
}

/// Returns the Messages endpoint for an Anthropic-compatible base URL.
#[must_use]
pub fn messages_url(base: &str) -> String {
    let trimmed = base.trim_end_matches('/');
    if trimmed.ends_with("/messages") {
        trimmed.to_string()
    } else if trimmed.ends_with("/v1") {
        format!("{trimmed}/messages")
    } else {
        format!("{trimmed}/v1/messages")
    }
}

/// Returns the model listing endpoint for a protocol and base URL.
#[must_use]
pub fn models_url(protocol: ModelProtocol, base: &str) -> String {
    let trimmed = base
        .trim_end_matches('/')
        .trim_end_matches("/chat/completions")
        .trim_end_matches("/messages");
    if trimmed.ends_with("/models") {
        return trimmed.to_string();
    }
    match protocol {
        ModelProtocol::OpenAiCompatible => format!("{trimmed}/models"),
        ModelProtocol::AnthropicCompatible => {
            // DeepSeek exposes its Messages model listing at the origin root
            // instead of the `/v1` path used by the base Messages endpoint.
            if trimmed == "https://api.deepseek.com" {
                format!("{trimmed}/models")
            } else {
                let root = trimmed.strip_suffix("/v1").unwrap_or(trimmed);
                format!("{root}/v1/models")
            }
        }
    }
}

/// Fetches the model list from a provider endpoint.
///
/// # Errors
///
/// Returns an error message when the request fails, the endpoint rejects the
/// credentials or the response cannot be parsed.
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

fn model_display_name(name: Option<&str>, id: &str) -> String {
    name.map(str::trim)
        .filter(|name| !name.is_empty())
        .map_or_else(|| id.to_string(), str::to_string)
}

fn provider_id_taken(id: &str, config: &ModelsConfig) -> bool {
    BUILT_IN_PROVIDERS.iter().any(|provider| provider.id == id)
        || config.providers.iter().any(|provider| provider.id == id)
}

const fn normalized_context_window(context_window: u32) -> u32 {
    if context_window == 0 {
        DEFAULT_CONTEXT_WINDOW
    } else {
        context_window
    }
}

fn environment_value(name: &str) -> Option<String> {
    non_empty(env::var(name).ok().as_deref())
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
    use super::{
        BuiltInConfig, CustomModel, CustomProvider, FetchedModel, ModelProtocol, ModelSelection,
        ModelsConfig, ReasoningEffort, available_models, builtin_api_key, builtin_provider,
        builtin_providers, chat_completions_url, current_selection, default_selection, find_model,
        load_models_config_at, merge_builtin_models, messages_url, models_url,
        parse_models_response, provider_models, resolve_request, resolve_selection,
        save_models_config_at, unique_provider_id,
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
        save_models_config_at(&path, &config).expect("saves config");
        assert_eq!(load_models_config_at(&path).expect("loads config"), config);
        assert_eq!(
            load_models_config_at(&dir.path().join("missing.json")).expect("loads missing"),
            ModelsConfig::default()
        );
        std::fs::write(&path, "not json").expect("writes invalid config");
        assert!(load_models_config_at(&path).is_err());
    }

    #[test]
    fn resolves_builtin_and_custom_selections() {
        let config = ModelsConfig::default();
        let selection = default_selection();
        let resolved = resolve_selection(&config, &selection).expect("resolves builtin");
        assert_eq!(resolved.provider, "deepseek");
        assert_eq!(resolved.model, "deepseek-flash");
        assert_eq!(resolved.protocol, ModelProtocol::OpenAiCompatible);
        assert_eq!(resolved.context_window, 1_048_576);
        assert!(resolved.builtin);

        let config = custom_config();
        let resolved = resolve_selection(&config, config.selected.as_ref().expect("selected"))
            .expect("resolves custom");
        assert_eq!(resolved.provider, "local");
        assert_eq!(resolved.api_key.as_deref(), Some("secret"));
        assert_eq!(resolved.effort, ReasoningEffort::Max);
        assert_eq!(resolved.context_window, super::DEFAULT_CONTEXT_WINDOW);
        assert!(!resolved.builtin);
    }

    #[test]
    fn resolves_request_overrides_and_falls_back_to_a_valid_selection() {
        let config = custom_config();
        let resolved = resolve_request(
            &config,
            Some("deepseek"),
            Some("deepseek-v4-pro"),
            Some(ReasoningEffort::Low),
        )
        .expect("resolves override");
        assert_eq!(resolved.provider, "deepseek");
        assert_eq!(resolved.model, "deepseek-v4-pro");
        assert_eq!(resolved.effort, ReasoningEffort::Low);

        let mut config = config;
        config.selected = Some(ModelSelection {
            provider: "gone".to_string(),
            model: "gone".to_string(),
            effort: ReasoningEffort::Max,
        });
        assert_eq!(current_selection(&config), default_selection());
        assert!(find_model(&config, "local", "local-model").is_some());
        let builtin_total: usize = builtin_providers()
            .iter()
            .map(|provider| provider.models.len())
            .sum();
        assert_eq!(available_models(&config).len(), builtin_total + 1);
    }

    #[test]
    fn applies_saved_builtin_settings_over_the_compiled_catalog() {
        let provider = builtin_provider("deepseek").expect("catalog has deepseek");
        let mut config = ModelsConfig::default();
        let fetched = vec![
            FetchedModel {
                id: "deepseek-flash".to_string(),
                name: None,
                context_window: 0,
            },
            FetchedModel {
                id: "deepseek-custom".to_string(),
                name: Some("DeepSeek Custom".to_string()),
                context_window: 128_000,
            },
        ];
        let merged = merge_builtin_models(provider, fetched);
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0].name.as_deref(), Some("DeepSeek V4.1 Flash"));
        assert_eq!(merged[0].context_window, 1_048_576);
        assert_eq!(merged[1].name.as_deref(), Some("DeepSeek Custom"));
        config.builtin.insert(
            provider.id.to_string(),
            BuiltInConfig {
                api_key: Some("saved-key".to_string()),
                models: merged,
            },
        );
        let entries = provider_models(&config, provider);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[1].model_name, "DeepSeek Custom");
        assert_eq!(entries[1].context_window, 128_000);
        assert_eq!(
            builtin_api_key(&config, provider).as_deref(),
            Some("saved-key")
        );
        let resolved = resolve_selection(
            &config,
            &ModelSelection {
                provider: provider.id.to_string(),
                model: "deepseek-custom".to_string(),
                effort: ReasoningEffort::Low,
            },
        )
        .expect("resolves fetched model");
        assert_eq!(resolved.model_name, "DeepSeek Custom");
        assert_eq!(resolved.context_window, 128_000);
        assert_eq!(resolved.api_key.as_deref(), Some("saved-key"));
        assert_eq!(resolved.effort, ReasoningEffort::Low);
    }

    #[test]
    fn builds_protocol_urls() {
        assert_eq!(
            chat_completions_url("https://api.deepseek.com"),
            "https://api.deepseek.com/chat/completions"
        );
        assert_eq!(
            messages_url("https://api.anthropic.com"),
            "https://api.anthropic.com/v1/messages"
        );
        assert_eq!(
            messages_url("https://example.test/v1/"),
            "https://example.test/v1/messages"
        );
        assert_eq!(
            models_url(ModelProtocol::OpenAiCompatible, "https://api.openai.com/v1"),
            "https://api.openai.com/v1/models"
        );
        assert_eq!(
            models_url(
                ModelProtocol::AnthropicCompatible,
                "https://api.anthropic.com"
            ),
            "https://api.anthropic.com/v1/models"
        );
        assert_eq!(
            models_url(
                ModelProtocol::AnthropicCompatible,
                "https://api.deepseek.com"
            ),
            "https://api.deepseek.com/models"
        );
        assert_eq!(
            models_url(
                ModelProtocol::OpenAiCompatible,
                "https://api.openai.com/v1/chat/completions"
            ),
            "https://api.openai.com/v1/models"
        );
        assert_eq!(
            models_url(
                ModelProtocol::AnthropicCompatible,
                "https://api.minimax.io/anthropic"
            ),
            "https://api.minimax.io/anthropic/v1/models"
        );
        assert_eq!(
            models_url(
                ModelProtocol::OpenAiCompatible,
                "https://generativelanguage.googleapis.com/v1beta/openai"
            ),
            "https://generativelanguage.googleapis.com/v1beta/openai/models"
        );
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

    #[test]
    fn derives_unique_provider_ids() {
        let mut config = custom_config();
        assert_eq!(unique_provider_id("Local", &config), "local-2");
        assert_eq!(unique_provider_id("My Gateway", &config), "my-gateway");
        assert_eq!(unique_provider_id("DeepSeek", &config), "deepseek-2");
        assert_eq!(unique_provider_id("123", &config), "provider-123");
        config.providers.push(CustomProvider {
            id: "my-gateway".to_string(),
            name: "My Gateway".to_string(),
            protocol: ModelProtocol::OpenAiCompatible,
            base_url: String::new(),
            api_key: None,
            models: Vec::new(),
        });
        assert_eq!(unique_provider_id("My Gateway", &config), "my-gateway-2");
    }
}
