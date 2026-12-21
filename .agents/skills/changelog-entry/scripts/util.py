"""Text and file helpers shared by the changelog editor modules."""

from __future__ import annotations

from pathlib import Path

from errors import ChangelogError


def rust_lines(text: str) -> list[str]:
    """Split text the way Rust's `str::lines` does."""
    if not text:
        return []
    parts = text.split("\n")
    if text.endswith("\n"):
        parts.pop()
    lines: list[str] = []
    for index, part in enumerate(parts):
        unterminated_last = index == len(parts) - 1 and not text.endswith("\n")
        if not unterminated_last and part.endswith("\r"):
            part = part[:-1]
        lines.append(part)
    return lines


def paragraphs(body: list[str]) -> list[str]:
    result: list[str] = []
    current: list[str] = []
    for line in body:
        if not line.strip():
            if current:
                result.append("\n".join(current))
                current = []
        else:
            current.append(line)
    if current:
        result.append("\n".join(current))
    return result


def read_file(path: Path, *, missing_ok: bool) -> str:
    try:
        return path.read_bytes().decode("utf-8")
    except FileNotFoundError as error:
        if missing_ok:
            return ""
        raise ChangelogError(f"reading a file: {path}: {error}") from error
    except (OSError, UnicodeDecodeError) as error:
        raise ChangelogError(f"reading a file: {path}: {error}") from error


def write_file(path: Path, text: str) -> None:
    try:
        path.write_bytes(text.encode("utf-8"))
    except OSError as error:
        raise ChangelogError(f"writing {path}: {error}") from error
