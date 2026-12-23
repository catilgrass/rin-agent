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
- Add model and thinking effort dropdowns below the input, inline after the Assistant label with a settings button
- Add a model settings page with built-in domestic and international providers, fetching models from provider endpoints
- Add image and file attachments to user messages through the input picker and external file drops
- Paste clipboard images, copied files and valid file paths directly into the input as attachments
- Copy attachments under 2 MB into the content-addressed cache, keep larger files at their absolute path, and allow the file tools on attached files
- Send attached images to providers as multimodal content blocks
- Organize sessions into folders by naming them `folder/name`, drag sessions between folders, rename by full path, and open the session folder from the sessions sheet
- Render terminal output with ANSI colors and attributes in the timeline while stripping escape sequences from model context, compaction and title input
- Add MCP server management with drag-in MCP usage elements, configurable HTTP servers, sidebar status lights, process stop controls and embedded rin-mcp-manager
- Show a transient preparing status above the Tail additions line while the model prepares edits or commands and while compacting

### Changed

- Append injected `AGENTS.md` and skill indexes with the scope and directory they come from
- Move the input lock to an icon in the input box corner
- Draw window controls in the top bar and add --window-style
- Grow the input box with its text and style it like a User element
- Replace the input send button with a request play and pause control in the top bar
- Collapse default half-open elements except thinking
- Send the selected thinking effort to providers
- Require a fresh `read_file` before `edit_file` or overwriting an existing file with `write_file`, and store the seen file hashes in session documents as `<!-- rin-file -->` comments
- Stop `read_file` output at the context size with a `start_line` hint that continues the file
- Keep the end of long terminal output within the context size instead of cutting it at the head
- Retry failed requests automatically three times, show the retry count in the error bar, add retries from a button there, and keep the retry phase in the playing state
- Collapse terminal output by default and show its elapsed time with a red pause button in the tool header; pausing marks the task cancelled by the user
- Send `needs_discussed` or `done` when an agent stream ends, fall back to `unexpected_termination` when no status arrives, and only auto-send queued input after `done`
- Create forks beside the current session as `name_fork1.md` and archive compacted sessions into a sibling `Archived` folder with rolling numeric suffixes
- Keep new blank sessions in a hidden draft file and add them to the session list under the AI-generated title after the first message
- Run requests in multiple sessions concurrently, keep background streams running when switching sessions, and show a pause button on running session rows

### Fixed

- Give each model round and question turn its own incrementing context round number
- Count the workspace context, tool definitions and MCP tools in context usage, and exclude hidden reply tails
- Strip leaked DSML tool markup from replies and compaction
- Keep tool calls and results in context with long outputs truncated
- Pass reasoning_content back to thinking-mode providers
- Estimate context usage against the selected model context window
- Preserve request prefixes so provider context caching can hit
- Keep a half-folded element preview at a fixed three-line height once it fills, so streaming thinking text no longer resizes the row on every delta
- Keep metadata comments on one line when rendering sessions, read wrapped metadata comments, and repair them in place on load without touching element bodies
- Treat comment-shaped lines inside thinking, reply and other element bodies as content, escape them when rendering sessions, and repair legacy sessions that contain them on load
