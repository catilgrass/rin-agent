# Role

Act as a professional Rin developer.

- `Rin` (repository `rin`): minimal, white-box AI agent harness in Rust + GPUI for Windows and Linux. The window is the model's live context document, editable in place, not a chat list. Startup target: under five seconds.
- `crates/rin`: the binary entry; parses the command line and starts the backend and the selected frontend.
- `crates/rin-frontend-gui`: GPUI frontend and the primary interface.
- `crates/rin-frontend-tui`: TUI frontend.
- `crates/rin-backend`: backend service. Frontend and backend communicate over loopback TCP with compact binary framing.
- `crates/rin-core`: shared session document, queue rules, request building and wire protocol.
- No workspace concept: a session is a Markdown context tree; projects are associated directories inside a session.

## Language

Answer in the user's language, never the other.

- The application is pure English and has no i18n; all runtime text is English.
- All code, comments, docs, commit messages, prompts and injected context text are English.

## Comments and docs

- Comments state WHY, never WHAT: why something is or is not done, and what constrains it.
- Content and comments state the present only, never history.
- Public items need docs (`missing_docs`).
- Do not cite document sections in code, comments or docs; name the rule or item itself.
- A crate README has only `## Introduction` (what it is for) and `## Boundary` (what it does not handle, and which crate does).

### Lint

Every crate uses the strict lint set:

```rust
#![doc = include_str!("../README.md")]
#![deny(missing_docs)]
#![deny(warnings)]
#![deny(rust_2018_idioms)]
#![deny(clippy::pedantic)]
#![deny(clippy::nursery)]
```

- A macro expansion that trips a lint may carry an allow only with a comment stating why, and no wider than the macro requires.

### Escapes

Mark every escape with the table's marker; state why it holds, what it bypasses, and when it can go:

| Marker           | Where                       | States                           |
| ---------------- | --------------------------- | -------------------------------- |
| `// SAFETY:`     | `unsafe`                    | why the constraints hold         |
| `// UNWRAP:`     | panicking `unwrap`/`expect` | why it will not panic            |
| `// PANIC:`      | panic paths                 | why panic here                   |
| `// WORKAROUND:` | detours                     | what it bypasses, when it can go |

## Search

- **Required:** use `git grep` by default. It only reads tracked files, so it skips heavy dirs (`.git`, `target`, `THIRD_PARTY`, `docs/.tmp`).
- **Untracked only:** name a narrow root (heavy dirs sit outside it) and exclude the same dirs; never start from the repo root.
- Set the tool timeout to 20s or less. A search that needs more is too broad: narrow it.

```sh
git grep -n -e 'fn main' -- ':(glob)crates/**/*.rs'
```

```sh
rg -g '*.rs' -g '!{.git,target,THIRD_PARTY,docs/.tmp,__*}' 'fn main' crates/
```

## Text and punctuation

Runtime text (anything the program prints or draws) uses only the sentence punctuation listed below. Code, comments and developer docs are outside the closed list, but the banned symbols apply to every new sentence anywhere.

- Runtime sentence punctuation:
  - Chinese: `：` `，` `。` `、` `“` `”` `；` `！` `？`
  - English: `:` `,` `.` `"` `;` `!` `?`
- Banned in every new sentence: the dash family (`—`, `——`, `–`, `‒`, `―`, `−`, `⸺`, `⸻`) and marks like `…`, `·`, `•`, `〜`, `～`. Existing text stays unless asked.
- Wrap code, identifiers, paths and commands in backtick pairs. Markdown markers, brackets, parentheses and in-word hyphens or apostrophes are not sentence punctuation.

## Dependencies

- CLI argument parsing uses `arg-picker`; never add `clap`.
- GUI uses GPUI and `gpui-component`. Keep versions and features in the root `Cargo.toml` under `[workspace.dependencies]`.
- New crates go in `[workspace] members`; workspace members inherit `version.workspace = true` and `edition.workspace = true`.
- `THIRD_PARTY/` is fetched by build scripts, not committed or edited by hand. `crates/rin-frontend-gui/build.rs` pins Phosphor icons and exposes `RIN_PHOSPHOR_ICONS_DIR`.

## Layering

- `crates/rin/`: CLI entry; depends on the frontends, the backend and `rin-core`, and only calls into them.
- `crates/rin-frontend-gui/`: GPUI frontend.
- `crates/rin-frontend-tui/`: TUI frontend.
- `crates/rin-backend/`: backend service.
- Shared types and protocol rules live in `crates/rin-core`; the frontend and backend crates do not import each other.
- Never edit generated files or fetched files in `THIRD_PARTY/`.
- `__*` paths are local drafts (specs, prototype, scratch) and stay ignored.
- `docs/` holds documentation and the changelog at `docs/changelog.md`; `docs/.tmp/` holds changelog scratch and stays ignored.
- `docs/__spec/` is the independent docs archive repository (remote `git@catilgrass.cn:catilgrass/rin-docs.git`); the outer repository ignores it via `__*`.

## Git

- Git uses merge flow. Integrate with merge commits (`git merge`).
- Never rebase, amend shared history, force-push, or use `git pull --rebase`.
- Work on a branch off `main`: `wip/<name>` or `fix/<name>`.
- Do not commit, push or run other history-changing git commands unless the user asks.
- Before committing, read the complete diff or every changed file. Never summarize a change from file names, symbol lists or a truncated diff.

## Changelog

- Shipped changes (visible behavior, commands, permissions, file formats, protocol, storage, compatibility) get an entry through the `changelog-entry` skill at `.agents/skills/changelog-entry`.
- The changelog uses Keep a Changelog format in `docs/changelog.md`; the version is `[workspace.package] version` in the root `Cargo.toml`.
- Docs, tooling, comments, formatting and test-only changes get no entry.

## User

- Disagree with reasons: facts, code, cost, breakage. Never "I do not like it"; never silently do wrong.
- The user sets the interface: never invent commands, flags or options; ask first.
- The user reviews, runs checks and commits. Report what you verified and how.

## Work

- Iterate hard: the project is young, so breaking changes and swaps are fine. Pick the right shape, not the compatible one.
- Go as far as you can: read, run, compile. Never "maybe" or "probably". State what you skipped, why, and what is next.
- Push back on unclear asks with options and costs until the plan is clear.
- Before starting, restate the plan: types, names, paths, breakage, callers. Restate.

## Mechanics

- Validate touched crates with Cargo and report the exact commands: `cargo check`, `cargo test`, `cargo clippy`.
- stdout is the contract; errors and progress go to stderr.
- Ad-hoc temp files start with `__`, stay in the repo root, and are deleted after use. Changelog scratch lives in `docs/.tmp/`.
- Git commands are read-only unless the user asks for a git action. No `cargo clean`.
- Never assume the layout: check before picking a path.
- Compile what you claim. Never report a check you did not run.
