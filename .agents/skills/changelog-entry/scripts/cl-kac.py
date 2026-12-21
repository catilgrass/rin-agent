"""Keep a Changelog backend for the changelog-entry skill.

It keeps one changelog file in Keep a Changelog format: a title and intro, a
`## [Unreleased]` section, dated `## [version] - YYYY-MM-DD` sections, the six
Keep a Changelog categories in order, and one bullet per change.
"""

from __future__ import annotations

from dataclasses import dataclass, field
from pathlib import Path

import config as skill_config
from draft import draft_error, parse_string_parts, read_body, read_fields
from errors import ChangelogError
from util import rust_lines

SOURCE = skill_config.CHANGELOG
SOURCE_BACKUP = skill_config.BACKUP
SOURCE_REWRITE = skill_config.REWRITE
SOURCE_MISSING = "the changelog is missing"
VIEW = None
VIEW_BACKUP = None
VIEW_REWRITE = None
REWRITTEN_FILES = (skill_config.CHANGELOG,)
WRITE_NEEDS_VERSION = False
ARCHIVE_NEEDS_VERSION = True
DETAILS = False

CATEGORIES = ("added", "changed", "deprecated", "removed", "fixed", "security")
CATEGORY_HEADINGS = {
    "added": "Added",
    "changed": "Changed",
    "deprecated": "Deprecated",
    "removed": "Removed",
    "fixed": "Fixed",
    "security": "Security",
}

DRAFT_TEMPLATE = (
    "---\n"
    "# What changed, in one short line; this style has no entry details.\n"
    'summary: ""\n'
    "# added | changed | deprecated | removed | fixed | security\n"
    "category: added\n"
    "---\n"
    "\n"
)

DEFAULT_HEADER = (
    "# Changelog\n"
    "\n"
    "All notable changes to this project will be documented in this file.\n"
)


def help_text() -> str:
    return f"""Record what changed in Keep a Changelog format, and seal a version when it is released.
USAGE: changelog.py <COMMAND> [ARGS...]

COMMANDS:
   set-version <VERSION>  Set the project version through scripts/version.py
   get-version            Print the project version; exit 10 when it is absent
   write-reset            Reset the draft at {skill_config.DRAFT}
   write                  Merge the draft into {skill_config.CHANGELOG}
   render-summary         Re-render {skill_config.CHANGELOG} from its entries
   solve-conflict         Repair merge or rebase conflict markers in {skill_config.CHANGELOG} and re-typeset it
   archive                Date the Unreleased section as the project version in {skill_config.CHANGELOG}

GLOBAL FLAGS:
   --allow-dirty          Go on where a file a command rewrites has changes
   -h, --help             Show this help
"""


@dataclass(frozen=True)
class Category:
    key: str

    @classmethod
    def from_heading(cls, text: str) -> "Category | None":
        lowered = text.strip().lower()
        for key in CATEGORIES:
            if key == lowered:
                return cls(key)
        return None

    @classmethod
    def from_draft(cls, text: str) -> "Category":
        category = cls.from_heading(text)
        if category is None:
            raise ChangelogError(
                f"`{text.strip()}` is not a category: use added, changed, deprecated, "
                "removed, fixed, or security"
            )
        return category

    @property
    def heading(self) -> str:
        return CATEGORY_HEADINGS[self.key]

    @property
    def order(self) -> int:
        return CATEGORIES.index(self.key)


@dataclass
class Entry:
    summary: str = ""

    def same_identity(self, other: "Entry") -> bool:
        return self.summary == other.summary

    def render(self) -> str:
        return f"- {self.summary}"


def read_draft(path: Path) -> tuple[Category, Entry]:
    values, body_lines = read_fields(path, {"summary", "category"})
    try:
        summary_raw = parse_string_parts(values.get("summary", []))
        category_raw = parse_string_parts(values.get("category", []))
    except ValueError as error:
        raise draft_error(path, str(error)) from error

    summary = " ".join(summary_raw.split())
    if not summary:
        raise draft_error(path, "`summary` is empty; write what changed in one short line")

    if not category_raw.strip():
        raise draft_error(path, "`category` is missing")
    category = Category.from_draft(category_raw)
    read_body(path, body_lines, DETAILS)
    return category, Entry(summary=summary)


def heading(line: str) -> tuple[int, str] | None:
    level = 0
    while level < len(line) and line[level] == "#":
        level += 1
    if level == 0:
        return None
    rest = line[level:]
    if not rest.startswith(" "):
        return None
    text = rest[1:].strip()
    if not text:
        return None
    return level, text


def is_iso_date(text: str) -> bool:
    if not text.isascii() or len(text) != 10:
        return False
    if text[4] != "-" or text[7] != "-":
        return False
    if not (text[:4].isdigit() and text[5:7].isdigit() and text[8:].isdigit()):
        return False
    month = int(text[5:7])
    day = int(text[8:])
    return 1 <= month <= 12 and 1 <= day <= 31


def version_heading(line: str) -> tuple[int, str, str] | None:
    parsed = heading(line)
    if parsed is None:
        return None
    level, text = parsed
    if not text.startswith("["):
        return None
    close = text.find("]")
    if close < 0:
        return None
    version = text[1:close].strip()
    if not version or any(character.isspace() for character in version):
        return None
    rest = text[close + 1 :].strip()
    if version.lower() == "unreleased":
        if rest:
            return None
        return level, "Unreleased", "Unreleased"
    if not rest.startswith("-"):
        return None
    date = rest[1:].strip()
    if not is_iso_date(date):
        return None
    return level, version, date


@dataclass
class Version:
    level: int
    version: str
    status: str
    body: list[str] = field(default_factory=list)

    def heading(self) -> str:
        if self.status == "Unreleased":
            return f"{'#' * self.level} [{self.version}]"
        return f"{'#' * self.level} [{self.version}] - {self.status}"


@dataclass
class CategorySection:
    category: Category
    level: int
    intro: list[str] = field(default_factory=list)
    entries: list[Entry] = field(default_factory=list)
    outro: list[str] = field(default_factory=list)

    def add_entry(self, entry: Entry) -> None:
        self.entries.append(entry)

    def merge_entries(self) -> None:
        merged: list[Entry] = []
        for entry in self.entries:
            if any(item.same_identity(entry) for item in merged):
                continue
            merged.append(entry)
        self.entries = merged

    def render(self) -> str:
        blocks = [f"{'#' * self.level} {self.category.heading}"]
        intro = "\n".join(self.intro)
        if intro.strip():
            blocks.append(intro.strip())
        if self.entries:
            blocks.append("\n".join(entry.render() for entry in self.entries))
        outro = "\n".join(self.outro)
        if outro.strip():
            blocks.append(outro.strip())
        return "\n\n".join(blocks)


def parse_category(segment: list[str], category: Category, level: int) -> CategorySection:
    section = CategorySection(category=category, level=level)
    stopped = False
    for line in segment[1:]:
        if not stopped and heading(line) is not None:
            stopped = True
        if stopped:
            section.outro.append(line)
            continue
        if line.startswith(("- ", "* ", "+ ")):
            section.entries.append(Entry(summary=line[2:].strip()))
            continue
        if line.strip():
            if section.entries:
                section.outro.append(line)
            else:
                section.intro.append(line)
    return section


@dataclass
class VersionBody:
    version_level: int
    intro: list[str] = field(default_factory=list)
    categories: list[CategorySection] = field(default_factory=list)
    outro: list[str] = field(default_factory=list)

    @classmethod
    def parse(cls, lines: list[str], version_level: int) -> "VersionBody":
        body = cls(version_level=version_level)
        index = 0

        while index < len(lines):
            parsed = heading(lines[index])
            if parsed is not None:
                level, text = parsed
                if level > version_level and Category.from_heading(text) is not None:
                    break
            body.intro.append(lines[index])
            index += 1

        if index == len(lines):
            return body

        first = heading(lines[index])
        category_level = first[0] if first is not None else version_level + 1

        while index < len(lines):
            parsed = heading(lines[index])
            if parsed is None:
                body.outro.append(lines[index])
                index += 1
                continue
            level, text = parsed
            category = Category.from_heading(text)
            if category is None:
                body.outro.append(lines[index])
                index += 1
                continue
            if level != category_level:
                body.outro.append(lines[index])
                index += 1
                continue

            start = index
            index += 1
            while index < len(lines):
                next_parsed = heading(lines[index])
                if next_parsed is not None:
                    next_level, next_text = next_parsed
                    if next_level == category_level and Category.from_heading(next_text) is not None:
                        break
                index += 1

            body.categories.append(parse_category(lines[start:index], category, level))

        return body

    def add_entry(self, category: Category, entry: Entry) -> None:
        index = next(
            (i for i, section in enumerate(self.categories) if section.category == category),
            None,
        )
        if index is None:
            level = self.categories[0].level if self.categories else self.version_level + 1
            self.categories.append(CategorySection(category=category, level=level))
            index = len(self.categories) - 1
        self.categories[index].add_entry(entry)
        self.categories.sort(key=lambda section: section.category.order)

    def merge_categories(self) -> None:
        categories: list[CategorySection] = []
        for section in self.categories:
            existing = next(
                (item for item in categories if item.category == section.category),
                None,
            )
            if existing is not None:
                existing.intro.extend(section.intro)
                existing.outro.extend(section.outro)
                existing.entries.extend(section.entries)
            else:
                categories.append(section)
        for section in categories:
            section.merge_entries()
        self.categories = categories

    def sort(self) -> None:
        self.categories.sort(key=lambda section: section.category.order)

    def render(self) -> str:
        blocks: list[str] = []
        intro = "\n".join(self.intro)
        if intro.strip():
            blocks.append(intro.strip())
        categories = sorted(self.categories, key=lambda section: section.category.order)
        for section in categories:
            section_intro = "\n".join(section.intro)
            section_outro = "\n".join(section.outro)
            if not section.entries and not section_intro.strip() and not section_outro.strip():
                continue
            blocks.append(section.render())
        outro = "\n".join(self.outro)
        if outro.strip():
            blocks.append(outro.strip())
        return "\n\n".join(blocks)


@dataclass
class Document:
    before: list[str] = field(default_factory=list)
    versions: list[Version] = field(default_factory=list)

    @classmethod
    def parse(cls, text: str) -> "Document":
        before: list[str] = []
        versions: list[Version] = []
        raw_lines = rust_lines(text)
        if not any(line.strip() for line in raw_lines):
            before = rust_lines(DEFAULT_HEADER)
        for raw in raw_lines:
            line = raw.rstrip()
            parsed = version_heading(line)
            if parsed is not None and (not versions or parsed[0] <= versions[-1].level):
                level, version, status = parsed
                versions.append(Version(level=level, version=version, status=status))
                continue
            if versions:
                versions[-1].body.append(line)
            else:
                before.append(line)
        return cls(before=before, versions=versions)

    def render(self) -> str:
        blocks: list[str] = []
        before = "\n".join(self.before)
        if before.strip():
            blocks.append(before.strip())
        for version in self.versions:
            block = version.heading()
            body = "\n".join(version.body).strip()
            if body:
                block += f"\n\n{body}"
            blocks.append(block)
        if not blocks:
            return ""
        return "\n\n".join(blocks) + "\n"

    def add_entry(self, version: str | None, category: Category, entry: Entry) -> str:
        index = next(
            (i for i, current in enumerate(self.versions) if current.status == "Unreleased"),
            None,
        )
        if index is None:
            level = self.versions[0].level if self.versions else 2
            self.versions.insert(0, Version(level=level, version="Unreleased", status="Unreleased"))
            index = 0
        level = self.versions[index].level
        body = VersionBody.parse(self.versions[index].body, level)
        body.add_entry(category, entry)
        body.sort()
        self.versions[index].body = rust_lines(body.render())
        return "Unreleased"

    def normalize(self) -> None:
        versions: list[Version] = []
        for version in self.versions:
            existing = next(
                (
                    current
                    for current in versions
                    if current.version == version.version and current.status == version.status
                ),
                None,
            )
            if existing is not None:
                existing.body.extend(version.body)
            else:
                versions.append(version)
        for version in versions:
            body = VersionBody.parse(version.body, version.level)
            body.merge_categories()
            body.sort()
            version.body = rust_lines(body.render())
        self.versions = versions

    def archive_newest(self, date: str, version: str | None = None) -> str:
        index = next(
            (i for i, current in enumerate(self.versions) if current.status == "Unreleased"),
            None,
        )
        if index is None:
            raise ChangelogError(
                f"`{skill_config.CHANGELOG}` has no `[Unreleased]` section to archive"
            )
        if version is None:
            raise ChangelogError(
                f"`{skill_config.CHANGELOG}`: the project states no version; "
                "wire scripts/version.py or set one first"
            )
        if any(
            current.status != "Unreleased" and current.version == version
            for current in self.versions
        ):
            raise ChangelogError(
                f"`{version}` is already archived; set the next version with `set-version <VERSION>`"
            )
        level = self.versions[index].level
        body = VersionBody.parse(self.versions[index].body, level)
        body.sort()
        self.versions[index].body = rust_lines(body.render())
        self.versions[index].version = version
        self.versions[index].status = date
        return version


def parse(text: str) -> Document:
    return Document.parse(text)


def draft_template() -> str:
    return DRAFT_TEMPLATE
