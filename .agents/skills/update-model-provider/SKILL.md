---
name: update-model-provider
description: Use when maintaining Rin's built-in model provider catalog in `crates/rin-core/src/models.catalog.json`, periodic model refreshes, adding or removing providers, updating endpoints, environment variables, icons, or context windows, and validating the catalog before committing.
---

# Update the Built-in Provider Catalog

This SOP keeps `crates/rin-core/src/models.catalog.json` current. `crates/rin-core/build.rs` compiles the JSON into the built-in provider table, so each edit changes the Models settings page, the model picker, and model resolution. Run this SOP when a provider announces new models, when a user reports a missing or stale model, after a provider changes its endpoint or environment variable, when adding a provider, or on a regular refresh schedule.

## Sources

Use these sources in order. Do not invent values. When sources disagree, prefer the provider's official API documentation, then the live endpoint listing, then the catalog.

1. Official provider documentation: current chat model ids, context windows, API base URL, wire protocol, API key environment variable, and retired models.
2. DeepSeek Harness reference, read-only under `THIRD_PARTY/deepseek-harness/`:
   - `packages/llm/llm-pi-ai/src/provider-data.generated.ts` lists provider ids, credential environment variables, and default base URLs. Compare entries with matching ids such as `deepseek`, `moonshotai`, `moonshotai-cn`, `minimax`, `minimax-cn`, `xiaomi`, `zai`, `openai`, `anthropic`, and `google`.
   - `packages/llm/llm-pi-ai/src/discovery.ts` implements model listing URLs, authentication headers, response parsing, and limits. Check it when adding a provider with an unusual endpoint or listing shape.
   - `packages/llm/llm-pi-ai/README.md` documents route configuration, model discovery, and reasoning effort handling.
   - `docs/upgrade-guide/` records model catalog removals and capacity changes in upstream DSH releases. Search it when a model disappears or changes.
   - Do not copy DSH provider ids or URLs blindly. For example, DSH `zai` points at the coding plan endpoint `https://api.z.ai/api/coding/paas/v4`, while Rin `zai` uses the standard `https://api.z.ai/api/paas/v4`; DSH `google` uses the native Generative Language API, while Rin `google` uses its OpenAI-compatible endpoint. Never edit files under `THIRD_PARTY/`.
3. Live model listing: run `scripts/catalog.py fetch` with provider keys set in the environment. The endpoint reports which model ids are served now, but it often omits display names and context windows and can include embedding, image, audio, realtime, or classifier models.

## Catalog fields

Each provider entry has exactly `id`, `name`, `protocol`, `base_url`, `api_key_env`, `icon`, and `models`. Each model entry has exactly `id`, `name`, and `context_window`.

- `id`: stable lowercase kebab-case provider key. Use `<vendor>-cn` for a China endpoint and bare `<vendor>` for the international endpoint, matching the existing pairs `stepfun-cn` and `stepfun`, `moonshotai-cn` and `moonshotai`, `zai-cn` and `zai`, and `minimax-cn` and `minimax`. Never rename a shipped id: `models.json` stores saved keys and the selected model by provider id, and a rename drops those settings.
- `name`: English display name. Paired providers carry `(China)` or `(International)`.
- `protocol`: only `openai-compatible` or `anthropic-compatible`. `build.rs` rejects any other value. Adding a protocol requires code changes in `crates/rin-core/src/models.rs`, the backend, and the GUI, not only a catalog entry.
- `base_url`: API root for chat or messages, not the listing URL. Do not include a trailing slash. `openai-compatible` appends `/chat/completions` and `/models`; `anthropic-compatible` appends `/v1/messages` unless the base already ends in `/v1`, and lists models at the root `/v1/models`, except `https://api.deepseek.com`, which lists at `/models`. Check `models_url`, `messages_url`, and `chat_completions_url` in `models.rs` when an endpoint needs a new rule.
- `api_key_env`: environment variable fallback for the provider key. Use the canonical name from the provider documentation or DSH `provider-data.generated.ts`; keep it uppercase. A key saved from the Models page takes precedence over the environment.
- `icon`: key accepted by `crates/rin-frontend-gui/src/icons.rs::provider`. Existing keys are `deepseek`, `stepfun`, `kimi`, `glm`, `mimo`, `minimax`, `hunyuan`, `openai`, `anthropic`, and `gemini`. For a new brand, add its SVG to `PROVIDER_FILES` in `crates/rin-frontend-gui/build.rs` from the pinned `lobe-icons` revision, add a `provider_icon_set!` arm and a `provider` match arm in `icons.rs`, and use the same key in the catalog. Do not edit `THIRD_PARTY/` files.
- `models`: seed models shown before the user fetches models from the provider endpoint. After a fetch, the fetched list replaces the seed list for that provider in `models.json`.
  - `id`: exact wire model id, case-sensitive.
  - `name`: English display name.
  - `context_window`: context window in tokens. Use `0` only when the value is unknown; it falls back to `DEFAULT_CONTEXT_WINDOW` (1,000,000). Do not guess a positive value.
  - Put the recommended model first within a provider. The default provider is `deepseek`, and its first model is the default selection. Today that model is `deepseek-v4-flash`, which is also used by legacy config in `crates/rin-backend/src/config.rs`. If the default model changes, update `default_selection` in `crates/rin-core/src/models.rs`, `DEEPSEEK_MODEL` in `crates/rin-backend/src/config.rs`, and their tests together.
  - Provider order is display order. Keep the default provider first.

## SOP

1. Check the worktree and the current catalog:

   ```sh
   git status --short
   python3 .agents/skills/update-model-provider/scripts/catalog.py check
   ```

   Use `python` instead of `python3` when `python3` is not aliased on Windows. Resolve any error before editing. Warnings about unknown context windows are expected while seed data is incomplete.

2. Probe live provider listings for providers whose environment key is set:

   ```sh
   python3 .agents/skills/update-model-provider/scripts/catalog.py fetch
   python3 .agents/skills/update-model-provider/scripts/catalog.py fetch --provider deepseek --provider moonshotai-cn
   ```

   The script prints endpoint-only models, catalog-only models, and changed names or context windows. It skips providers whose `api_key_env` is unset, never prints keys, and never writes files. Set keys only in the shell environment; never put a key in the catalog, documentation, or commit. In PowerShell use `$env:NAME = "value"`; in Git Bash use `export NAME="value"`. Treat `401` and `403` as a key problem, timeouts or connection failures as network access problems, and SSL certificate verification failures as a proxy or trust store problem; retry later or fall back to official documentation. Use `--json` when another tool needs to parse the result, and `--timeout` to shorten or extend the request timeout. Keep only chat models that Rin can call; do not add every id the endpoint lists.

3. Cross-check drift against DSH and official documentation:
   - compare matching provider environment names and base URLs with `THIRD_PARTY/deepseek-harness/packages/llm/llm-pi-ai/src/provider-data.generated.ts`;
   - search `THIRD_PARTY/deepseek-harness/docs/upgrade-guide/` for removed model ids, context window changes, and reasoning effort changes;
   - confirm new providers, domestic and international endpoints, and context windows on the provider's official documentation.

4. Edit `crates/rin-core/src/models.catalog.json`:
   - refresh seed models in place: add current chat models, remove retired ids, update names and context windows, and keep ids stable unless the vendor changed the wire model id;
   - add a provider: add one complete entry with at least one model, and wire its icon if the icon key is new;
   - remove a provider only when the vendor or endpoint is retired. Saved selections and keys for the removed id stop loading, and `current_selection` falls back to the default selection;
   - keep the file valid JSON and keep every required field.

5. Update related code and tests only where the change reaches them:
   - new protocol or URL rule: update `crates/rin-core/src/models.rs` URL builders, request headers, response parsing, and the protocol mapping in `crates/rin-core/build.rs`;
   - new icon: update `crates/rin-frontend-gui/build.rs` and `crates/rin-frontend-gui/src/icons.rs`;
   - changed default model: update `default_selection`, `DEEPSEEK_MODEL`, and the tests that assert them;
   - add or update assertions in `crates/rin-core/src/models.rs` tests and provider expectations in `crates/rin-backend/src/config.rs` tests.
   - Keep build script output valid under the strict lint set. `build.rs` formats catalog numbers; never edit generated `model_catalog.rs` under `target`.

6. Validate:

   ```sh
   python3 .agents/skills/update-model-provider/scripts/catalog.py check
   cargo fmt --all -- --check
   cargo test -p rin-core --lib
   cargo test -p rin-backend --lib
   cargo clippy -p rin-core -p rin-backend -p rin-frontend-gui -p rin -p rin-frontend-tui --all-targets -- -D warnings
   ```

   Also run `cargo test -p rin-frontend-gui --lib` when icons or model settings UI code changed. Run per-crate commands; avoid a workspace-wide build while the debugger is watching the binary. A new icon key makes the GUI build script fetch pinned `lobe-icons` files into `THIRD_PARTY/provider-icons`; do not commit anything under `THIRD_PARTY/`.

7. Record shipped changes:
   - a catalog refresh or a new or removed provider is user-visible: load the `changelog-entry` skill and update `docs/changelog.md` under `## [Unreleased]`. Amend the existing model settings bullet when this is part of the same unreleased change; otherwise add a new bullet;
   - skill, script, documentation, or test-only changes get no changelog entry.

8. Commit:
   - review `git diff` and confirm that no `models.json`, API key, or `THIRD_PARTY/` file is staged;
   - use a Conventional Commit subject such as `feat(models): add ...`, `fix(models): correct ...`, or `chore(models): refresh provider catalog`;
   - do not commit unless the user asks.

## Script reference

`scripts/catalog.py` uses only the Python standard library.

- `check [--catalog PATH]`: validates the provider and model schema, unique ids, protocol names, URL shape, environment variable names, icon wiring against `icons.rs` and `build.rs`, and warns about `context_window` 0 and a missing default model. It exits non-zero on errors.
- `fetch [--provider ID ...] [--timeout SECONDS] [--json] [--catalog PATH]`: requests each provider listing with the matching `api_key_env` value, parses `data` arrays, Gemini `models` arrays, and `models` maps, then reports endpoint-only ids, catalog-only ids, and changed names or context windows. It exits non-zero when a request or response fails; skipped providers without a key do not fail the run.
