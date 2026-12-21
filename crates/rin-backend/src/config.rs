//! Provider settings loaded from `config.yaml` in the Rin config directory.

use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use rin_core::config_dir;
use serde::Deserialize;

const DEEPSEEK_BASE_URL: &str = "https://api.deepseek.com";
const DEEPSEEK_MODEL: &str = "deepseek-flash";
const OPENAI_BASE_URL: &str = "https://api.openai.com/v1";
const DEEPSEEK_KEY_ENV: &str = "DEEPSEEK_API_KEY";
const OPENAI_KEY_ENV: &str = "OPENAI_API_KEY";

/// Model provider protocol spoken by the backend.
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

/// Settings read from the optional YAML config file.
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
    /// Selected provider protocol.
    pub provider: Provider,
    /// Model name sent in the request body.
    pub model: String,
    /// Full chat completions endpoint.
    pub url: String,
    /// Bearer token, omitted from requests when absent.
    pub api_key: Option<String>,
}

/// Loads the provider config, falling back to defaults and environment keys.
///
/// The file is read for every request so edits apply to the next play.
///
/// # Errors
///
/// Returns an error message when the file cannot be read or parsed, when
/// `openai-compatible` has no model or when the `DeepSeek` key is missing.
pub fn load() -> Result<ProviderConfig, String> {
    let path = config_path();
    let file = match &path {
        Some(path) => read_config_file(path)?,
        None => FileConfig::default(),
    };
    resolve(file, path.as_deref())
}

fn config_path() -> Option<PathBuf> {
    config_dir().map(|dir| dir.join("config.yaml"))
}

fn read_config_file(path: &Path) -> Result<FileConfig, String> {
    match fs::read_to_string(path) {
        Ok(text) if text.trim().is_empty() => Ok(FileConfig::default()),
        Ok(text) => serde_yaml::from_str(&text)
            .map_err(|error| format!("invalid config at {}: {error}", label(path))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(FileConfig::default()),
        Err(error) => Err(format!("cannot read config at {}: {error}", label(path))),
    }
}

fn resolve(file: FileConfig, path: Option<&Path>) -> Result<ProviderConfig, String> {
    let provider = file.provider.unwrap_or_default();
    let model = match non_empty(file.model) {
        Some(model) => model,
        None => match provider {
            Provider::DeepSeek => DEEPSEEK_MODEL.to_string(),
            Provider::OpenAiCompatible => {
                return Err(format!(
                    "missing `model` for `openai-compatible` in {}",
                    path_label(path)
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
            path_label(path)
        ));
    }
    Ok(ProviderConfig {
        provider,
        model,
        url: chat_completions_url(&base),
        api_key,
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

fn chat_completions_url(base: &str) -> String {
    let trimmed = base.trim_end_matches('/');
    if trimmed.ends_with("/chat/completions") {
        trimmed.to_string()
    } else {
        format!("{trimmed}/chat/completions")
    }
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
    use super::{FileConfig, Provider, chat_completions_url, resolve};
    use std::path::Path;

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
        let config = resolve(deepseek_file("key"), None).expect("resolves");
        assert_eq!(config.provider, Provider::DeepSeek);
        assert_eq!(config.model, "deepseek-flash");
        assert_eq!(config.url, "https://api.deepseek.com/chat/completions");
        assert_eq!(config.api_key.as_deref(), Some("key"));
    }

    #[test]
    fn resolves_compatible_endpoint() {
        let file = FileConfig {
            provider: Some(Provider::OpenAiCompatible),
            model: Some("local-model".to_string()),
            base_url: Some("http://localhost:8000/v1/".to_string()),
            api_key: None,
        };
        let config = resolve(file, None).expect("resolves");
        assert_eq!(config.provider, Provider::OpenAiCompatible);
        assert_eq!(config.model, "local-model");
        assert_eq!(config.url, "http://localhost:8000/v1/chat/completions");
    }

    #[test]
    fn requires_a_model_for_compatible_endpoints() {
        let file = FileConfig {
            provider: Some(Provider::OpenAiCompatible),
            model: Some("  ".to_string()),
            base_url: None,
            api_key: None,
        };
        let error = resolve(file, Some(Path::new("/tmp/config.yaml"))).expect_err("rejects");
        assert_eq!(
            error,
            "missing `model` for `openai-compatible` in `/tmp/config.yaml`"
        );
    }

    #[test]
    fn keeps_full_chat_completions_urls() {
        assert_eq!(
            chat_completions_url("https://example.test/v1/chat/completions"),
            "https://example.test/v1/chat/completions"
        );
        assert_eq!(
            chat_completions_url("https://example.test/v1///"),
            "https://example.test/v1/chat/completions"
        );
    }
}
