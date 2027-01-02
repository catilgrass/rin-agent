# Changelog

All notable changes to this project will be documented in this file.

## [0.5.0] - 2027-01-02

### Added

- Add a pin button beside the title that keeps the title bar visible instead of auto-hiding on scroll

### Changed

- Make the title bar pin button smaller, circular and closer to the title
- Expand Question elements by default in the GUI context
- Collapse terminal tool calls and show the resolved cwd before the command when expanded
- Show terminal output in an interactive terminal emulator that expands by default, follows the cursor line for its height, accepts keyboard input and resizes the PTY to the view width, bumping the protocol to version 28
- Derive the attachment row from `@id` references in the input text and resolve typed ids from the attachments known to the session
- Remove the half-open input lock so the lock toggles between open and locked, migrating legacy half-open sessions to open and bumping the protocol to version 29
- Open sessions in additional GUI windows of the same process and disable sessions already occupied by another window, keeping the process alive until every window closes
- Show the number of context elements with an `L` suffix instead of a percentage for usage legend entries below two percent
- Show the GUI install prompt only once per process across all windows
- Add a background image blur slider below the Alpha slider, using fast Gaussian blur and lowering the blur sampling resolution as blur increases
- Change the Cyan accent to Green, default the accent to the background image, order the color options as Blue, Green, Yellow, Red, Purple, Custom and From image, and show Custom with a rainbow swatch and From image with a gray swatch

### Fixed

- Fix the duplicate rename field and crash in the GUI session sheet
- Stop Windows title bar clicks from being dropped

## [0.4.1] - 2026-12-30

### Added

- Insert an `@id` attachment inline at the caret when a file, image or text is attached
- Add the `AttachText` command that stores pasted text as a text attachment in the CAS
- Paste clipboard text as a text attachment with Ctrl+Shift+V in the input box

### Changed

- Send only the pending attachments a message references as `@id` inlines, bumping the protocol to version 26
- Make the play button continue from the session context instead of sending the input box text, bumping the protocol to version 27

### Fixed

- Stop the input box from snapping back to its top when scrolling a long draft
- Scroll the context to follow the input caret when cursor movement leaves the viewport
- Fix the crash when dragging the window from the title bar and its title on Windows

## [0.4.0] - 2026-12-29

### Added

- Pick directories from the backend in a dedicated window when the backend is remote, with main-window controls, breadcrumb jumps, a parent entry and confirm or cancel buttons
- Upload pasted and attached files to remote backends and fetch image previews from the backend
- Add the full-screen terminal frontend with the context transcript, input queue, sessions, models, MCP servers, permissions, usage, project indexes, help and remote attachment previews
- Add the `--gui` and `--tui` frontend selection flags
- Add the `/quit` command to exit connected frontends without stopping the backend, bumping the protocol to version 23
- Add the GUI install prompt, the `/install-rin` command and backend installation, bumping the protocol to version 24

### Changed

- Move session, model, MCP, pinned-directory, attachment and UI-state storage into the backend
- Use one persistent loopback connection with backend-owned commands and events, bumping the protocol to version 19 so mismatched frontends and backends refuse to connect
- Remove the SSH address hint from the pinned directory form
- Store window bounds, zoom, theme and column width on the frontend and keep only the last session on the backend
- Shorten Linux home directory prefixes to `~` and show the end of long directory paths in the GUI top bar and pinned-directory list
- Append project and MCP load and unload hints at the context tail and rebuild opening instructions, MCP usage and recent context after compaction
- Move associated directories from the metadata row into a top bar popup with a count badge, directory picker and remove controls
- Replace the theme toggle with a settings popup for UI scale, theme mode, accent colors, background image opacity and custom theme colors
- Extend context content under an auto-hiding gradient title bar with hover reveal and scroll padding
- Pause at any time with a context hint and play directly from context with a continue hint, bumping the protocol to version 25
- Collapse session folders by default in the GUI
- Replace the left session sidebar with a centered searchable tree overlay
- Add Rin identity and input queue lock guidance to the default prompt

### Removed

- Remove the deprecated Kimi K2.6, K2.7 Code and K2.7 Code Highspeed seed models

### Fixed

- Keep the message input cursor and selection stable while typing and applying backend queue updates

## [0.3.0] - 2026-12-24

### Added

- Connect the frontend to an external backend with `--backend=<ip>` and `--port`
- Add Hint context elements for reload notes, Time hints, read-before-write rejections and compaction summaries
- Inject a context budget hint when usage crosses each 10% step, including auto-compaction settings and budget advice
- Show the pixel icon on the Windows executable
- Add smooth mouse wheel scrolling to the context document
- Add the Kimi K3.1 Pro Highspeed and Kimi K2.7 Code Highspeed models

### Changed

- Merge the User and Assistant context usage slices into Chat and count Hints separately
- Replace inline timing notes with Time hints for tasks over 30 seconds and messages sent over 5 minutes after a session ends
- Move compaction triggering, transcript building and summary generation into the backend
- Rename the DeepSeek Flash model id to `deepseek-flash`
- Set the Kimi context windows to 1M for K3 and K3.1 Pro and 256K for K2.6 and K2.7 Code
- Tell the model to end the input queue with `;;` so the last message sends automatically
- Stop idle MCP and index polling while their panels are closed and debounce window bounds saving while resizing
- Change the input queue placeholder to `Messages...`
- Render long expanded context bodies in virtualized Markdown chunks
- Label loaded skill bodies `Skill details` and keep `Skill index` for the opening skill list

### Fixed

- Show `--help` and command-line errors on Windows when started from a terminal
- Align the preparing status row with the context rows above the Tail additions line
- Remove empty session folders after deleting, moving or renaming sessions
- Replace session, config, attachment and tool files atomically through a temporary sibling and rename
- Scroll the conversation when the mouse wheel is over the side margins

## [0.2.0] - 2026-12-23

### Added

- Add a light, dark and follow-system theme toggle saved in the config directory
- Record wall-clock and elapsed timing on terminal command results and user messages

### Changed

- Move the context usage ring from the title bar to the Assistant row
- Pause a running session from its icon in the session list
- Show MCP server status on the server icon and drop the lock and trailing status dot
- Match session rows in the Sessions sidebar to the rows above and shrink the INTERNAL badge
- Open a project index page from the title bar with scan progress, file tree and indexed size
- Match the project index title bar button size to the neighboring buttons
- Regroup the context usage ring into Knowledge, Assistant, Think, User, Read, Terminal and MCP
- Restore the window display, position, maximized and minimized state on startup

### Fixed

- Show the GUI window on Linux by enabling the X11 and Wayland backends
- Open only the GUI window on Windows without a console at startup

## [0.1.1] - 2026-12-23

### Changed

- Only binaries are now published as release artifacts, instead of `tar.gz` / `zip` archives

## [0.1.0] - 2026-12-23

### Added

- Initial release, providing single-file AI Agent core features: read/write and execute tools, context compression, and asking the user questions
- Added permission levels: `Chat`, `ReadOnly`, `Ask All`, `Ask Terminal`, `Allow`
- Sessions stored as Markdown files, supporting forking, rollback, SKILL index trimming, and editing the system prompt
- Added `Pause` / `Resume` buttons
- Support chaining multiple tasks with `;;`, automatically sending the next task after the previous one completes
- Support for MCP extensions
