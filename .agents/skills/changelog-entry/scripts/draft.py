"""Shared draft front matter and body parsing for the changelog backends."""

from __future__ import annotations

from pathlib import Path

from errors import ChangelogError
from util import rust_lines


def validate_scope(scope: str) -> None:
    if not scope or any(character in "[]`" or character.isspace() for character in scope):
        raise ChangelogError(
            f"`{scope}` is not a scope: a scope is one word without brackets, backticks or spaces"
        )


def draft_error(path: Path, detail: str) -> ChangelogError:
    return ChangelogError(f"{path}: {detail}")


def find_closing_quote(text: str, quote: str) -> int | None:
    index = 1
    while index < len(text):
        character = text[index]
        if quote == '"' and character == "\\":
            index += 2
            continue
        if character == quote:
            if quote == "'" and index + 1 < len(text) and text[index + 1] == "'":
                index += 2
                continue
            return index
        index += 1
    return None


def unescape_double_quoted(raw: str) -> str:
    escapes = {
        "n": "\n",
        "t": "\t",
        "r": "\r",
        '"': '"',
        "\\": "\\",
        "/": "/",
        "0": "\0",
    }
    out: list[str] = []
    index = 0
    while index < len(raw):
        character = raw[index]
        if character == "\\" and index + 1 < len(raw):
            out.append(escapes.get(raw[index + 1], raw[index + 1]))
            index += 2
        else:
            out.append(character)
            index += 1
    return "".join(out)


def strip_inline_comment(text: str) -> str:
    index = 0
    while index < len(text):
        if text[index] == "#" and (index == 0 or text[index - 1].isspace()):
            return text[:index].rstrip()
        index += 1
    return text.rstrip()


def parse_yaml_scalar(text: str) -> str:
    text = text.strip()
    if not text:
        return ""
    quote = text[0]
    if quote in ('"', "'"):
        end = find_closing_quote(text, quote)
        if end is None:
            raise ValueError("unterminated quoted scalar")
        raw = text[1:end]
        if quote == '"':
            return unescape_double_quoted(raw)
        return raw.replace("''", "'")
    return strip_inline_comment(text)


def parse_string_parts(parts: list[str]) -> str:
    if not parts:
        return ""
    first = parts[0].strip()
    rest = [part.strip() for part in parts[1:] if part.strip()]
    pieces = [first, *rest]
    return " ".join(parse_yaml_scalar(piece) for piece in pieces if piece != "").strip()


def split_flow_list(inner: str) -> list[str]:
    items: list[str] = []
    current: list[str] = []
    quote: str | None = None
    index = 0
    while index < len(inner):
        character = inner[index]
        if quote is not None:
            current.append(character)
            if quote == '"' and character == "\\" and index + 1 < len(inner):
                current.append(inner[index + 1])
                index += 2
                continue
            if character == quote:
                if quote == "'" and index + 1 < len(inner) and inner[index + 1] == "'":
                    current.append(inner[index + 1])
                    index += 2
                    continue
                quote = None
            index += 1
            continue
        if character in ('"', "'"):
            quote = character
            current.append(character)
        elif character == ",":
            items.append("".join(current).strip())
            current = []
        else:
            current.append(character)
        index += 1
    tail = "".join(current).strip()
    if tail:
        items.append(tail)
    return items


def parse_scope_parts(parts: list[str]) -> list[str]:
    if not parts:
        return []
    first = parts[0].strip()
    rest = [part.strip() for part in parts[1:] if part.strip()]
    if first == "" and rest and all(part.startswith("-") for part in rest):
        return [parse_yaml_scalar(part[1:].strip()) for part in rest]
    if first.startswith("["):
        joined = " ".join([first, *rest]).strip()
        if not joined.endswith("]"):
            raise ValueError("scope list has no closing bracket")
        inner = joined[1:-1].strip()
        if not inner:
            return []
        return [parse_yaml_scalar(item) for item in split_flow_list(inner)]
    combined = parse_string_parts(parts)
    if combined.strip().lower() in ("", "null", "~"):
        return []
    return [combined]


def read_body(path: Path, body_lines: list[str], enabled: bool) -> list[str]:
    if not enabled:
        if any(line.strip() for line in body_lines):
            raise draft_error(
                path,
                "this style has no entry details; write the change as one short `summary` line",
            )
        return []
    body_trimmed = "\n".join(body_lines).strip()
    return [line.rstrip() for line in rust_lines(body_trimmed)]


def read_fields(path: Path, known: set[str]) -> tuple[dict[str, list[str]], list[str]]:
    """Read a draft file into its raw front-matter fields and body lines."""
    try:
        text = path.read_bytes().decode("utf-8")
    except FileNotFoundError as error:
        raise ChangelogError(f"reading the draft: {path}: {error}") from error
    except (OSError, UnicodeDecodeError) as error:
        raise ChangelogError(f"reading the draft: {path}: {error}") from error
    if text.startswith("\ufeff"):
        text = text[1:]

    lines = rust_lines(text)
    if not lines or lines[0].strip() != "---":
        raise draft_error(path, "the draft must start with a `---` front matter line")

    front_lines: list[str] = []
    body_lines: list[str] = []
    in_front = True
    for line in lines[1:]:
        if in_front:
            if line.strip() == "---":
                in_front = False
                continue
            front_lines.append(line)
        else:
            body_lines.append(line)
    if in_front:
        raise draft_error(path, "the draft's front matter is not closed by a `---` line")

    entries: list[tuple[str, list[str]]] = []
    current: int | None = None
    for original in front_lines:
        line = original.rstrip()
        stripped = line.strip()
        if not stripped or stripped.startswith("#"):
            continue
        if line[:1].isspace() and current is not None:
            entries[current][1].append(stripped)
            continue
        if ":" not in stripped:
            raise draft_error(path, f"could not parse YAML near `{stripped}`")
        key, value = stripped.split(":", 1)
        key = key.strip()
        if not key or any(character.isspace() for character in key):
            raise draft_error(path, f"could not parse YAML near `{stripped}`")
        entries.append((key, [value.strip()]))
        current = len(entries) - 1

    values: dict[str, list[str]] = {}
    for key, parts in entries:
        if key not in known:
            raise draft_error(path, f"unknown field `{key}`")
        if key in values:
            raise draft_error(path, f"duplicate field `{key}`")
        values[key] = parts
    return values, body_lines
