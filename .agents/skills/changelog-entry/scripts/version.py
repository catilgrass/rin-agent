"""Version interface for the changelog skill.

`scripts/changelog.py` reads and writes the project version only through this
module. The version lives in the `[workspace.package]` table of the root
`Cargo.toml`, which every workspace member inherits.
"""

from __future__ import annotations

import re
from pathlib import Path

from errors import ChangelogError

_VERSION_LINE = re.compile(r'^(\s*version\s*=\s*")([^"]*)(")')
_RELEASE_DOWNLOAD = re.compile(r"(/releases/download/)v[^/\s)]+/")

# Files `set_version` rewrites, relative to the repository root. The dirty check
# refuses a rewrite when one of these has uncommitted changes unless
# `--allow-dirty` is passed.
VERSION_FILES: tuple[str, ...] = ("Cargo.toml",)

# Files `archive` rewrites besides the changelog, relative to the repository
# root, so their dirty state is checked the same way.
README = "README.md"
ARCHIVE_LINK_FILES: tuple[str, ...] = (README,)


def link_readme(root: Path, version: str) -> bool:
    """Retarget the release download links in the README heading to ``version``.

    Returns whether the README changed.
    """
    path = root / README
    try:
        text = path.read_bytes().decode("utf-8")
    except (OSError, UnicodeDecodeError):
        return False
    lines = text.splitlines(keepends=True)
    for index, line in enumerate(lines):
        if not line.startswith("# "):
            continue
        updated = _RELEASE_DOWNLOAD.sub(rf"\g<1>v{version}/", line)
        if updated == line:
            return False
        lines[index] = updated
        try:
            path.write_bytes("".join(lines).encode("utf-8"))
        except OSError as error:
            raise ChangelogError(f"writing {path}: {error}") from error
        return True
    return False



def get_version(root: Path) -> str | None:
    """Return the project version as a string, or None when there is none."""
    path = root / "Cargo.toml"
    try:
        text = path.read_bytes().decode("utf-8")
    except (OSError, UnicodeDecodeError):
        return None
    in_package = False
    for line in text.splitlines():
        stripped = line.strip()
        if stripped.startswith("[") and stripped.endswith("]"):
            in_package = stripped == "[workspace.package]"
            continue
        if in_package:
            match = _VERSION_LINE.match(line)
            if match:
                return match.group(2)
    return None


def set_version(root: Path, version: str) -> None:
    """Write `version` into the project's version source."""
    path = root / "Cargo.toml"
    try:
        text = path.read_bytes().decode("utf-8")
    except (OSError, UnicodeDecodeError) as error:
        raise ChangelogError(f"reading {path}: {error}") from error
    lines = text.splitlines(keepends=True)
    in_package = False
    for index, line in enumerate(lines):
        stripped = line.strip()
        if stripped.startswith("[") and stripped.endswith("]"):
            in_package = stripped == "[workspace.package]"
            continue
        if in_package:
            match = _VERSION_LINE.match(line)
            if match:
                lines[index] = line[: match.start(2)] + version + line[match.end(2) :]
                try:
                    path.write_bytes("".join(lines).encode("utf-8"))
                except OSError as error:
                    raise ChangelogError(f"writing {path}: {error}") from error
                return
    raise ChangelogError(f"{path}: no version in [workspace.package]")
