//! Generate the built-in provider table from `models.catalog.json`.

use std::env;
use std::fmt::Write as _;
use std::fs;
use std::path::PathBuf;

use serde::Deserialize;

#[derive(Deserialize)]
struct Catalog {
    providers: Vec<ProviderRow>,
}

#[derive(Deserialize)]
struct ProviderRow {
    id: String,
    name: String,
    protocol: String,
    base_url: String,
    api_key_env: String,
    icon: String,
    models: Vec<ModelRow>,
}

#[derive(Deserialize)]
struct ModelRow {
    id: String,
    name: String,
    context_window: u32,
}

fn main() {
    println!("cargo:rerun-if-changed=src/models.catalog.json");
    let manifest_dir =
        PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR is set by Cargo"));
    let source = manifest_dir.join("src/models.catalog.json");
    let text = fs::read_to_string(&source).expect("reads models.catalog.json");
    let catalog: Catalog = serde_json::from_str(&text).expect("parses models.catalog.json");
    let generated = render(&catalog);
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR is set by Cargo"));
    fs::write(out_dir.join("model_catalog.rs"), generated)
        .expect("writes the generated model catalog");
}

fn render(catalog: &Catalog) -> String {
    let mut out =
        String::from("// Generated from `models.catalog.json`; edit the JSON file instead.\n");
    out.push_str("const BUILT_IN_PROVIDERS: &[BuiltInProvider] = &[\n");
    for provider in &catalog.providers {
        render_provider(&mut out, provider);
    }
    out.push_str("];\n");
    out
}

fn render_provider(out: &mut String, provider: &ProviderRow) {
    let protocol = match provider.protocol.as_str() {
        "openai-compatible" => "ModelProtocol::OpenAiCompatible",
        "anthropic-compatible" => "ModelProtocol::AnthropicCompatible",
        other => panic!("unknown protocol `{other}` in models.catalog.json"),
    };
    out.push_str("    BuiltInProvider {\n");
    field(out, "id", &provider.id);
    field(out, "name", &provider.name);
    let _ = writeln!(out, "        protocol: {protocol},");
    field(out, "base_url", &provider.base_url);
    field(out, "api_key_env", &provider.api_key_env);
    field(out, "icon", &provider.icon);
    out.push_str("        models: &[\n");
    for model in &provider.models {
        out.push_str("            BuiltInModel {\n");
        field_indented(out, "id", &model.id, 16);
        field_indented(out, "name", &model.name, 16);
        let _ = writeln!(
            out,
            "                context_window: {},",
            number(model.context_window)
        );
        out.push_str("            },\n");
    }
    out.push_str("        ],\n    },\n");
}

fn field(out: &mut String, name: &str, value: &str) {
    field_indented(out, name, value, 8);
}

fn field_indented(out: &mut String, name: &str, value: &str, indent: usize) {
    let padding = " ".repeat(indent);
    let _ = writeln!(out, "{padding}{name}: {value:?},");
}

fn number(value: u32) -> String {
    let digits = value.to_string();
    let mut out = String::new();
    for (index, ch) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push('_');
        }
        out.push(ch);
    }
    out
}
