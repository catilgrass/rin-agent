# changelog-skill

An agent skill that keeps a project changelog with the bundled Python editor, in either the default style (`CHANGELOG-DETAILS.md` plus generated `CHANGELOG.md`) or Keep a Changelog style (a single `CHANGELOG.md`).

Web page: https://catilgrass.github.io/changelog-skill/

## Install

Installs into `.agents/skills/changelog-entry` in the current directory.

Linux and macOS:

```sh
curl -fsSL https://catilgrass.github.io/changelog-skill/install.sh | sh
```

Windows PowerShell:

```powershell
iwr -useb https://catilgrass.github.io/changelog-skill/install.ps1 | iex
```

`wget -qO-` works in place of `curl -fsSL`. The installer copies both backends (`scripts/cl-default.py` and `scripts/cl-kac.py`); the agent asks the user who the changelog is for and which style to use, explains the differences and recommends the Keep a Changelog style, writes the audience into the `# Users` section at the top of `SKILL.md`, and deletes the other backend, keeping exactly one. The installer asks before updating an existing install; pass `--yes` (or `-Yes`) to skip the prompt. Update mode overwrites the fixed files and keeps the editable files (`scripts/config.py`, `scripts/version.py`), the `# Users` section of `SKILL.md`, and the single chosen backend, without restoring the deleted one, and removes the template notice from `SKILL.md` when the installed copy already had it removed.

## Install with an agent

Copy this sentence to your agent:

```text
Install the SKILL from https://github.com/catilgrass/changelog-skill, then load it and ask me for the version source, file paths, target user group, style and other setup information, and complete the deployment.
```

## Usage

The skill is installed as `changelog-entry`. The `# Users` section at the top of `SKILL.md` states who the changelog is written for and what they care about; the agent reads it and writes or revises entries for that audience. Keep exactly one backend in `scripts/`:

- `scripts/cl-default.py`: keeps `CHANGELOG-DETAILS.md` as the source and generates `CHANGELOG.md` from it. Draft fields are `summary`, `category` (`bugfix`, `optimized`, `feature`, `refactor`), `scope`, `breaking`, and an entry details body.
- `scripts/cl-kac.py` (recommended, the industry-standard Keep a Changelog format): keeps a single `CHANGELOG.md` (`## [Unreleased]`, `### Added` through `### Security`, `## [version] - YYYY-MM-DD`, one short `- ` bullet per change). Entry details are off: draft fields are `summary` and `category` (`added`, `changed`, `deprecated`, `removed`, `fixed`, `security`).

Before formal use, delete the backend for the style you did not choose, then adapt the editable files only: wire `get_version` and `set_version` in `scripts/version.py`, set the file names in `scripts/config.py`, then delete the template notice comment in `SKILL.md`. The other Python modules are fixed and are replaced on update.

The default style keeps two files:

- `CHANGELOG-DETAILS.md`: written by hand or by the agent through the script.
- `CHANGELOG.md`: generated from the details, never edited by hand.

The Keep a Changelog style keeps one file:

- `CHANGELOG.md`: written through the script in Keep a Changelog format; `archive` turns `## [Unreleased]` into the project version and date.

```sh
python3 .agents/skills/changelog-entry/scripts/changelog.py --help

python3 .agents/skills/changelog-entry/scripts/changelog.py get-version
python3 .agents/skills/changelog-entry/scripts/changelog.py write-reset
python3 .agents/skills/changelog-entry/scripts/changelog.py write
python3 .agents/skills/changelog-entry/scripts/changelog.py render-summary
python3 .agents/skills/changelog-entry/scripts/changelog.py archive
python3 .agents/skills/changelog-entry/scripts/changelog.py solve-conflict
python3 .agents/skills/changelog-entry/scripts/changelog.py set-version <VERSION>
```

`--allow-dirty` lets a command rewrite changelog files that already have changes.

## Test

```sh
python3 -m unittest discover -s tests -v
```

## License

MIT
