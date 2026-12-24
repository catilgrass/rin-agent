---
name: changelog-entry
description: Use when recording a change to the project's shipped content in its changelog, when the user asks for a changelog entry or release note, or when filling `__CHANGELOG_DRAFT.md`. Do not use for tooling, docs, comments, formatting or tests only.
---

# Users

Rin users: developers who run Rin daily as their AI agent harness. They care about visible behavior, commands, permissions, context file format and compatibility.

# Writing a Changelog Entry

Run `python3 <skill>/scripts/changelog.py <COMMAND>` from the repository root
(`<skill>` is this directory, normally `.agents/skills/changelog-entry`). The
remaining `scripts/cl-*.py` backend fixes the style; paths come from
`scripts/config.py`.

## Writing for the users

Read `# Users` first; it names who reads the changelog and what they care about.
Write and revise every entry for that audience in their terms: keep consequences
they act on, omit internal details they do not care about, and choose category,
scope and wording by what matters to them. If the audience changes, update
`# Users` and revise existing entries. If `# Users` still holds the template
comment, stop and ask who the changelog is for before writing.

## Commands

- `get-version`: print the project version; exit 10 when absent.
- `write-reset`: create or reset `__CHANGELOG_DRAFT.md`.
- `write`: merge the draft into the unreleased section, regenerate any summary,
  and consume the draft.
- `render-summary`: default regenerates `CHANGELOG.md` after hand edits of
  title, scope or breaking; Keep a Changelog re-renders categories in order and
  folds duplicates.
- `archive`: seal the unreleased section (Keep a Changelog uses the project
  version as the dated heading).
- `set-version <VERSION>`: move the version through `scripts/version.py`.
- `solve-conflict`: repair merge or rebase markers in the source file, keep both
  sides, re-typeset entries and the generated file.
- `--allow-dirty`: proceed where a rewritten file has changes.

## When an entry is required

Record changes to what the project ships: behavior, command line, file formats,
protocol, storage, performance, compatibility. Skip tooling (`dev/`, build, CI,
harnesses), docs, comments, formatting and test-only changes; a test with a
content change gets no entry of its own. Default uses `refactor` for internal
reshuffles; Keep a Changelog uses the closest category, usually `changed`, and
says what was reshaped. Ask when borderline.

## Default style (`scripts/cl-default.py`)

`CHANGELOG-DETAILS.md` is the hand-written source (versions, categories, entries
with bodies). `CHANGELOG.md` is generated from it in the same run: each entry a
list item linked to its details paragraph; never hand-edit it.

### Version boundary

A version is one delivery: changes to what this version introduced amend that
introduction (no second entry); changes to what an earlier version introduced
are recorded even when small. Run `get-version`, find `# <version> (Unreleased)`
in the details (none means write a draft), and match by scope prefix
(`["modules", "storage"]` covers `["modules", "storage", "config"]`): an entry
there introduced the unit, amend it; only under dated versions or nowhere, write
a draft.

Amend by hand-editing that entry's body in `CHANGELOG-DETAILS.md` (no
`write-reset`, draft or `write`); the next `write`/`archive` reorders and
renumbers, and a body-only edit leaves `CHANGELOG.md` unchanged; a title, scope
or breaking edit needs `render-summary`. Inside the current version, `bugfix`,
`optimized` and `refactor` are still that introduction and cannot be `breaking`
(nothing shipped to break). Touching both a current and an earlier unit is two
changes: amend one, draft the other. Ask if it adds unclaimed capability.

### Scope

`scope` is the changed unit's directory path, primary first, not a free-form tag
or extension: `app/cli/sync` -> `["app", "cli", "sync"]`; `modules/storage`
file/area -> `["modules", "storage", "config"]`; `src/ownership.rs` ->
`["src", "ownership"]`. First element is top-level directory/layer (`app`,
`modules`, `utils`, `src`, `packages`), second is program/package/module as
named, rest are areas in directory order; `app/plugins/terminal` may go one
level deeper. One entry carries one hierarchy: spanning areas use the deepest
common scope with the rest in the body; never mix unrelated paths; if the common
scope says nothing (`["app"]`), split entries. Within a category, `write` and
`archive` sort breaking first, then scope, then summary.

### Writing the entry

`write` and `archive` replace `CHANGELOG-DETAILS.md` and `CHANGELOG.md` whole;
neither may have its own changes unless `--allow-dirty` is given (ask first).
Commit an untracked changelog file first; draft, backup and rewrite files never
block. Order: commit content change, `write-reset`, fill `__CHANGELOG_DRAFT.md`,
`write`, review and commit both. `write` consumes the draft; one draft is one
entry, not one commit.

#### Draft

```markdown
---
summary: Fix the blocking read in sync
category: bugfix
scope: ["app", "cli", "sync"]
breaking: false
---

The `sync` command no longer blocks; the stream is drained on a worker.
```

- `summary`: one line, no trailing period or link; becomes the title after scope.
- `category`: `bugfix` (wrong then right), `optimized` (faster, smaller, less
  memory), `feature` (new), or `refactor` (shape changed, what it is did not).
- `scope`: hierarchy above; list preferred, one string accepted.
- `breaking`: incompatible change; category gives the kind, breaking marks a
  caller-breaking change.
- Body: what changed and why; for breaking changes, what callers must do. Write
  details in English.

`breaking` is not a category; set `breaking: true` separately. Several kinds of
change are several entries.

## Keep a Changelog style (`scripts/cl-kac.py`)

One `CHANGELOG.md` in [Keep a Changelog](https://keepachangelog.com/en/1.0.0/)
format: title and intro, `## [Unreleased]`, dated `## [version] - YYYY-MM-DD`,
categories in fixed order, one short `- ` bullet per change. Entry details are
off: one short line per entry; a draft body is refused.

```markdown
# Changelog

## [Unreleased]

### Added

- Add an export flag.

## [1.0.0] - 2026-12-18

### Fixed

- Fix the blocking read in sync.
```

The file is source and result. `write` adds a bullet under the matching category
of `## [Unreleased]`; `archive` replaces `## [Unreleased]` with
`## [<version>] - YYYY-MM-DD` using `scripts/version.py` and points the release
download links in `README.md` and `res/version.txt` at the archived version;
`render-summary` re-renders categories in order and folds duplicate sections
and bullets.

Categories in fixed order: `added` (Added, new), `changed` (Changed, existing
behavior changed), `deprecated` (Deprecated, discouraged or removed), `removed`
(Removed, feature removed), `fixed` (Fixed, wrong then right), `security`
(Security, vulnerability addressed). No `scope` or `breaking` fields; say
what breaks in the bullet text (under `changed` or `removed` when fitting);
unknown draft fields are refused.

### Version boundary

`## [Unreleased]` is this delivery: a follow-up to the same unit amends its
bullet by hand (no draft); anything under a dated heading shipped, so changes
there get a new bullet even when small. Match by bullet text (no scopes): amend
if the bullet names the area, otherwise draft. Ask if it adds unclaimed
capability.

### Writing the entry

`write`, `archive`, `render-summary` and `solve-conflict` replace `CHANGELOG.md`
whole; it may not have its own changes unless `--allow-dirty` is given and
confirmed. Commit untracked `CHANGELOG.md` first. Order: commit content change,
`write-reset`, fill `__CHANGELOG_DRAFT.md`, `write`, review and commit. `write`
consumes the draft; run `write-reset` per entry.

#### Draft

```markdown
---
summary: Fix the blocking read in sync
category: fixed
---
```

- `summary`: one short line, no trailing period or link; the whole change,
  including what breaks.
- `category`: `added`, `changed`, `deprecated`, `removed`, `fixed`, `security`.
- No body below the front matter; entry details are off and a body is refused.

Several kinds of change are several entries.

## Releasing

Publish the tag with the version's section of `CHANGELOG.md` as release body,
links absolute at the tagged commit. `archive` and commit changelog files before
tagging; release is refused if the section is missing or unreleased. After hand
edits post-archive, run `render-summary` and commit `CHANGELOG.md`.

Default `archive` dates the newest `(Unreleased)`; Keep a Changelog reads the
project version and writes `## [<version>] - YYYY-MM-DD` (an already dated
version is refused). On conflict markers in the source file
(`CHANGELOG-DETAILS.md` or `CHANGELOG.md`), run `solve-conflict` instead of
resolving by hand: it keeps both sides, folds duplicates, renumbers default
entries, and regenerates the summary when present.

## What not to do

- Do not `archive` for an ordinary change; sealed versions cannot be written.
- Do not use `set-version` to record a change; it is a release step.
- Default: never hand-edit `CHANGELOG.md` (use `render-summary`) or the order
  and numbers in `CHANGELOG-DETAILS.md` (`write`/`archive` reorder and renumber
  from 1).
- Keep a Changelog: never duplicate category headings or reorder categories by
  hand (use `render-summary`); amend `## [Unreleased]` bullets directly only for
  something this version already introduced.
- Do not record tooling or docs-only changes; if asked, confirm it is in scope.
