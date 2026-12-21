# Changelog

All notable changes to this project will be documented in this file.

## [Unreleased]

### Added

- Reopen the last opened session on startup
- Add edit_file for partial file edits
- Add a scrollbar to the context timeline
- Add slash commands for keep, skills and compact to the input
- Add draggable side handles to resize the centered text column, shown near the pointer
- Fade the slash menu, popovers and sessions sheet in when they open

### Changed

- Move the input lock to an icon in the input box corner
- Draw window controls in the top bar and add --window-style
- Grow the input box with its text and style it like a User element
- Replace the input send button with a request play and pause control in the top bar
- Collapse default half-open elements except thinking

### Fixed

- Strip leaked DSML tool markup from replies and compaction
- Keep tool calls and results in context with long outputs truncated
- Pass reasoning_content back to thinking-mode providers
- Estimate context usage against a one million token window
- Preserve request prefixes so provider context caching can hit
