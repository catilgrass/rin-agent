"""Merge and rebase conflict marker resolution for the changelog details."""

from __future__ import annotations

from dataclasses import dataclass

from errors import ChangelogError
from util import rust_lines


@dataclass
class Resolved:
    text: str
    conflicts: int


def is_marker(line: str, prefix: str) -> bool:
    if not line.startswith(prefix):
        return False
    rest = line[len(prefix) :]
    return rest == "" or rest.startswith(" ")


def is_separator(line: str) -> bool:
    return line.rstrip() == "======="


def resolve_conflicts(text: str) -> Resolved:
    output: list[str] = []
    ours: list[str] = []
    theirs: list[str] = []
    state = "text"
    conflicts = 0

    for index, original in enumerate(rust_lines(text)):
        number = index + 1
        line = original[:-1] if original.endswith("\r") else original

        if state == "text":
            if is_marker(line, "<<<<<<<"):
                state = "ours"
                ours = []
                theirs = []
                conflicts += 1
            elif is_separator(line) or is_marker(line, "|||||||") or is_marker(line, ">>>>>>>"):
                raise ChangelogError(f"unexpected conflict marker on line {number}")
            else:
                output.append(line)
        elif state == "ours":
            if is_marker(line, "|||||||"):
                state = "base"
            elif is_separator(line):
                state = "theirs"
            elif is_marker(line, "<<<<<<<") or is_marker(line, ">>>>>>>"):
                raise ChangelogError(f"malformed conflict around line {number}")
            else:
                ours.append(line)
        elif state == "base":
            if is_separator(line):
                state = "theirs"
            elif is_marker(line, "<<<<<<<") or is_marker(line, "|||||||") or is_marker(line, ">>>>>>>"):
                raise ChangelogError(f"malformed conflict around line {number}")
        else:
            if is_marker(line, ">>>>>>>"):
                output.extend(ours)
                output.extend(theirs)
                state = "text"
            elif is_marker(line, "<<<<<<<") or is_marker(line, "|||||||") or is_separator(line):
                raise ChangelogError(f"malformed conflict around line {number}")
            else:
                theirs.append(line)

    if state != "text":
        raise ChangelogError("unterminated merge conflict")

    trailing_newline = text.endswith("\n")
    resolved = "\n".join(output)
    if trailing_newline:
        resolved += "\n"
    return Resolved(text=resolved, conflicts=conflicts)
