//! Models overlay rows, provider selection and model configuration forms.

use rin_core::models::{self, BuiltInProvider, DEFAULT_CONTEXT_WINDOW};
use rin_core::{ModelEntry, ModelProtocol, ModelSelection, ModelsConfig};

use crate::input::TextInput;
use crate::sessions::SelectionMove;

/// Kind of custom provider creation row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddProviderKind {
    /// `Anthropic` compatible provider.
    Anthropic,
    /// `OpenAI` compatible provider.
    OpenAi,
}

impl AddProviderKind {
    /// Returns the wire protocol for the new provider.
    #[must_use]
    pub const fn protocol(self) -> ModelProtocol {
        match self {
            Self::Anthropic => ModelProtocol::AnthropicCompatible,
            Self::OpenAi => ModelProtocol::OpenAiCompatible,
        }
    }

    /// Returns the default provider display name.
    #[must_use]
    pub const fn default_name(self) -> &'static str {
        match self {
            Self::Anthropic => "Anthropic",
            Self::OpenAi => "OpenAI",
        }
    }

    /// Returns the default endpoint root.
    #[must_use]
    pub const fn default_base_url(self) -> &'static str {
        match self {
            Self::Anthropic => "https://api.anthropic.com",
            Self::OpenAi => "https://api.openai.com/v1",
        }
    }

    /// Returns the Add row label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Anthropic => "Add Anthropic provider",
            Self::OpenAi => "Add OpenAI provider",
        }
    }
}

/// Stable identity of a selectable Models overlay row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelTarget {
    /// Add custom provider row.
    Add(AddProviderKind),
    /// Built-in provider header by provider id.
    Builtin(String),
    /// One selectable model.
    Model {
        /// Provider identifier.
        provider: String,
        /// Model identifier.
        model: String,
    },
    /// Custom provider header by provider id.
    Custom(String),
}

/// Visual content of one Models overlay row.
#[derive(Debug, Clone)]
pub enum ModelRowKind {
    /// Add provider row.
    Add {
        /// Provider kind to create.
        kind: AddProviderKind,
    },
    /// Built-in provider header.
    BuiltinHeader {
        /// Provider display name.
        name: String,
        /// Protocol label.
        protocol: &'static str,
        /// Whether a key is available from config or environment.
        configured: bool,
        /// Whether this is the current provider.
        current: bool,
    },
    /// Selectable model row.
    Model {
        /// Model metadata.
        entry: ModelEntry,
        /// Whether this model is selected.
        selected: bool,
    },
    /// Custom provider header.
    CustomHeader {
        /// Provider display name.
        name: String,
        /// Base URL.
        base_url: String,
        /// Protocol label.
        protocol: &'static str,
        /// Whether models are being fetched.
        refreshing: bool,
    },
    /// Non-selectable "No models" row under a custom provider.
    CustomEmpty,
}

/// One flattened Models overlay row.
#[derive(Debug, Clone)]
pub struct ModelRow {
    /// Selectable target, absent for informational rows.
    pub target: Option<ModelTarget>,
    /// Row display data.
    pub kind: ModelRowKind,
}

/// Borrowed model state needed to build overlay rows.
pub struct ModelsInput<'a> {
    /// Model configuration.
    pub config: &'a ModelsConfig,
    /// Effective selection.
    pub selection: &'a ModelSelection,
    /// Custom provider id currently being refreshed.
    pub refreshing: Option<&'a str>,
}

/// Mutable Models overlay state.
#[derive(Debug)]
pub struct ModelsState {
    /// Selected stable target.
    pub selected: Option<ModelTarget>,
    /// Open model configuration form.
    pub form: Option<ModelsForm>,
    /// Custom provider id currently refreshing.
    pub refreshing: Option<String>,
}

impl ModelsState {
    /// Creates overlay state focused on the current model.
    #[must_use]
    pub fn new(rows: &[ModelRow]) -> Self {
        Self {
            selected: initial_target(rows),
            form: None,
            refreshing: None,
        }
    }

    /// Returns the selected row index and row, falling back when a target vanished.
    #[must_use]
    pub fn selected_row<'a>(&self, rows: &'a [ModelRow]) -> Option<(usize, &'a ModelRow)> {
        let index = resolve_selection(rows, self.selected.as_ref())?;
        Some((index, &rows[index]))
    }

    /// Moves selection across selectable rows, skipping informational rows.
    pub fn move_selection(&mut self, rows: &[ModelRow], action: SelectionMove, page: usize) {
        let selectable: Vec<usize> = rows
            .iter()
            .enumerate()
            .filter_map(|(index, row)| row.target.as_ref().map(|_| index))
            .collect();
        if selectable.is_empty() {
            self.selected = None;
            return;
        }
        let current_row = resolve_selection(rows, self.selected.as_ref());
        let position = current_row
            .and_then(|row_index| selectable.iter().position(|&index| index == row_index))
            .unwrap_or(0);
        let last = selectable.len().saturating_sub(1);
        let page = page.max(1);
        let next = match action {
            SelectionMove::Up => position.saturating_sub(1),
            SelectionMove::Down => position.saturating_add(1).min(last),
            SelectionMove::PageUp => position.saturating_sub(page),
            SelectionMove::PageDown => position.saturating_add(page).min(last),
            SelectionMove::Home => 0,
            SelectionMove::End => last,
        };
        self.selected.clone_from(&rows[selectable[next]].target);
    }
}

/// Returns whether a built-in provider's models are shown by the picker.
#[must_use]
pub fn shows_builtin_models(
    config: &ModelsConfig,
    selection: &ModelSelection,
    provider: &BuiltInProvider,
) -> bool {
    selection.provider == provider.id
        || provider.id == "deepseek"
        || models::builtin_api_key(config, provider).is_some()
}

/// Flattens model configuration into overlay rows.
#[must_use]
pub fn build_rows(input: &ModelsInput<'_>) -> Vec<ModelRow> {
    let mut rows = vec![
        ModelRow {
            target: Some(ModelTarget::Add(AddProviderKind::Anthropic)),
            kind: ModelRowKind::Add {
                kind: AddProviderKind::Anthropic,
            },
        },
        ModelRow {
            target: Some(ModelTarget::Add(AddProviderKind::OpenAi)),
            kind: ModelRowKind::Add {
                kind: AddProviderKind::OpenAi,
            },
        },
    ];
    for provider in models::builtin_providers() {
        let configured = models::builtin_api_key(input.config, provider).is_some();
        rows.push(ModelRow {
            target: Some(ModelTarget::Builtin(provider.id.to_string())),
            kind: ModelRowKind::BuiltinHeader {
                name: provider.name.to_string(),
                protocol: provider.protocol.label(),
                configured,
                current: input.selection.provider == provider.id,
            },
        });
        if shows_builtin_models(input.config, input.selection, provider) {
            for entry in models::provider_models(input.config, provider) {
                let selected = entry.provider == input.selection.provider
                    && entry.model == input.selection.model;
                rows.push(ModelRow {
                    target: Some(ModelTarget::Model {
                        provider: entry.provider.clone(),
                        model: entry.model.clone(),
                    }),
                    kind: ModelRowKind::Model { entry, selected },
                });
            }
        }
    }
    for provider in &input.config.providers {
        rows.push(ModelRow {
            target: Some(ModelTarget::Custom(provider.id.clone())),
            kind: ModelRowKind::CustomHeader {
                name: provider.name.clone(),
                base_url: provider.base_url.clone(),
                protocol: provider.protocol.label(),
                refreshing: input.refreshing == Some(provider.id.as_str()),
            },
        });
        if provider.models.is_empty() {
            rows.push(ModelRow {
                target: None,
                kind: ModelRowKind::CustomEmpty,
            });
        }
        for model in &provider.models {
            let model_name = model
                .name
                .clone()
                .filter(|name| !name.trim().is_empty())
                .unwrap_or_else(|| model.id.clone());
            let entry = ModelEntry {
                provider: provider.id.clone(),
                provider_name: provider.name.clone(),
                icon: "custom",
                protocol: provider.protocol,
                model: model.id.clone(),
                model_name,
                context_window: if model.context_window == 0 {
                    DEFAULT_CONTEXT_WINDOW
                } else {
                    model.context_window
                },
            };
            let selected =
                entry.provider == input.selection.provider && entry.model == input.selection.model;
            rows.push(ModelRow {
                target: Some(ModelTarget::Model {
                    provider: entry.provider.clone(),
                    model: entry.model.clone(),
                }),
                kind: ModelRowKind::Model { entry, selected },
            });
        }
    }
    rows
}

/// Finds the row matching a stable target.
#[must_use]
pub fn resolve_selection(rows: &[ModelRow], selected: Option<&ModelTarget>) -> Option<usize> {
    if let Some(target) = selected
        && let Some(index) = rows
            .iter()
            .position(|row| row.target.as_ref() == Some(target))
    {
        return Some(index);
    }
    rows.iter().position(|row| row.target.is_some())
}

/// Chooses the selected model row, otherwise the first selectable row.
#[must_use]
pub fn initial_target(rows: &[ModelRow]) -> Option<ModelTarget> {
    rows.iter()
        .find(|row| matches!(row.kind, ModelRowKind::Model { selected: true, .. }))
        .and_then(|row| row.target.clone())
        .or_else(|| {
            rows.iter()
                .find(|row| matches!(row.kind, ModelRowKind::Model { .. }))
                .and_then(|row| row.target.clone())
        })
        .or_else(|| rows.iter().find_map(|row| row.target.clone()))
}

/// Kind of model settings form.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelsFormKind {
    /// Create a custom provider.
    CreateCustom {
        /// Provider protocol.
        protocol: ModelProtocol,
    },
    /// Set the API key of one built-in provider.
    Builtin {
        /// Built-in provider identifier.
        provider: &'static str,
    },
}

/// One labeled model form input.
#[derive(Debug)]
pub struct ModelField {
    /// Field label.
    pub label: &'static str,
    /// Single-line input state.
    pub input: TextInput,
}

/// Model provider creation or API key form.
#[derive(Debug)]
pub struct ModelsForm {
    /// What the form submits.
    pub kind: ModelsFormKind,
    /// Fields in Tab order.
    pub fields: Vec<ModelField>,
    /// Active field index.
    pub active: usize,
    /// Validation or backend error.
    pub error: Option<String>,
    /// Whether waiting for a Models event after submission.
    pub fetching: bool,
}

impl ModelsForm {
    /// Creates a custom provider form with GUI defaults.
    #[must_use]
    pub fn create_custom(kind: AddProviderKind) -> Self {
        Self {
            kind: ModelsFormKind::CreateCustom {
                protocol: kind.protocol(),
            },
            fields: vec![
                field("Name", kind.default_name()),
                field("Base URL", kind.default_base_url()),
                field("API key", ""),
            ],
            active: 0,
            error: None,
            fetching: false,
        }
    }

    /// Creates a built-in provider API key form.
    #[must_use]
    pub fn builtin(provider: &'static str, saved_key: Option<&str>) -> Self {
        Self {
            kind: ModelsFormKind::Builtin { provider },
            fields: vec![field("API key", saved_key.unwrap_or_default())],
            active: 0,
            error: None,
            fetching: false,
        }
    }

    /// Returns the form modal title.
    #[must_use]
    pub fn title(&self) -> String {
        match self.kind {
            ModelsFormKind::CreateCustom { protocol } => match protocol {
                ModelProtocol::AnthropicCompatible => "New Anthropic provider".to_string(),
                ModelProtocol::OpenAiCompatible => "New OpenAI provider".to_string(),
            },
            ModelsFormKind::Builtin { provider } => {
                let name =
                    models::builtin_provider(provider).map_or(provider, |builtin| builtin.name);
                format!("{name} API key")
            }
        }
    }

    /// Returns the active field input mutably.
    pub fn active_input_mut(&mut self) -> Option<&mut TextInput> {
        self.fields
            .get_mut(self.active)
            .map(|field| &mut field.input)
    }

    /// Moves focus to the next or previous field, wrapping at both ends.
    pub const fn next_field(&mut self, forward: bool) {
        let len = self.fields.len();
        if len == 0 {
            return;
        }
        self.active = if forward {
            (self.active + 1) % len
        } else {
            (self.active + len - 1) % len
        };
    }

    /// Returns one field value trimmed.
    #[must_use]
    pub fn value(&self, index: usize) -> String {
        self.fields
            .get(index)
            .map_or_else(String::new, |field| field.input.value().trim().to_string())
    }

    /// Validates a custom provider form and returns its submission fields.
    ///
    /// # Errors
    ///
    /// Returns the user-facing validation message.
    pub fn create_submission(
        &self,
    ) -> Result<(String, ModelProtocol, String, Option<String>), String> {
        let ModelsFormKind::CreateCustom { protocol } = self.kind else {
            return Err("Not a custom provider form".to_string());
        };
        let name = self.value(0);
        let base_url = self.value(1);
        let api_key = self.value(2);
        if name.is_empty() {
            return Err("Provider name is required".to_string());
        }
        if !(base_url.starts_with("http://") || base_url.starts_with("https://")) {
            return Err("Base URL must start with http:// or https://".to_string());
        }
        Ok((
            name,
            protocol,
            base_url,
            (!api_key.is_empty()).then_some(api_key),
        ))
    }

    /// Reads the built-in provider key form submission.
    ///
    /// # Errors
    ///
    /// Returns a message when this is not a built-in key form.
    pub fn builtin_submission(&self) -> Result<(&'static str, Option<String>), String> {
        let ModelsFormKind::Builtin { provider } = self.kind else {
            return Err("Not a built-in provider form".to_string());
        };
        let key = self.value(0);
        Ok((provider, (!key.is_empty()).then_some(key)))
    }
}

/// Creates one single-line form field.
fn field(label: &'static str, value: &str) -> ModelField {
    let mut input = TextInput::new(false);
    input.set_text(value);
    ModelField { label, input }
}

#[cfg(test)]
mod tests {
    use super::{
        AddProviderKind, ModelRowKind, ModelsForm, ModelsInput, ModelsState, build_rows,
        shows_builtin_models,
    };
    use rin_core::models::BuiltInProvider;
    use rin_core::{
        BuiltInConfig, CustomModel, CustomProvider, ModelProtocol, ModelSelection, ModelsConfig,
        ReasoningEffort,
    };

    fn custom_config() -> ModelsConfig {
        let mut config = ModelsConfig::default();
        config.providers.push(CustomProvider {
            id: "local".to_string(),
            name: "Local".to_string(),
            protocol: ModelProtocol::OpenAiCompatible,
            base_url: "http://127.0.0.1:1234/v1".to_string(),
            api_key: None,
            models: vec![CustomModel {
                id: "local-model".to_string(),
                name: Some("Local Model".to_string()),
                context_window: 0,
            }],
        });
        config
    }

    #[test]
    fn filters_builtin_models_like_the_gui_picker() {
        let config = ModelsConfig::default();
        let selection = ModelSelection {
            provider: "deepseek".to_string(),
            model: "deepseek-flash".to_string(),
            effort: ReasoningEffort::High,
        };
        let dummy = BuiltInProvider {
            id: "dummy",
            name: "Dummy",
            protocol: ModelProtocol::OpenAiCompatible,
            base_url: "http://127.0.0.1:9",
            api_key_env: "RIN_TUI_TEST_NEVER_SET_9F3A",
            icon: "custom",
            models: &[],
        };
        assert!(!shows_builtin_models(&config, &selection, &dummy));
        let deepseek = rin_core::models::builtin_provider("deepseek").expect("deepseek catalog");
        assert!(shows_builtin_models(&config, &selection, deepseek));
        let mut configured = config;
        configured.builtin.insert(
            "dummy".to_string(),
            BuiltInConfig {
                api_key: Some("saved".to_string()),
                models: Vec::new(),
            },
        );
        assert!(shows_builtin_models(&configured, &selection, &dummy));
    }

    #[test]
    fn builds_add_builtin_and_custom_rows() {
        let config = custom_config();
        let selection = ModelSelection {
            provider: "local".to_string(),
            model: "local-model".to_string(),
            effort: ReasoningEffort::High,
        };
        let rows = build_rows(&ModelsInput {
            config: &config,
            selection: &selection,
            refreshing: Some("local"),
        });
        assert!(matches!(rows[0].kind, ModelRowKind::Add { .. }));
        assert!(rows.iter().any(|row| matches!(
            &row.kind,
            ModelRowKind::CustomHeader {
                refreshing: true,
                ..
            }
        )));
        assert!(rows.iter().any(|row| matches!(
            &row.kind,
            ModelRowKind::Model { entry, selected: true } if entry.model == "local-model"
        )));
        let state = ModelsState::new(&rows);
        assert!(matches!(
            state.selected,
            Some(super::ModelTarget::Model { .. })
        ));
    }

    #[test]
    fn validates_custom_provider_form() {
        let mut form = ModelsForm::create_custom(AddProviderKind::Anthropic);
        assert_eq!(form.title(), "New Anthropic provider");
        assert_eq!(form.fields[0].input.value(), "Anthropic");
        assert_eq!(form.fields[1].input.value(), "https://api.anthropic.com");
        form.fields[0].input.set_text(" ");
        assert!(form.create_submission().is_err());
        form.fields[0].input.set_text("Mine");
        form.fields[1].input.set_text("ftp://bad");
        assert!(form.create_submission().is_err());
        form.fields[1].input.set_text("http://127.0.0.1:9000/v1");
        form.fields[2].input.set_text("secret");
        let (name, protocol, url, key) = form.create_submission().expect("valid form");
        assert_eq!(name, "Mine");
        assert_eq!(protocol, ModelProtocol::AnthropicCompatible);
        assert_eq!(url, "http://127.0.0.1:9000/v1");
        assert_eq!(key.as_deref(), Some("secret"));
    }

    #[test]
    fn reads_builtin_key_form_and_effort_is_preserved_selection() {
        let form = ModelsForm::builtin("deepseek", None);
        let (provider, key) = form.builtin_submission().expect("builtin form");
        assert_eq!(provider, "deepseek");
        assert_eq!(key, None);
        let mut saved = ModelsForm::builtin("deepseek", Some("abc"));
        assert_eq!(saved.fields[0].input.value(), "abc");
        saved.fields[0].input.set_text("");
        assert_eq!(saved.builtin_submission().expect("valid").1, None);
        saved.active = 0;
        saved.next_field(true);
        assert_eq!(saved.active, 0);
    }
}
