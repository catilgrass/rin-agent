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
- Add model and thinking effort settings below the input, with thinking effort in a dropdown next to the model
- Add a model settings page with built-in domestic and international providers, fetching models from provider endpoints

### Changed

- Move the input lock to an icon in the input box corner
- Draw window controls in the top bar and add --window-style
- Grow the input box with its text and style it like a User element
- Replace the input send button with a request play and pause control in the top bar
- Collapse default half-open elements except thinking
- Send the selected thinking effort to providers

### Fixed

- Strip leaked DSML tool markup from replies and compaction
- Keep tool calls and results in context with long outputs truncated
- Pass reasoning_content back to thinking-mode providers
- Estimate context usage against the selected model context window
- Preserve request prefixes so provider context caching can hit
