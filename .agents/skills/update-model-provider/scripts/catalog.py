#!/usr/bin/env python3
"""Validate Rin's built-in provider catalog and probe provider model listings."""

from __future__ import annotations

import argparse
import json
import os
import re
import sys
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[4]
DEFAULT_CATALOG = REPO_ROOT / "crates" / "rin-core" / "src" / "models.catalog.json"
ICONS_RS = REPO_ROOT / "crates" / "rin-frontend-gui" / "src" / "icons.rs"
GUI_BUILD_RS = REPO_ROOT / "crates" / "rin-frontend-gui" / "build.rs"

PROVIDER_FIELDS = {
    "id",
    "name",
    "protocol",
    "base_url",
    "api_key_env",
    "icon",
    "models",
}
MODEL_FIELDS = {"id", "name", "context_window"}
PROTOCOLS = {"openai-compatible", "anthropic-compatible"}
ID_PATTERN = re.compile(r"^[a-z0-9]+(?:-[a-z0-9]+)*$")
ENV_PATTERN = re.compile(r"^[A-Z][A-Z0-9_]*$")
ANTHROPIC_VERSION = "2023-06-01"
MODEL_LIST_LIMIT = "1000"
FETCH_TIMEOUT = 15.0
MAX_RESPONSE_BYTES = 4 * 1024 * 1024
DEFAULT_PROVIDER = "deepseek"
DEFAULT_MODEL = "deepseek-v4-flash"


def load_catalog(path: Path) -> dict:
    try:
        text = path.read_text(encoding="utf-8")
    except OSError as error:
        raise ValueError(f"cannot read `{path}`: {error}") from error
    try:
        catalog = json.loads(text)
    except json.JSONDecodeError as error:
        raise ValueError(f"invalid JSON in `{path}`: {error}") from error
    if not isinstance(catalog, dict):
        raise ValueError("catalog root must be an object")
    return catalog


def provider_icon_wiring() -> tuple[dict[str, str | None], set[str]]:
    files: set[str] = set()
    try:
        build_text = GUI_BUILD_RS.read_text(encoding="utf-8")
    except OSError:
        build_text = ""
    block = re.search(r"const PROVIDER_FILES:.*?=\s*&\[(.*?)\];", build_text, re.S)
    if block is not None:
        for _, local in re.findall(
            r'\(\s*"([^"]+)"\s*,\s*"([^"]+)"\s*,?\s*\)',
            block.group(1),
        ):
            files.add(local)

    try:
        icons_text = ICONS_RS.read_text(encoding="utf-8")
    except OSError:
        icons_text = ""
    function_files: dict[str, str] = {}
    block = re.search(r"provider_icon_set!\((.*?)\);", icons_text, re.S)
    if block is not None:
        function_files = dict(
            re.findall(r'(\w+)\s*=>\s*"([^"]+)"', block.group(1))
        )
    keys: dict[str, str | None] = {}
    block = re.search(
        r"pub fn provider\(name: &str\) -> Option<Svg>\s*\{(.*?)\n\}",
        icons_text,
        re.S,
    )
    if block is not None:
        for key, function in re.findall(
            r'"([^"]+)"\s*=>\s*Some\((\w+)\(\)\)',
            block.group(1),
        ):
            keys[key] = function_files.get(function)
    return keys, files


def string_field(
    value: object,
    field: str,
    location: str,
    errors: list[str],
) -> str | None:
    if not isinstance(value, str) or not value.strip():
        errors.append(f"{location}: `{field}` must be a non-empty string")
        return None
    if value != value.strip():
        errors.append(f"{location}: `{field}` must not have surrounding whitespace")
        return value.strip()
    return value


def validate_base_url(value: str, location: str, errors: list[str]) -> None:
    if any(character.isspace() for character in value):
        errors.append(f"{location}: `base_url` must not contain whitespace")
        return
    if value.endswith("/"):
        errors.append(f"{location}: `base_url` must not end with `/`")
    if value.endswith("/chat/completions") or value.endswith("/messages"):
        errors.append(
            f"{location}: `base_url` must be the API root, not a messages or completions URL"
        )
    try:
        parsed = urllib.parse.urlparse(value)
    except ValueError as error:
        errors.append(f"{location}: `base_url` is not a valid URL: {error}")
        return
    if parsed.scheme != "https" or not parsed.netloc:
        errors.append(f"{location}: `base_url` must be an absolute https URL")
    if parsed.query or parsed.fragment or parsed.params:
        errors.append(
            f"{location}: `base_url` must not contain a query, fragment, or parameters"
        )


def validate_catalog(catalog: dict) -> tuple[list[str], list[str]]:
    errors: list[str] = []
    warnings: list[str] = []
    providers = catalog.get("providers")
    if not isinstance(providers, list) or not providers:
        errors.append("`providers` must be a non-empty list")
        return errors, warnings

    icon_keys, icon_files = provider_icon_wiring()
    if not icon_keys:
        warnings.append(
            "could not parse provider icon keys from `crates/rin-frontend-gui/src/icons.rs`; "
            "skipped icon wiring checks"
        )

    seen_provider_ids: set[str] = set()
    provider_model_ids: dict[str, set[str]] = {}
    zero_context_windows = 0

    for index, provider in enumerate(providers):
        location = f"providers[{index}]"
        if not isinstance(provider, dict):
            errors.append(f"{location} must be an object")
            continue

        fields = set(provider)
        if fields != PROVIDER_FIELDS:
            details: list[str] = []
            missing = sorted(PROVIDER_FIELDS.difference(fields))
            extra = sorted(fields.difference(PROVIDER_FIELDS))
            if missing:
                details.append(f"missing {', '.join(missing)}")
            if extra:
                details.append(f"unknown {', '.join(extra)}")
            errors.append(f"{location} fields: {'; '.join(details)}")

        provider_id = string_field(provider.get("id"), "id", location, errors)
        if provider_id is not None:
            location = f"provider `{provider_id}`"
            if not ID_PATTERN.fullmatch(provider_id):
                errors.append(f"{location}: `id` must be lowercase kebab-case")
            if provider_id in seen_provider_ids:
                errors.append(f"{location}: duplicate provider id")
            seen_provider_ids.add(provider_id)

        string_field(provider.get("name"), "name", location, errors)

        protocol = provider.get("protocol")
        if not isinstance(protocol, str) or protocol not in PROTOCOLS:
            allowed = ", ".join(sorted(PROTOCOLS))
            errors.append(f"{location}: `protocol` must be one of {allowed}")

        base_url = string_field(provider.get("base_url"), "base_url", location, errors)
        if base_url is not None:
            validate_base_url(base_url, location, errors)

        env_name = provider.get("api_key_env")
        if not isinstance(env_name, str):
            errors.append(f"{location}: `api_key_env` must be a string")
        elif not env_name:
            warnings.append(
                f"{location}: `api_key_env` is empty; only saved keys can authenticate"
            )
        elif not ENV_PATTERN.fullmatch(env_name):
            errors.append(
                f"{location}: `api_key_env` must be an uppercase environment variable name"
            )

        icon = string_field(provider.get("icon"), "icon", location, errors)
        if icon is not None and icon_keys:
            if icon not in icon_keys:
                errors.append(
                    f"{location}: unknown icon `{icon}`; add it to "
                    "`crates/rin-frontend-gui/src/icons.rs::provider`"
                )
            else:
                icon_file = icon_keys[icon]
                if icon_file is None:
                    errors.append(
                        f"{location}: icon `{icon}` has no `provider_icon_set!` entry in "
                        "`crates/rin-frontend-gui/src/icons.rs`"
                    )
                elif icon_files and icon_file not in icon_files:
                    errors.append(
                        f"{location}: icon file `{icon_file}` is not listed in "
                        "`PROVIDER_FILES` in `crates/rin-frontend-gui/build.rs`"
                    )

        models = provider.get("models")
        model_ids: set[str] = set()
        if not isinstance(models, list) or not models:
            errors.append(f"{location}: `models` must be a non-empty list")
        else:
            for model_index, model in enumerate(models):
                model_location = f"{location} models[{model_index}]"
                if not isinstance(model, dict):
                    errors.append(f"{model_location} must be an object")
                    continue
                model_fields = set(model)
                if model_fields != MODEL_FIELDS:
                    details = []
                    missing = sorted(MODEL_FIELDS.difference(model_fields))
                    extra = sorted(model_fields.difference(MODEL_FIELDS))
                    if missing:
                        details.append(f"missing {', '.join(missing)}")
                    if extra:
                        details.append(f"unknown {', '.join(extra)}")
                    errors.append(f"{model_location} fields: {'; '.join(details)}")

                model_id = string_field(
                    model.get("id"),
                    "id",
                    model_location,
                    errors,
                )
                if model_id is not None:
                    model_location = f"{location} model `{model_id}`"
                    if any(character.isspace() for character in model_id):
                        errors.append(
                            f"{model_location}: `id` must not contain whitespace"
                        )
                    if model_id in model_ids:
                        errors.append(f"{model_location}: duplicate model id")
                    model_ids.add(model_id)

                string_field(model.get("name"), "name", model_location, errors)
                context = model.get("context_window")
                if (
                    isinstance(context, bool)
                    or not isinstance(context, int)
                    or context < 0
                ):
                    errors.append(
                        f"{model_location}: `context_window` must be a non-negative integer"
                    )
                elif context == 0:
                    zero_context_windows += 1

        if provider_id is not None:
            provider_model_ids[provider_id] = model_ids

    if DEFAULT_PROVIDER not in provider_model_ids:
        warnings.append(
            f"provider `{DEFAULT_PROVIDER}` is missing; the default selection falls back "
            "to the first catalog provider"
        )
    elif DEFAULT_MODEL not in provider_model_ids[DEFAULT_PROVIDER]:
        warnings.append(
            f"`{DEFAULT_MODEL}` is missing from provider `{DEFAULT_PROVIDER}`; update "
            "`default_selection` and `DEEPSEEK_MODEL` with the catalog if this is intentional"
        )
    if zero_context_windows:
        warnings.append(
            f"{zero_context_windows} seed model(s) use `context_window` 0 and fall back to "
            "`DEFAULT_CONTEXT_WINDOW` (1000000)"
        )
    return errors, warnings


def models_url(protocol: str, base_url: str) -> str:
    trimmed = base_url.rstrip("/")
    for suffix in ("/chat/completions", "/messages"):
        if trimmed.endswith(suffix):
            trimmed = trimmed[: -len(suffix)]
    if trimmed.endswith("/models"):
        return trimmed
    if protocol == "openai-compatible":
        return f"{trimmed}/models"
    if trimmed == "https://api.deepseek.com":
        return f"{trimmed}/models"
    root = trimmed[:-3] if trimmed.endswith("/v1") else trimmed
    return f"{root}/v1/models"


def listing_url(protocol: str, base_url: str) -> str:
    url = models_url(protocol, base_url)
    if protocol == "anthropic-compatible" and not url.startswith(
        "https://api.deepseek.com"
    ):
        return f"{url}?limit={MODEL_LIST_LIMIT}"
    return url


def first_text(row: dict, keys: tuple[str, ...]) -> str | None:
    for key in keys:
        value = row.get(key)
        if isinstance(value, str):
            text = value.strip()
            if text:
                return text
    return None


def positive_int(value: object) -> int:
    if isinstance(value, int) and not isinstance(value, bool) and value > 0:
        return value
    return 0


def row_capacity(row: dict) -> int:
    for key in (
        "contextWindow",
        "context_window",
        "context_length",
        "max_input_tokens",
        "inputTokenLimit",
    ):
        value = positive_int(row.get(key))
        if value:
            return value
    limit = row.get("limit")
    if isinstance(limit, dict):
        return positive_int(limit.get("context"))
    return 0


def append_model(
    models: dict[str, dict],
    raw_id: str,
    row: dict,
    *,
    gemini: bool,
) -> None:
    model_id = raw_id.strip()
    if gemini and model_id.startswith("models/"):
        model_id = model_id[len("models/") :]
    if not model_id or model_id in models:
        return
    name = first_text(row, ("display_name", "displayName"))
    if name is None and not gemini:
        name = first_text(row, ("name",))
    if name == model_id:
        name = None
    models[model_id] = {
        "id": model_id,
        "name": name,
        "context_window": row_capacity(row),
    }


def parse_models_response(text: str) -> list[dict]:
    value = json.loads(text)
    models: dict[str, dict] = {}
    if isinstance(value, list):
        for row in value:
            if isinstance(row, dict) and isinstance(row.get("id"), str):
                append_model(models, row["id"], row, gemini=False)
    elif isinstance(value, dict) and isinstance(value.get("data"), list):
        for row in value["data"]:
            if isinstance(row, dict) and isinstance(row.get("id"), str):
                append_model(models, row["id"], row, gemini=False)
    elif isinstance(value, dict) and isinstance(value.get("models"), list):
        for row in value["models"]:
            if not isinstance(row, dict):
                continue
            methods = row.get("supportedGenerationMethods")
            if isinstance(methods, list) and not any(
                method == "generateContent" for method in methods
            ):
                continue
            raw_name = row.get("name")
            if not isinstance(raw_name, str):
                continue
            append_model(models, raw_name, row, gemini=True)
    elif isinstance(value, dict) and isinstance(value.get("models"), dict):
        for key, row in value["models"].items():
            if not isinstance(row, dict):
                continue
            raw_id = key.strip()
            if not raw_id and isinstance(row.get("id"), str):
                raw_id = row["id"]
            append_model(models, raw_id, row, gemini=False)
    else:
        raise ValueError("model listing has no `data` or `models` list")
    return [models[model_id] for model_id in sorted(models)]


def probe_provider(provider: dict, timeout: float) -> dict:
    provider_id = provider["id"]
    env_name = provider["api_key_env"]
    key = os.environ.get(env_name, "").strip() if env_name else ""
    if not key:
        reason = f"{env_name} is not set" if env_name else "`api_key_env` is empty"
        return {"provider": provider_id, "status": "skipped", "reason": reason}

    url = listing_url(provider["protocol"], provider["base_url"])
    headers = {
        "Accept": "application/json",
        "User-Agent": "rin-update-model-provider",
    }
    if provider["protocol"] == "openai-compatible":
        headers["Authorization"] = f"Bearer {key}"
    else:
        headers["anthropic-version"] = ANTHROPIC_VERSION
        headers["x-api-key"] = key

    request = urllib.request.Request(url, headers=headers, method="GET")
    try:
        with urllib.request.urlopen(request, timeout=timeout) as response:
            payload = response.read(MAX_RESPONSE_BYTES + 1)
    except urllib.error.HTTPError as error:
        snippet = ""
        try:
            snippet = error.read(300).decode("utf-8", errors="replace").strip()
        except OSError:
            snippet = ""
        snippet = " ".join(snippet.split())
        if len(snippet) > 200:
            snippet = f"{snippet[:200]} (truncated)"
        reason = f"HTTP {error.code}"
        if snippet:
            reason = f"{reason}: {snippet}"
        return {
            "provider": provider_id,
            "status": "error",
            "url": url,
            "reason": reason,
        }
    except (urllib.error.URLError, TimeoutError, OSError, ValueError) as error:
        return {
            "provider": provider_id,
            "status": "error",
            "url": url,
            "reason": f"request failed: {error}",
        }

    if len(payload) > MAX_RESPONSE_BYTES:
        return {
            "provider": provider_id,
            "status": "error",
            "url": url,
            "reason": f"response exceeds {MAX_RESPONSE_BYTES} bytes",
        }
    try:
        listed = parse_models_response(payload.decode("utf-8"))
    except (UnicodeDecodeError, ValueError) as error:
        return {
            "provider": provider_id,
            "status": "error",
            "url": url,
            "reason": f"invalid model listing: {error}",
        }

    seed = {model["id"]: model for model in provider["models"]}
    listed_by_id = {model["id"]: model for model in listed}
    endpoint_only = [
        listed_by_id[model_id]
        for model_id in sorted(listed_by_id.keys().difference(seed.keys()))
    ]
    catalog_only = sorted(seed.keys().difference(listed_by_id.keys()))
    changes: list[dict] = []
    for model_id in sorted(seed.keys() & listed_by_id.keys()):
        seed_model = seed[model_id]
        listed_model = listed_by_id[model_id]
        if (
            listed_model["context_window"]
            and listed_model["context_window"] != seed_model["context_window"]
        ):
            changes.append(
                {
                    "id": model_id,
                    "field": "context_window",
                    "catalog": seed_model["context_window"],
                    "endpoint": listed_model["context_window"],
                }
            )
        if listed_model["name"] and listed_model["name"] != seed_model["name"]:
            changes.append(
                {
                    "id": model_id,
                    "field": "name",
                    "catalog": seed_model["name"],
                    "endpoint": listed_model["name"],
                }
            )
    return {
        "provider": provider_id,
        "status": "ok",
        "url": url,
        "endpoint_count": len(listed_by_id),
        "endpoint_only": endpoint_only,
        "catalog_only": catalog_only,
        "changes": changes,
    }


def print_fetch_result(result: dict) -> None:
    provider = result["provider"]
    status = result["status"]
    if status == "skipped":
        print(f"{provider}: skipped ({result['reason']})", file=sys.stderr)
        return
    if status == "error":
        print(f"{provider}: error ({result['reason']})", file=sys.stderr)
        return

    print(f"{provider}: {result['endpoint_count']} models from {result['url']}")
    if result["endpoint_only"]:
        print("  endpoint only:")
        for model in result["endpoint_only"]:
            name = ""
            if model["name"] and model["name"] != model["id"]:
                name = f", {model['name']}"
            context = ""
            if model["context_window"]:
                context = f", context {model['context_window']}"
            print(f"    {model['id']}{name}{context}")
    if result["catalog_only"]:
        print(f"  catalog only: {', '.join(result['catalog_only'])}")
    for change in result["changes"]:
        print(
            f"  changed: {change['id']} {change['field']} "
            f"{change['catalog']} -> {change['endpoint']}"
        )
    if (
        not result["endpoint_only"]
        and not result["catalog_only"]
        and not result["changes"]
    ):
        print("  matches catalog")


def command_check(args: argparse.Namespace) -> int:
    catalog = load_catalog(args.catalog)
    errors, warnings = validate_catalog(catalog)
    for warning in warnings:
        print(f"warning: {warning}", file=sys.stderr)
    for error in errors:
        print(f"error: {error}", file=sys.stderr)
    if errors:
        return 1
    providers = catalog["providers"]
    model_count = sum(len(provider["models"]) for provider in providers)
    print(f"catalog OK: {len(providers)} providers, {model_count} seed models")
    return 0


def command_fetch(args: argparse.Namespace) -> int:
    if args.timeout <= 0:
        print("error: `--timeout` must be positive", file=sys.stderr)
        return 2
    catalog = load_catalog(args.catalog)
    errors, _ = validate_catalog(catalog)
    if errors:
        for error in errors:
            print(f"error: {error}", file=sys.stderr)
        return 1

    providers = catalog["providers"]
    if args.providers:
        requested = set(args.providers)
        known = {provider["id"] for provider in providers}
        unknown = sorted(requested.difference(known))
        if unknown:
            print(
                f"error: unknown provider id(s): {', '.join(unknown)}",
                file=sys.stderr,
            )
            return 2
        selected = [
            provider for provider in providers if provider["id"] in requested
        ]
    else:
        selected = providers

    results = [
        probe_provider(provider, args.timeout) for provider in selected
    ]
    if args.json:
        print(json.dumps(results, indent=2, ensure_ascii=False))
    else:
        for result in results:
            print_fetch_result(result)
        checked = sum(1 for result in results if result["status"] == "ok")
        skipped = sum(1 for result in results if result["status"] == "skipped")
        failed = sum(1 for result in results if result["status"] == "error")
        print(f"probed {checked} provider(s), skipped {skipped}, failed {failed}")
    return 1 if any(result["status"] == "error" for result in results) else 0


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description=__doc__)
    common = argparse.ArgumentParser(add_help=False)
    common.add_argument(
        "--catalog",
        type=Path,
        default=DEFAULT_CATALOG,
        help="path to models.catalog.json",
    )
    subparsers = parser.add_subparsers(dest="command", required=True)

    check = subparsers.add_parser(
        "check",
        parents=[common],
        help="validate the catalog and icon wiring",
    )
    check.set_defaults(handler=command_check)

    fetch = subparsers.add_parser(
        "fetch",
        parents=[common],
        help="probe provider model listings and compare with the catalog",
    )
    fetch.add_argument(
        "--provider",
        dest="providers",
        action="append",
        default=[],
        metavar="ID",
        help="limit probing to this provider id; repeatable",
    )
    fetch.add_argument(
        "--timeout",
        type=float,
        default=FETCH_TIMEOUT,
        help="request timeout in seconds",
    )
    fetch.add_argument(
        "--json",
        action="store_true",
        help="print results as JSON",
    )
    fetch.set_defaults(handler=command_fetch)
    return parser


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    try:
        return args.handler(args)
    except ValueError as error:
        print(f"error: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
