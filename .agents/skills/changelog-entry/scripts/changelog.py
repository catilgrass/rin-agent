#!/usr/bin/env python3
"""Changelog editor frontend for the changelog-entry agent skill.

It owns the command line, git checks, version hook calls and atomic file
replacement, and delegates the changelog format to the single installed backend
module beside this script: `cl-default.py` or `cl-kac.py`. This file and the
other fixed modules are overwritten on update; project-specific edits belong in
`config.py` and `version.py`.
"""

from __future__ import annotations

import importlib.util
import os
import shlex
import subprocess
import sys
import types
from dataclasses import dataclass
from datetime import datetime, timezone
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import config as skill_config  # noqa: E402
import version as version_hook  # noqa: E402
from conflict import resolve_conflicts  # noqa: E402
from errors import ChangelogError, NotRepositoryError  # noqa: E402
from util import read_file, rust_lines, write_file  # noqa: E402

DRAFT = skill_config.DRAFT

EC_NOTHING_NAMED = 1
EC_UNKNOWN_COMMAND = 2
EC_NO_VERSION = 10


def load_backend() -> types.ModuleType:
    scripts = Path(__file__).resolve().parent
    candidates = sorted(scripts.glob("cl-*.py"))
    if not candidates:
        raise ChangelogError(
            f"no changelog backend found in {scripts}: keep one `cl-*.py` backend file"
        )
    if len(candidates) > 1:
        names = ", ".join(path.name for path in candidates)
        raise ChangelogError(
            f"multiple changelog backends in {scripts} ({names}); "
            "keep only the one backend style this project uses"
        )
    path = candidates[0]
    module_name = "changelog_" + path.stem.replace("-", "_")
    spec = importlib.util.spec_from_file_location(module_name, path)
    if spec is None or spec.loader is None:
        raise ChangelogError(f"could not load the changelog backend {path}")
    module = importlib.util.module_from_spec(spec)
    sys.modules[module_name] = module
    spec.loader.exec_module(module)
    return module


def run_git(args: list[str]) -> subprocess.CompletedProcess[bytes]:
    raw = os.environ.get("GIT") or "git"
    words = shlex.split(raw)
    program = words[0] if words else "git"
    command = [program, *words[1:], *args]
    try:
        return subprocess.run(
            command, stdout=subprocess.PIPE, stderr=subprocess.PIPE, check=False
        )
    except OSError as error:
        raise ChangelogError(f"{program} could not be started: {error}") from error


@dataclass(frozen=True)
class Workspace:
    root: Path

    @classmethod
    def discover(cls) -> "Workspace":
        result = run_git(["-C", str(Path.cwd()), "rev-parse", "--show-toplevel"])
        if result.returncode != 0:
            raise NotRepositoryError("not inside a git repository")
        root = result.stdout.decode("utf-8", "replace").strip()
        if not root:
            raise NotRepositoryError("not inside a git repository")
        return cls(Path(root))

    def path(self, relative: str) -> Path:
        return self.root / relative


def porcelain(root: Path) -> str:
    result = run_git(["-C", str(root), "status", "--porcelain"])
    if result.returncode != 0:
        raise ChangelogError(f"git failed with exit code {result.returncode}")
    return result.stdout.decode("utf-8", "replace")


def named_paths(line: str) -> list[str]:
    if len(line) < 3:
        return []
    rest = line[3:].strip()
    return [part.strip().strip('"') for part in rest.split(" -> ")]


def changed_lines(porcelain_text: str, paths: list[str]) -> list[str]:
    return [
        line
        for line in rust_lines(porcelain_text)
        if any(path in paths for path in named_paths(line))
    ]


def ensure_unmodified(
    workspace: Workspace, allow_dirty: bool, rewritten: list[str]
) -> None:
    if allow_dirty:
        return
    changed = changed_lines(porcelain(workspace.root), rewritten)
    if changed:
        detail = "\n".join(changed)
        raise ChangelogError(
            "a file this run rewrites has changes in it:\n"
            f"{detail}\n"
            "commit or stash them, or pass --allow-dirty"
        )


def replace_atomically(
    target: Path,
    backup: Path,
    rewrite: Path,
    original: str,
    rewritten: str,
) -> None:
    if original == rewritten:
        return
    try:
        target.parent.mkdir(parents=True, exist_ok=True)
    except OSError as error:
        raise ChangelogError(f"creating the directory for {target}: {error}") from error
    try:
        backup.write_bytes(original.encode("utf-8"))
    except OSError as error:
        raise ChangelogError(f"writing the backup: {backup}: {error}") from error
    try:
        rewrite.write_bytes(rewritten.encode("utf-8"))
    except OSError as error:
        raise ChangelogError(f"writing the rewrite: {rewrite}: {error}") from error
    try:
        rewrite.replace(target)
    except OSError as error:
        raise ChangelogError(
            f"replacing the file: {rewrite} -> {target}: {error}"
        ) from error


def write_document(
    workspace: Workspace,
    backend: types.ModuleType,
    original: str,
    document: object,
) -> None:
    source_path = workspace.path(backend.SOURCE)
    source_text = document.render()
    if backend.VIEW is None:
        replace_atomically(
            source_path,
            workspace.path(backend.SOURCE_BACKUP),
            workspace.path(backend.SOURCE_REWRITE),
            original,
            source_text,
        )
        return

    view_text = backend.render_view(document, backend.SOURCE)
    view_path = workspace.path(backend.VIEW)
    view_original = read_file(view_path, missing_ok=True)

    replace_atomically(
        source_path,
        workspace.path(backend.SOURCE_BACKUP),
        workspace.path(backend.SOURCE_REWRITE),
        original,
        source_text,
    )

    try:
        replace_atomically(
            view_path,
            workspace.path(backend.VIEW_BACKUP),
            workspace.path(backend.VIEW_REWRITE),
            view_original,
            view_text,
        )
    except ChangelogError as error:
        try:
            write_file(source_path, original)
        except ChangelogError as restore:
            print(
                f"the summary could not be written ({error}) and the source could not "
                f"be put back: {restore}",
                file=sys.stderr,
            )
        raise


def validate_version(value: str) -> None:
    def refuse(reason: str) -> None:
        raise ChangelogError(f"`{value}` is not a version: {reason}")

    if not value:
        refuse("it is empty")

    if any(character.isspace() or character in "\"'\\" for character in value):
        refuse("it has whitespace, a quote or a backslash")

    core = value
    suffix: str | None = None
    for index, character in enumerate(value):
        if character in "-+":
            core = value[:index]
            suffix = value[index + 1 :]
            break

    parts = core.split(".")
    if len(parts) != 3:
        refuse("it is not MAJOR.MINOR.PATCH")

    for part in parts:
        if not part or not all("0" <= character <= "9" for character in part):
            refuse("a component is not a number")
        if len(part) > 1 and part.startswith("0"):
            refuse("a component has a leading zero")

    if suffix is not None:
        if not suffix:
            refuse("it has a separator but no suffix")
        if not all(
            character.isascii() and (character.isalnum() or character in ".-+")
            for character in suffix
        ):
            refuse("its suffix has a character a version cannot carry")


def current_version(workspace: Workspace) -> str | None:
    try:
        value = version_hook.get_version(workspace.root)
    except ChangelogError:
        raise
    except Exception as error:  # noqa: BLE001
        raise ChangelogError(f"reading the project version: {error}") from error
    if value is None:
        return None
    text = str(value).strip()
    return text or None


def reject_args(command: str, words: list[str]) -> None:
    if words:
        raise ChangelogError(
            f"{command} does not take {' '.join(words)}; see `changelog.py --help`"
        )


def command_get_version() -> int:
    try:
        workspace = Workspace.discover()
    except NotRepositoryError:
        return EC_NO_VERSION
    value = current_version(workspace)
    if value is None:
        return EC_NO_VERSION
    print(value)
    return 0


def command_set_version(
    workspace: Workspace, args: list[str], allow_dirty: bool
) -> int:
    if len(args) > 1:
        raise ChangelogError(
            f"set-version does not take {' '.join(args[1:])}; see `changelog.py --help`"
        )
    if not args:
        raise ChangelogError(
            "set-version needs a version: `changelog.py set-version <VERSION>`"
        )
    value = args[0]
    validate_version(value)
    version_files = list(getattr(version_hook, "VERSION_FILES", ()))
    ensure_unmodified(workspace, allow_dirty, version_files)
    try:
        version_hook.set_version(workspace.root, value)
    except ChangelogError:
        raise
    except Exception as error:  # noqa: BLE001
        raise ChangelogError(f"setting the project version: {error}") from error
    print(f"version = {value}", file=sys.stderr)
    return 0


def command_write_reset(workspace: Workspace, backend: types.ModuleType) -> int:
    draft = workspace.path(DRAFT)
    write_file(draft, backend.draft_template())
    print(f"reset {draft}", file=sys.stderr)
    return 0


def command_write(
    workspace: Workspace, allow_dirty: bool, backend: types.ModuleType
) -> int:
    draft_path = workspace.path(DRAFT)
    if not draft_path.is_file():
        print(f"no draft at {draft_path}; nothing to write", file=sys.stderr)
        return 0

    category, entry = backend.read_draft(draft_path)
    summary = entry.summary
    version = current_version(workspace) if backend.WRITE_NEEDS_VERSION else None
    if backend.WRITE_NEEDS_VERSION and version is None:
        raise ChangelogError(
            f"{workspace.path(backend.SOURCE)}: the project states no version; "
            "wire scripts/version.py or set one first"
        )

    ensure_unmodified(workspace, allow_dirty, list(backend.REWRITTEN_FILES))

    original = read_file(workspace.path(backend.SOURCE), missing_ok=True)
    document = backend.parse(original)
    location = document.add_entry(version, category, entry)
    write_document(workspace, backend, original, document)

    try:
        draft_path.unlink()
    except OSError as error:
        raise ChangelogError(
            f"removing the draft the changelog was written from: {draft_path}: {error}"
        ) from error

    print(f"wrote `{summary}` into {location}", file=sys.stderr)
    return 0


def command_render_summary(workspace: Workspace, backend: types.ModuleType) -> int:
    source_path = workspace.path(backend.SOURCE)
    if not source_path.is_file():
        raise ChangelogError(
            f"{source_path}: {backend.SOURCE_MISSING}; "
            "restore the file before rendering the summary"
        )
    source_text = read_file(source_path, missing_ok=False)
    document = backend.parse(source_text)
    if backend.VIEW is None:
        document.normalize()
        target_path = source_path
        target_original = source_text
        target_backup = backend.SOURCE_BACKUP
        target_rewrite = backend.SOURCE_REWRITE
        target_text = document.render()
        rendered_message = f"rendered {target_path}"
    else:
        target_path = workspace.path(backend.VIEW)
        target_original = read_file(target_path, missing_ok=True)
        target_backup = backend.VIEW_BACKUP
        target_rewrite = backend.VIEW_REWRITE
        target_text = backend.render_view(document, backend.SOURCE)
        rendered_message = f"rendered {target_path} from {backend.SOURCE}"
    changed = target_original != target_text
    replace_atomically(
        target_path,
        workspace.path(target_backup),
        workspace.path(target_rewrite),
        target_original,
        target_text,
    )
    if changed:
        print(rendered_message, file=sys.stderr)
    else:
        print(f"{target_path} is already up to date", file=sys.stderr)
    return 0


def command_archive(
    workspace: Workspace, allow_dirty: bool, backend: types.ModuleType
) -> int:
    rewritten = list(backend.REWRITTEN_FILES) + list(
        getattr(version_hook, "ARCHIVE_LINK_FILES", ())
    )
    ensure_unmodified(workspace, allow_dirty, rewritten)
    date = datetime.now(timezone.utc).strftime("%Y-%m-%d")
    original = read_file(workspace.path(backend.SOURCE), missing_ok=True)
    document = backend.parse(original)
    version = current_version(workspace) if backend.ARCHIVE_NEEDS_VERSION else None
    if backend.ARCHIVE_NEEDS_VERSION and version is None:
        raise ChangelogError(
            f"{workspace.path(backend.SOURCE)}: the project states no version; "
            "wire scripts/version.py or set one first"
        )
    archived = document.archive_newest(date, version)
    write_document(workspace, backend, original, document)
    print(f"archived {archived} ({date})", file=sys.stderr)
    link_links = getattr(version_hook, "link_release_links", None) or getattr(
        version_hook, "link_readme", None
    )
    if link_links is not None and link_links(workspace.root, archived):
        print(f"linked release download links to v{archived}", file=sys.stderr)
    return 0


def command_solve_conflict(workspace: Workspace, backend: types.ModuleType) -> int:
    source_path = workspace.path(backend.SOURCE)
    if not source_path.is_file():
        raise ChangelogError(
            f"{source_path}: {backend.SOURCE_MISSING}; "
            "restore the file before rendering the summary"
        )
    original = read_file(source_path, missing_ok=False)
    try:
        resolved = resolve_conflicts(original)
    except ChangelogError as error:
        raise ChangelogError(
            f"{source_path}: unresolved merge conflict: {error}"
        ) from error

    document = backend.parse(resolved.text)
    document.normalize()
    source_text = document.render()
    view_text = None
    view_original = None
    if backend.VIEW is not None:
        view_text = backend.render_view(document, backend.SOURCE)
        view_original = read_file(workspace.path(backend.VIEW), missing_ok=True)

    write_document(workspace, backend, original, document)

    if resolved.conflicts > 0:
        plural = "" if resolved.conflicts == 1 else "s"
        print(
            f"resolved {resolved.conflicts} conflict{plural} in {backend.SOURCE}",
            file=sys.stderr,
        )
    elif original != source_text:
        print(f"reformatted {backend.SOURCE}", file=sys.stderr)

    if backend.VIEW is not None and view_original != view_text:
        print(f"rendered {backend.VIEW} from {backend.SOURCE}", file=sys.stderr)

    if (
        resolved.conflicts == 0
        and original == source_text
        and (backend.VIEW is None or view_original == view_text)
    ):
        print(f"nothing to solve in {backend.SOURCE}", file=sys.stderr)

    return 0


def main(argv: list[str]) -> int:
    allow_dirty = False
    words: list[str] = []
    for word in argv:
        if word == "--allow-dirty":
            allow_dirty = True
        else:
            words.append(word)

    try:
        backend = load_backend()
    except ChangelogError as error:
        print(str(error), file=sys.stderr)
        return 1

    if not words:
        print(backend.help_text().rstrip("\n"))
        return EC_NOTHING_NAMED

    command = words[0]
    rest = words[1:]

    if command in ("-h", "--help", "help"):
        print(backend.help_text().rstrip("\n"))
        return 0

    known = {
        "set-version",
        "get-version",
        "write-reset",
        "write",
        "render-summary",
        "solve-conflict",
        "archive",
    }
    if command not in known:
        print(f"no such command: {' '.join(words)}")
        return EC_UNKNOWN_COMMAND

    try:
        if command == "get-version":
            reject_args(command, rest)
            return command_get_version()
        if command == "set-version":
            return command_set_version(Workspace.discover(), rest, allow_dirty)
        if command == "write-reset":
            reject_args(command, rest)
            return command_write_reset(Workspace.discover(), backend)
        if command == "write":
            reject_args(command, rest)
            return command_write(Workspace.discover(), allow_dirty, backend)
        if command == "render-summary":
            reject_args(command, rest)
            return command_render_summary(Workspace.discover(), backend)
        if command == "solve-conflict":
            reject_args(command, rest)
            return command_solve_conflict(Workspace.discover(), backend)
        reject_args(command, rest)
        return command_archive(Workspace.discover(), allow_dirty, backend)
    except ChangelogError as error:
        print(str(error), file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
