//! Session management, pinned directories and the sessions sheet.

use std::process::Command;

use gpui::TaskExt as _;

use super::compact::collect_session_paths;
use super::mcp_config::{mcp_status_icon, mcp_status_tip};
use super::*;

/// Opens a directory in the platform file manager.
pub(super) fn open_directory(path: &Path) -> std::io::Result<()> {
    #[cfg(target_os = "windows")]
    let spawned = Command::new("explorer").arg(path).spawn();
    #[cfg(target_os = "linux")]
    let spawned = Command::new("xdg-open").arg(path).spawn();
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    let spawned: std::io::Result<std::process::Child> = Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "opening a directory is not supported on this platform",
    ));
    spawned.map(|_| ())
}

/// Which top-level category a search prefix targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SearchScope {
    All,
    Directory,
    Mcp,
    Session,
}

/// Which directory list receives a picked directory.
#[derive(Clone, Copy)]
enum DirectoryPickTarget {
    PinnedDirectory,
    ProjectDirectory,
}

/// Parsed search box content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SheetSearch {
    scope: SearchScope,
    needle: String,
}

impl SheetSearch {
    pub(super) fn parse(raw: &str) -> Self {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Self {
                scope: SearchScope::All,
                needle: String::new(),
            };
        }
        let lower = trimmed.to_ascii_lowercase();
        for (prefix, scope) in [
            ("dir:", SearchScope::Directory),
            ("mcp:", SearchScope::Mcp),
            ("session:", SearchScope::Session),
        ] {
            if lower.starts_with(prefix) {
                return Self {
                    scope,
                    needle: trimmed[prefix.len()..].trim().to_lowercase(),
                };
            }
        }
        Self {
            scope: SearchScope::All,
            needle: trimmed.to_lowercase(),
        }
    }

    pub(super) const fn allows(&self, section: SessionsSection) -> bool {
        match self.scope {
            SearchScope::All => true,
            SearchScope::Directory => matches!(section, SessionsSection::Directory),
            SearchScope::Mcp => matches!(section, SessionsSection::Mcp),
            SearchScope::Session => matches!(section, SessionsSection::Session),
        }
    }

    pub(super) const fn is_active(&self) -> bool {
        !self.needle.is_empty()
    }

    pub(super) fn matches(&self, text: &str) -> bool {
        self.needle.is_empty() || text.to_lowercase().contains(&self.needle)
    }
}

fn mcp_internal_matches(server: &InternalMcpSummary, search: &SheetSearch) -> bool {
    search.matches(&server.name) || search.matches(&server.description)
}

fn mcp_config_matches(config: &McpConfig, search: &SheetSearch) -> bool {
    search.matches(&config.name) || search.matches(&config.url)
}

pub(super) fn filter_session_nodes(
    nodes: &[SessionNode],
    search: &SheetSearch,
) -> Vec<SessionNode> {
    nodes
        .iter()
        .filter_map(|node| match node {
            SessionNode::Session(file) => search
                .matches(&file.name)
                .then(|| SessionNode::Session(file.clone())),
            SessionNode::Folder(folder) => {
                let matched = search.matches(&folder.name);
                let children = if matched {
                    folder.children.clone()
                } else {
                    filter_session_nodes(&folder.children, search)
                };
                if matched || !children.is_empty() {
                    Some(SessionNode::Folder(rin_core::SessionFolder {
                        name: folder.name.clone(),
                        path: folder.path.clone(),
                        children,
                    }))
                } else {
                    None
                }
            }
        })
        .collect()
}

fn session_tree_contains(nodes: &[SessionNode], path: &Path) -> bool {
    nodes.iter().any(|node| match node {
        SessionNode::Session(file) => file.path == path,
        SessionNode::Folder(folder) => session_tree_contains(&folder.children, path),
    })
}

impl RinView {
    pub(super) fn refresh_sessions(&mut self, cx: &mut Context<'_, Self>) {
        self.send_command(CommandBody::RefreshTree, cx);
    }

    pub(super) fn open_session(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.shared.occupied_by_other(&path, self.window_id) {
            self.close_overlay(window, cx);
            return;
        }
        if self.current_session.as_deref() == Some(path.as_path()) {
            self.close_overlay(window, cx);
            return;
        }
        self.commit_edit(cx);
        self.current_session = Some(path.clone());
        self.shared.set_session(self.window_id, Some(path.clone()), true);
        self.shared.notify_except(self.window_id, cx);
        self.persist_ui_state();
        self.editing = None;
        self.folds.clear();
        self.selected_options.clear();
        self.delete_confirm = None;
        self.follow_share = Some(1.0);
        self.send_command(CommandBody::SelectSession { path }, cx);
        self.close_overlay(window, cx);
    }

    /// Opens an unoccupied session in a new window of this process.
    pub(super) fn open_session_in_new_window(
        &mut self,
        path: PathBuf,
        cx: &mut Context<'_, Self>,
    ) {
        if self.shared.occupied(&path) {
            return;
        }
        if let Err(error) = client::select_session(self.host, self.port, &path) {
            self.show_error(error, cx);
            return;
        }
        self.shared.set_backend_session(Some(path));
        let snapshot = match client::fetch_snapshot(self.host, self.port) {
            Ok(snapshot) => snapshot,
            Err(error) => {
                let previous = self.current_session.clone();
                self.shared.set_backend_session(previous.clone());
                if let Some(previous) = previous {
                    let _ = client::select_session(self.host, self.port, &previous);
                }
                self.show_error(error, cx);
                return;
            }
        };
        let ui_state = crate::state::load().normalized();
        let host = self.host;
        let port = self.port;
        let window_style = self.window_style;
        let shared = self.shared.clone();
        let window_decorations = if cfg!(target_os = "linux") {
            Some(match window_style {
                WindowStyle::TilingWm => gpui::WindowDecorations::Server,
                WindowStyle::Windows | WindowStyle::Mac => gpui::WindowDecorations::Client,
            })
        } else {
            None
        };
        let options = gpui::WindowOptions {
            window_bounds: Some(gpui::WindowBounds::centered(
                None,
                gpui::size(gpui::px(ui_state.width), gpui::px(ui_state.height)),
                cx,
            )),
            titlebar: Some(gpui::TitlebarOptions {
                title: Some("Rin".into()),
                appears_transparent: true,
                ..Default::default()
            }),
            app_owns_titlebar_drag: true,
            window_decorations,
            window_min_size: Some(gpui::size(
                gpui::px(rin_core::WINDOW_MIN_WIDTH),
                gpui::px(rin_core::WINDOW_MIN_HEIGHT),
            )),
            ..Default::default()
        };
        let opened = cx.open_window(options, move |window, cx| {
            #[cfg(target_os = "macos")]
            window.set_native_titlebar_visibility(false);
            let view_ui_state = ui_state;
            let view_shared = shared.clone();
            let view = cx.new(|cx| {
                Self::new(
                    window,
                    host,
                    port,
                    &snapshot,
                    &view_ui_state,
                    window_style,
                    view_shared,
                    cx,
                )
            });
            shared.register(
                window.window_handle().window_id(),
                snapshot.session_path.clone(),
                view.downgrade(),
            );
            cx.new(|cx| gpui_component::Root::new(view, window, cx))
        });
        opened.detach_and_log_err(cx);
        self.shared.notify_except(self.window_id, cx);
    }

    pub(super) fn on_toggle_section(
        &mut self,
        section: SessionsSection,
        cx: &mut Context<'_, Self>,
    ) {
        if !self.collapsed_sections.remove(&section) {
            self.collapsed_sections.insert(section);
        }
        cx.notify();
    }

    pub(super) fn on_toggle_folder(&mut self, path: PathBuf, cx: &mut Context<'_, Self>) {
        if !self.expanded_folders.remove(&path) {
            self.expanded_folders.insert(path);
        }
        cx.notify();
    }

    pub(super) fn on_add_project(&mut self, path: &str, cx: &mut Context<'_, Self>) {
        self.send_command(
            CommandBody::AddProject {
                path: path.to_string(),
            },
            cx,
        );
        self.overlay = Overlay::None;
        self.sheet_form = None;
        self.mcp_form = None;
        self.multi_select = false;
        self.checked_sessions.clear();
        cx.notify();
    }

    pub(super) fn on_remove_project(&mut self, index: usize, cx: &mut Context<'_, Self>) {
        self.commit_edit(cx);
        self.send_command(CommandBody::RemoveProject { index }, cx);
        self.folds.clear();
        self.selected_options.clear();
        cx.notify();
    }

    pub(super) fn on_toggle_sheet_form(
        &mut self,
        kind: SheetFormKind,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let section = match kind {
            SheetFormKind::NewDirectory => SessionsSection::Directory,
            SheetFormKind::NewMcp => SessionsSection::Mcp,
            SheetFormKind::NewSession | SheetFormKind::RenameSession => SessionsSection::Session,
        };
        self.collapsed_sections.remove(&section);
        if kind == SheetFormKind::NewMcp {
            if self.mcp_form.is_some() {
                self.mcp_form = None;
            } else {
                self.open_mcp_form(None, window, cx);
            }
            cx.notify();
            return;
        }
        if self
            .sheet_form
            .as_ref()
            .is_some_and(|form| form.kind == kind)
        {
            self.sheet_form = None;
            cx.notify();
            return;
        }
        self.mcp_form = None;
        let placeholder = match kind {
            SheetFormKind::NewSession => "Session name or folder/name (optional)",
            SheetFormKind::NewDirectory => "Absolute path",
            SheetFormKind::NewMcp => "",
            SheetFormKind::RenameSession => "Session path",
        };
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 2)
                .placeholder(placeholder)
        });
        let subscription = cx.subscribe_in(
            &input,
            window,
            |this, _input, event: &InputEvent, window, cx| {
                this.on_sheet_form_event(event, window, cx);
            },
        );
        input.update(cx, |state, cx| state.focus(window, cx));
        self.sheet_form = Some(SheetForm {
            kind,
            target: None,
            input,
            error: None,
            _subscription: subscription,
        });
        cx.notify();
    }

    pub(super) fn on_sheet_form_event(
        &mut self,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        match event {
            InputEvent::PressEnter { .. } => self.submit_sheet_form(window, cx),
            InputEvent::Change => {
                if let Some(form) = self.sheet_form.as_mut() {
                    form.error = None;
                }
                cx.notify();
            }
            InputEvent::Focus | InputEvent::Blur => cx.notify(),
        }
    }

    pub(super) fn submit_sheet_form(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let Some(form) = self.sheet_form.as_ref() else {
            return;
        };
        let kind = form.kind;
        let text = form.input.read(cx).value().trim().to_string();
        match kind {
            SheetFormKind::NewSession => self.create_named_session(&text, window, cx),
            SheetFormKind::NewDirectory => self.create_pinned_directory(&text, cx),
            SheetFormKind::NewMcp => self.submit_mcp_form(cx),
            SheetFormKind::RenameSession => self.rename_session_to(&text, window, cx),
        }
    }

    pub(super) fn create_named_session(
        &mut self,
        name: &str,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.accept_new_session = true;
        self.send_command(
            CommandBody::CreateSession {
                name: name.trim().to_string(),
            },
            cx,
        );
        self.sheet_form = None;
        self.mcp_form = None;
        self.close_overlay(window, cx);
    }

    pub(super) fn create_pinned_directory(&mut self, raw: &str, cx: &mut Context<'_, Self>) {
        self.send_command(
            CommandBody::AddPinnedDirectory {
                path: raw.to_string(),
            },
            cx,
        );
        self.sheet_form = None;
        self.mcp_form = None;
        cx.notify();
    }

    pub(super) fn add_project_directory(&mut self, raw: &str, cx: &mut Context<'_, Self>) {
        self.send_command(
            CommandBody::AddProject {
                path: raw.to_string(),
            },
            cx,
        );
        cx.notify();
    }

    pub(super) fn on_remove_pinned(&mut self, index: usize, cx: &mut Context<'_, Self>) {
        self.send_command(CommandBody::RemovePinnedDirectory { index }, cx);
        cx.notify();
    }

    pub(super) fn browse_directory(&mut self, window: &Window, cx: &mut Context<'_, Self>) {
        self.browse_directory_for(window, cx, DirectoryPickTarget::PinnedDirectory);
    }

    pub(super) fn browse_project_directory(&mut self, window: &Window, cx: &mut Context<'_, Self>) {
        self.browse_directory_for(window, cx, DirectoryPickTarget::ProjectDirectory);
    }

    fn browse_directory_for(
        &mut self,
        window: &Window,
        cx: &mut Context<'_, Self>,
        target: DirectoryPickTarget,
    ) {
        if !self.is_local_backend() {
            self.open_directory_picker(cx, target);
            return;
        }
        let options = PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Select directory".into()),
        };
        cx.spawn_in(window, async move |this, cx| {
            let receiver = match cx.update(|_window, cx| cx.prompt_for_paths(options)) {
                Ok(receiver) => receiver,
                Err(error) => {
                    eprintln!("rin: cannot open directory picker: {error}");
                    return;
                }
            };
            let paths = match receiver.await {
                Ok(Ok(Some(paths))) => paths,
                Ok(Ok(None)) => return,
                Ok(Err(error)) => {
                    eprintln!("rin: directory picker failed: {error}");
                    return;
                }
                Err(error) => {
                    eprintln!("rin: directory picker dropped: {error:?}");
                    return;
                }
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let raw = path.display().to_string();
            if this
                .update(cx, |view, cx| match target {
                    DirectoryPickTarget::PinnedDirectory => view.create_pinned_directory(&raw, cx),
                    DirectoryPickTarget::ProjectDirectory => view.add_project_directory(&raw, cx),
                })
                .is_err()
            {
                eprintln!("rin: directory picker result dropped: view closed");
            }
        })
        .detach();
    }

    fn open_directory_picker(&mut self, cx: &mut Context<'_, Self>, target: DirectoryPickTarget) {
        let backend = self.backend.clone();
        let zoom = self.zoom;
        let window_style = self.window_style;
        let main = cx.weak_entity();
        let on_confirm = Box::new(move |path: PathBuf, _window: &mut Window, cx: &mut App| {
            let raw = path.display().to_string();
            if let Some(view) = main.upgrade() {
                view.update(cx, |view, cx| match target {
                    DirectoryPickTarget::PinnedDirectory => view.create_pinned_directory(&raw, cx),
                    DirectoryPickTarget::ProjectDirectory => view.add_project_directory(&raw, cx),
                });
            }
        });
        let picker = cx
            .new(|cx| crate::picker::PickerView::new(backend, zoom, window_style, on_confirm, cx));
        self.picker = Some(picker.downgrade());
        let bounds = gpui::WindowBounds::centered(None, gpui::size(px(440.), px(560.)), cx);
        let window_decorations = if cfg!(target_os = "linux") {
            Some(match window_style {
                WindowStyle::TilingWm => gpui::WindowDecorations::Server,
                WindowStyle::Windows | WindowStyle::Mac => gpui::WindowDecorations::Client,
            })
        } else {
            None
        };
        let options = gpui::WindowOptions {
            window_bounds: Some(bounds),
            titlebar: Some(gpui::TitlebarOptions {
                title: Some("Select directory".into()),
                appears_transparent: true,
                ..Default::default()
            }),
            app_owns_titlebar_drag: true,
            window_decorations,
            window_min_size: Some(gpui::size(px(320.), px(360.))),
            ..Default::default()
        };
        let opened = cx.open_window(options, move |window, cx| {
            #[cfg(target_os = "macos")]
            window.set_native_titlebar_visibility(false);
            picker.update(cx, |picker, cx| picker.mount(window, cx));
            cx.new(|cx| gpui_component::Root::new(picker, window, cx))
        });
        opened.detach_and_log_err(cx);
    }

    pub(super) fn start_rename(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let name = self
            .sessions_root
            .as_deref()
            .and_then(|root| session_relative_path(root, &path))
            .or_else(|| {
                path.file_stem()
                    .map(|stem| stem.to_string_lossy().into_owned())
            });
        let Some(name) = name else {
            return;
        };
        // Rename renders inline in the target row, so clear a filter that hides
        // the row, open the Session section and every ancestor folder above it.
        self.collapsed_sections.remove(&SessionsSection::Session);
        let raw = self.sessions_search.read(cx).value().to_string();
        let search = SheetSearch::parse(&raw);
        if !search.allows(SessionsSection::Session)
            || !session_tree_contains(&filter_session_nodes(&self.session_tree, &search), &path)
        {
            self.sessions_search
                .update(cx, |state, cx| state.set_value("", window, cx));
        }
        if let Some(root) = self.sessions_root.as_deref() {
            let mut ancestor = path.parent();
            while let Some(dir) = ancestor {
                if dir == root || !dir.starts_with(root) {
                    break;
                }
                self.expanded_folders.insert(dir.to_path_buf());
                ancestor = dir.parent();
            }
        }
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 2)
                .default_value(name)
        });
        let subscription = cx.subscribe_in(
            &input,
            window,
            |this, _input, event: &InputEvent, window, cx| {
                this.on_sheet_form_event(event, window, cx);
            },
        );
        input.update(cx, |state, cx| state.focus(window, cx));
        self.sheet_form = Some(SheetForm {
            kind: SheetFormKind::RenameSession,
            target: Some(path),
            input,
            error: None,
            _subscription: subscription,
        });
        cx.notify();
    }

    pub(super) fn rename_session_to(
        &mut self,
        name: &str,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(path) = self
            .sheet_form
            .as_ref()
            .and_then(|form| form.target.clone())
        else {
            return;
        };
        self.send_command(
            CommandBody::RenameSession {
                path,
                name: name.trim().to_string(),
            },
            cx,
        );
        self.sheet_form = None;
        self.focus.focus(window, cx);
        cx.notify();
    }

    pub(super) fn on_move_session(&mut self, path: &Path, dir: &Path, cx: &mut Context<'_, Self>) {
        self.send_command(
            CommandBody::MoveSession {
                path: path.to_path_buf(),
                directory: dir.to_path_buf(),
            },
            cx,
        );
        self.checked_sessions.clear();
        cx.notify();
    }

    /// Opens the folder of the active session, falling back to the sessions
    /// root when no session is active.
    pub(super) fn open_session_folder(&mut self, cx: &mut Context<'_, Self>) {
        let dir = self
            .current_session
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_path_buf)
            .or_else(|| self.sessions_root.clone());
        let Some(dir) = dir else {
            self.show_error("Cannot determine the sessions directory".to_string(), cx);
            return;
        };
        if let Err(error) = open_directory(&dir) {
            self.show_error(format!("Cannot open `{}`: {error}", dir.display()), cx);
        }
    }

    pub(super) fn delete_sessions(
        &mut self,
        paths: &[PathBuf],
        _window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if paths.is_empty() {
            return;
        }
        let current = self.current_session.clone();
        let deleting_current = current
            .as_ref()
            .is_some_and(|current| paths.iter().any(|path| path == current));
        if deleting_current {
            self.commit_edit(cx);
            if self.live.is_some() {
                self.stop_stream(cx);
            }
            self.cancel_compact_stream(cx);
        }
        for path in paths {
            self.checked_sessions.remove(path);
        }
        self.send_command(
            CommandBody::DeleteSessions {
                paths: paths.to_vec(),
            },
            cx,
        );
        self.checked_sessions.clear();
        cx.notify();
    }

    pub(super) fn on_toggle_multi_select(&mut self, cx: &mut Context<'_, Self>) {
        self.multi_select = !self.multi_select;
        if self.multi_select {
            self.sheet_form = None;
        } else {
            self.checked_sessions.clear();
        }
        cx.notify();
    }

    pub(super) fn on_toggle_checked(&mut self, path: PathBuf, cx: &mut Context<'_, Self>) {
        if !self.checked_sessions.remove(&path) {
            self.checked_sessions.insert(path);
        }
        cx.notify();
    }

    pub(super) fn on_select_all_sessions(&mut self, cx: &mut Context<'_, Self>) {
        self.checked_sessions = collect_session_paths(&self.session_tree)
            .into_iter()
            .collect();
        cx.notify();
    }

    pub(super) fn on_deselect_all_sessions(&mut self, cx: &mut Context<'_, Self>) {
        self.checked_sessions.clear();
        cx.notify();
    }

    pub(super) fn render_sessions_sheet(&self, cx: &Context<'_, Self>) -> AnyElement {
        let s = Scale(self.zoom);
        let raw = self.sessions_search.read(cx).value().to_string();
        let search = SheetSearch::parse(&raw);
        let active = search.is_active();
        let directory_indices = if search.allows(SessionsSection::Directory) {
            self.pinned_dirs
                .iter()
                .enumerate()
                .filter(|(_, path)| {
                    search.matches(path) || search.matches(&display_path_label(path))
                })
                .map(|(index, _)| index)
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        let session_tree = if search.allows(SessionsSection::Session) {
            filter_session_nodes(&self.session_tree, &search)
        } else {
            Vec::new()
        };
        let mut body = div()
            .flex()
            .flex_col()
            .gap(s.px(1.))
            .px(s.px(6.))
            .pt(s.px(6.))
            .pb(s.px(10.));
        let mut any_section = false;
        if let Some(section) =
            self.render_directory_section(s, &search, active, &directory_indices, cx)
        {
            any_section = true;
            body = body.child(section);
        }
        if let Some(section) = self.render_mcp_section(s, &search, active, cx) {
            any_section = true;
            body = body.child(section);
        }
        if let Some(section) = self.render_session_section(s, &search, active, &session_tree, cx) {
            any_section = true;
            body = body.child(section);
        }
        if !any_section && active {
            body = body.child(
                div()
                    .px(s.px(10.))
                    .py(s.px(18.))
                    .text_size(s.px(11.))
                    .text_color(rgb(theme::fg_faint()))
                    .child("No matches"),
            );
        }
        let body = div()
            .id("sessions-overlay-body")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .child(body);
        let head = self.render_sessions_search_head(s, &raw, cx);
        self.render_sessions_overlay(s, head, body.into_any_element(), cx)
    }

    fn render_directory_section(
        &self,
        s: Scale,
        search: &SheetSearch,
        active: bool,
        directory_indices: &[usize],
        cx: &Context<'_, Self>,
    ) -> Option<AnyElement> {
        let directory_form = self
            .sheet_form
            .as_ref()
            .is_some_and(|form| form.kind == SheetFormKind::NewDirectory);
        let visible = directory_form
            || (search.allows(SessionsSection::Directory)
                && (!active || !directory_indices.is_empty()));
        if !visible {
            return None;
        }
        let collapsed = !active
            && self
                .collapsed_sections
                .contains(&SessionsSection::Directory);
        let mut section = div().flex().flex_col().child(self.section_head(
            s,
            SessionsSection::Directory,
            SheetSection {
                icon: icons::star(),
                name: "Directory",
                hint: Some("Drag a row into the context to associate it as a project"),
                new_tip: "New directory",
                kind: SheetFormKind::NewDirectory,
                multi: false,
            },
            collapsed,
            cx,
        ));
        if !collapsed {
            let mut inner = div().flex().flex_col().pl(s.px(12.));
            if directory_form {
                inner = inner.child(self.render_sheet_form(s, cx));
            }
            inner = inner.child(self.render_pinned_dirs(s, directory_indices, cx));
            section = section.child(inner);
        }
        Some(section.into_any_element())
    }

    fn render_mcp_section(
        &self,
        s: Scale,
        search: &SheetSearch,
        active: bool,
        cx: &Context<'_, Self>,
    ) -> Option<AnyElement> {
        let mcp_form_active = self.mcp_form.is_some();
        let mcp_matches = if search.allows(SessionsSection::Mcp) {
            self.mcp_internal
                .iter()
                .filter(|server| mcp_internal_matches(server, search))
                .count()
                + self
                    .mcp_configs
                    .iter()
                    .filter(|config| mcp_config_matches(config, search))
                    .count()
        } else {
            0
        };
        let visible = mcp_form_active
            || (search.allows(SessionsSection::Mcp) && (!active || mcp_matches > 0));
        if !visible {
            return None;
        }
        let collapsed = !active && self.collapsed_sections.contains(&SessionsSection::Mcp);
        let mut section = div().flex().flex_col().child(self.section_head(
            s,
            SessionsSection::Mcp,
            SheetSection {
                icon: icons::hard_drives(),
                name: "MCP",
                hint: Some("Drag a row into the context to add its MCP usage"),
                new_tip: "New MCP server",
                kind: SheetFormKind::NewMcp,
                multi: false,
            },
            collapsed,
            cx,
        ));
        if !collapsed {
            let mut inner = div().flex().flex_col().pl(s.px(12.));
            if mcp_form_active {
                inner = inner.child(self.render_mcp_form(s, cx));
            }
            inner = inner.child(self.render_mcp_servers(s, search, cx));
            section = section.child(inner);
        }
        Some(section.into_any_element())
    }

    fn render_session_section(
        &self,
        s: Scale,
        search: &SheetSearch,
        active: bool,
        session_tree: &[SessionNode],
        cx: &Context<'_, Self>,
    ) -> Option<AnyElement> {
        // Rename renders inline in the target row, so only a new-session form
        // belongs at the top of the section.
        let new_session_form = self
            .sheet_form
            .as_ref()
            .is_some_and(|form| form.kind == SheetFormKind::NewSession);
        let visible = new_session_form
            || (search.allows(SessionsSection::Session) && (!active || !session_tree.is_empty()));
        if !visible {
            return None;
        }
        let collapsed = !active && self.collapsed_sections.contains(&SessionsSection::Session);
        let mut section = div().flex().flex_col().child(self.section_head(
            s,
            SessionsSection::Session,
            SheetSection {
                icon: icons::chat_dots(),
                name: "Session",
                hint: None,
                new_tip: "New session",
                kind: SheetFormKind::NewSession,
                multi: true,
            },
            collapsed,
            cx,
        ));
        if !collapsed {
            let mut inner = div().flex().flex_col().pl(s.px(12.));
            if new_session_form {
                inner = inner.child(self.render_sheet_form(s, cx));
            }
            inner = inner.child(self.render_session_tree(s, session_tree, active, cx));
            section = section.child(inner);
        }
        Some(section.into_any_element())
    }

    fn render_sessions_search_head(
        &self,
        s: Scale,
        raw: &str,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let clear_color = if raw.is_empty() {
            tone(theme::fg(), 0.25)
        } else {
            tone(theme::fg(), 0.55)
        };
        let clear = with_tooltip(
            Self::small_icon_button(s, "sessions-search-clear", icons::x(), clear_color),
            "Clear search",
        )
        .on_click(cx.listener(|this, _event: &ClickEvent, window, cx| {
            this.sessions_search.update(cx, |state, cx| {
                state.set_value("", window, cx);
                state.focus(window, cx);
            });
            cx.notify();
        }));
        let search_box = div()
            .id("sessions-search-box")
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(6.))
            .flex_1()
            .min_w_0()
            .h(s.px(30.))
            .px(s.px(8.))
            .bg(rgb(theme::bg_input()))
            .border_1()
            .border_color(rgb(theme::line_popup()))
            .on_click(cx.listener(|this, _event: &ClickEvent, window, cx| {
                this.sessions_search.update(cx, |state, cx| {
                    state.focus(window, cx);
                });
            }))
            .child(
                icons::magnifying_glass()
                    .size(s.px(13.))
                    .text_color(tone(theme::fg(), 0.55)),
            )
            .child(
                Textarea::new(&self.sessions_search)
                    .appearance(false)
                    .bordered(false)
                    .flex_1()
                    .min_w_0()
                    .font_family(theme::mono(cx))
                    .text_size(s.px(11.5))
                    .line_height(s.px(20.))
                    .text_color(rgb(theme::fg_strong())),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(s.px(9.5))
                    .text_color(rgb(theme::fg_faint()))
                    .child("mcp: session: dir:"),
            )
            .child(clear);
        let close = with_tooltip(
            Self::small_icon_button(
                s,
                "sessions-overlay-close",
                icons::x(),
                tone(theme::fg(), 0.6),
            ),
            "Close (Esc)",
        )
        .on_click(cx.listener(|this, _event: &ClickEvent, window, cx| {
            this.close_overlay(window, cx);
        }));
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(6.))
            .h(s.px(46.))
            .flex_none()
            .px(s.px(8.))
            .border_b_1()
            .border_color(rgb(theme::line()))
            .child(search_box)
            .child(close)
            .into_any_element()
    }

    fn render_sessions_overlay(
        &self,
        s: Scale,
        head: AnyElement,
        body: AnyElement,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let card = div()
            .id("sessions-overlay-card")
            .occlude()
            .relative()
            .w(s.px(SESSIONS_OVERLAY_WIDTH))
            .max_w(relative(0.92))
            .h(s.px(SESSIONS_OVERLAY_HEIGHT))
            .max_h(relative(0.86))
            .flex()
            .flex_col()
            .bg(rgb(theme::bg_popup()))
            .border_1()
            .border_color(rgb(theme::line_popup()))
            .child(head)
            .child(body)
            .child(self.render_sessions_footer(s, cx));
        let backdrop = Self::render_sessions_backdrop(cx);
        let closing = self.sessions_closing;
        let backdrop = backdrop.with_animation(
            if closing {
                "sessions-overlay-backdrop-exit"
            } else {
                "sessions-overlay-backdrop-enter"
            },
            Animation::new(SESSIONS_OVERLAY_FADE).with_easing(ease_out_quint()),
            move |this, delta| {
                if closing {
                    this.opacity(1. - delta)
                } else {
                    this.opacity(delta)
                }
            },
        );
        let card = card.with_animation(
            if closing {
                "sessions-overlay-card-exit"
            } else {
                "sessions-overlay-card-enter"
            },
            Animation::new(SESSIONS_OVERLAY_FADE).with_easing(ease_out_quint()),
            move |this, delta| {
                if closing {
                    this.opacity(1. - delta)
                        .top(s.px(-SESSIONS_OVERLAY_TRAVEL) * delta)
                } else {
                    this.opacity(delta)
                        .top(s.px(SESSIONS_OVERLAY_TRAVEL) * (delta - 1.))
                }
            },
        );
        div()
            .id("sessions-overlay")
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .bottom_0()
            .flex()
            .items_center()
            .justify_center()
            .child(backdrop)
            .child(card)
            .into_any_element()
    }

    fn render_sessions_backdrop(cx: &Context<'_, Self>) -> Stateful<Div> {
        div()
            .id("sessions-overlay-backdrop")
            .occlude()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .bottom_0()
            .bg(theme::scrim(0.45))
            .on_click(cx.listener(|this, _event: &ClickEvent, window, cx| {
                this.close_overlay(window, cx);
            }))
            .on_drop(cx.listener(|this, drag: &DirectoryDrag, _window, cx| {
                this.on_add_project(&drag.path, cx);
            }))
            .on_drop(cx.listener(|this, drag: &McpDrag, _window, cx| {
                this.on_add_mcp(&drag.name, cx);
            }))
    }

    fn section_new_button(
        &self,
        s: Scale,
        section: &SheetSection,
        cx: &Context<'_, Self>,
    ) -> Stateful<Div> {
        let active = match section.kind {
            SheetFormKind::NewMcp => self.mcp_form.is_some(),
            kind => self
                .sheet_form
                .as_ref()
                .is_some_and(|form| form.kind == kind),
        };
        let kind = section.kind;
        with_tooltip(
            div()
                .id(SharedString::from(format!("sec-new-{}", section.name)))
                .size(s.px(20.))
                .flex()
                .items_center()
                .justify_center()
                .flex_none()
                .rounded(s.px(4.))
                .cursor_pointer()
                .when(active, |button| button.bg(rgb(theme::bg_hover())))
                .hover(|style| style.bg(rgb(theme::bg_hover())))
                .on_click(cx.listener(move |this, _event: &ClickEvent, window, cx| {
                    this.on_toggle_sheet_form(kind, window, cx);
                }))
                .child(
                    icons::plus()
                        .size(s.px(11.))
                        .text_color(tone(theme::fg(), 0.55)),
                ),
            section.new_tip,
        )
    }

    pub(super) fn section_head(
        &self,
        s: Scale,
        section_id: SessionsSection,
        section: SheetSection,
        collapsed: bool,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let new_button = self.section_new_button(s, &section, cx);
        let caret = if collapsed {
            icons::caret_right()
        } else {
            icons::caret_down()
        };
        let toggle = div()
            .id(SharedString::from(format!("sec-toggle-{}", section.name)))
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(5.))
            .flex_1()
            .min_w_0()
            .cursor_pointer()
            .on_click(cx.listener(move |this, _event: &ClickEvent, _window, cx| {
                this.on_toggle_section(section_id, cx);
            }))
            .child(caret.size(s.px(10.)).text_color(tone(theme::fg(), 0.55)))
            .child(
                section
                    .icon
                    .size(s.px(10.))
                    .text_color(tone(theme::fg(), 0.55)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(s.px(10.5))
                    .child(section.name),
            );
        let mut row = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(4.))
            .pt(s.px(4.))
            .pb(s.px(3.))
            .pl(s.px(4.))
            .pr(s.px(4.))
            .text_color(rgb(theme::fg_dim()))
            .child(toggle);
        if let Some(hint) = section.hint {
            row = row.child(with_tooltip(
                div()
                    .id(SharedString::from(format!("sec-hint-{}", section.name)))
                    .flex()
                    .flex_none()
                    .size(s.px(22.))
                    .items_center()
                    .justify_center()
                    .child(
                        icons::info()
                            .size(s.px(10.))
                            .text_color(tone(theme::fg(), 0.5)),
                    ),
                hint,
            ));
        }
        if section.multi {
            let color: Hsla = if self.multi_select {
                rgb(theme::accent()).into()
            } else {
                tone(theme::fg(), 0.55)
            };
            let toggle = with_tooltip(
                Self::small_icon_button(s, "sessions-multi", icons::list_checks(), color)
                    .when(self.multi_select, |button| {
                        button.bg(rgb(theme::bg_hover()))
                    }),
                "Select multiple sessions",
            )
            .on_click(cx.listener(|this, _event: &ClickEvent, _window, cx| {
                this.on_toggle_multi_select(cx);
            }));
            row = row.child(toggle);
        }
        row.child(new_button).into_any_element()
    }

    pub(super) fn render_sheet_form(&self, s: Scale, cx: &Context<'_, Self>) -> AnyElement {
        let Some(form) = self.sheet_form.as_ref() else {
            return div().into_any_element();
        };
        let mono = theme::mono(cx);
        let field = Textarea::new(&form.input)
            .appearance(false)
            .bordered(false)
            .w_full()
            .font_family(mono)
            .text_size(s.px(11.))
            .line_height(s.px(20.))
            .text_color(rgb(theme::fg_strong()));
        let confirm = with_tooltip(
            Self::small_icon_button(
                s,
                "sheet-form-save",
                icons::check(),
                rgb(theme::accent()).into(),
            ),
            "Create",
        )
        .on_click(cx.listener(|this, _event: &ClickEvent, window, cx| {
            this.submit_sheet_form(window, cx);
        }));
        let cancel = with_tooltip(
            Self::small_icon_button(s, "sheet-form-cancel", icons::x(), tone(theme::fg(), 0.6)),
            "Cancel",
        )
        .on_click(cx.listener(|this, _event: &ClickEvent, _window, cx| {
            this.sheet_form = None;
            cx.notify();
        }));
        let browse = with_tooltip(
            Self::small_icon_button(
                s,
                "sheet-form-browse",
                icons::folder_open(),
                tone(theme::fg(), 0.6),
            ),
            "Choose folder",
        )
        .on_click(cx.listener(|this, _event: &ClickEvent, window, cx| {
            this.browse_directory(window, cx);
        }));
        let mut column = div()
            .flex()
            .flex_col()
            .gap(s.px(2.))
            .mx(s.px(4.))
            .mb(s.px(4.))
            .p(s.px(6.))
            .rounded(s.px(4.))
            .bg(rgb(theme::bg_input()))
            .border_1()
            .border_color(rgb(theme::line_focus()))
            .child(field)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_end()
                    .gap(s.px(2.))
                    .when(form.kind == SheetFormKind::NewDirectory, |row| {
                        row.child(browse)
                    })
                    .child(cancel)
                    .child(confirm),
            );
        if let Some(error) = form.error.as_deref() {
            column = column.child(
                div()
                    .text_size(s.px(10.5))
                    .text_color(tone(theme::red(), 0.95))
                    .child(error.to_string()),
            );
        }
        column.into_any_element()
    }

    pub(super) fn render_mcp_form(&self, s: Scale, cx: &Context<'_, Self>) -> AnyElement {
        let Some(form) = self.mcp_form.as_ref() else {
            return div().into_any_element();
        };
        let mono = theme::mono(cx);
        let labeled = |label: &'static str, input: &Entity<TextareaState>| {
            div()
                .flex()
                .flex_col()
                .gap(s.px(1.))
                .child(
                    div()
                        .text_size(s.px(9.5))
                        .text_color(tone(theme::fg(), 0.5))
                        .child(label),
                )
                .child(
                    Textarea::new(input)
                        .appearance(false)
                        .bordered(false)
                        .w_full()
                        .font_family(mono.clone())
                        .text_size(s.px(11.))
                        .line_height(s.px(18.))
                        .text_color(rgb(theme::fg_strong())),
                )
        };
        let save_tip = if form.editing.is_some() {
            "Save"
        } else {
            "Create"
        };
        let confirm = with_tooltip(
            Self::small_icon_button(
                s,
                "mcp-form-save",
                icons::check(),
                rgb(theme::accent()).into(),
            ),
            save_tip,
        )
        .on_click(cx.listener(|this, _event: &ClickEvent, _window, cx| {
            this.submit_mcp_form(cx);
        }));
        let cancel = with_tooltip(
            Self::small_icon_button(s, "mcp-form-cancel", icons::x(), tone(theme::fg(), 0.6)),
            "Cancel",
        )
        .on_click(cx.listener(|this, _event: &ClickEvent, _window, cx| {
            this.mcp_form = None;
            cx.notify();
        }));
        let mut column = div()
            .flex()
            .flex_col()
            .gap(s.px(4.))
            .mx(s.px(4.))
            .mb(s.px(4.))
            .p(s.px(6.))
            .rounded(s.px(4.))
            .bg(rgb(theme::bg_input()))
            .border_1()
            .border_color(rgb(theme::line_focus()))
            .child(labeled("Name", &form.name))
            .child(labeled("Address", &form.url))
            .child(labeled("Start command", &form.start))
            .child(labeled("Stop command", &form.stop))
            .child(labeled("Process name", &form.process))
            .child(labeled("Working directory", &form.cwd))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_end()
                    .gap(s.px(2.))
                    .child(cancel)
                    .child(confirm),
            );
        if let Some(error) = form.error.as_deref() {
            column = column.child(
                div()
                    .text_size(s.px(10.5))
                    .text_color(tone(theme::red(), 0.95))
                    .child(error.to_string()),
            );
        }
        column.into_any_element()
    }

    pub(super) fn render_mcp_servers(
        &self,
        s: Scale,
        search: &SheetSearch,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let mut rows: Vec<AnyElement> = self
            .mcp_internal
            .iter()
            .enumerate()
            .filter(|(_, server)| mcp_internal_matches(server, search))
            .map(|(index, server)| Self::render_internal_mcp_row(s, index, server, cx))
            .collect();
        rows.extend(
            self.mcp_configs
                .iter()
                .enumerate()
                .filter(|(_, config)| mcp_config_matches(config, search))
                .map(|(index, config)| {
                    let status = self
                        .mcp_status
                        .get(&config.name)
                        .copied()
                        .unwrap_or(McpStatus::Starting);
                    Self::render_mcp_config_row(s, index, config, status, cx)
                }),
        );
        div().flex().flex_col().children(rows).into_any_element()
    }

    pub(super) fn render_internal_mcp_row(
        s: Scale,
        index: usize,
        server: &InternalMcpSummary,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let mono = theme::mono(cx);
        let group = SharedString::from(format!("mcp-internal-{index}"));
        let row = div()
            .id(view_id("mcp-internal", index, 0))
            .group(group)
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(6.))
            .pl(s.px(4.))
            .pr(s.px(4.))
            .py(s.px(4.))
            .h(s.px(30.))
            .rounded(s.px(4.))
            .hover(|style| style.bg(rgb(theme::bg_hover())))
            .child(
                icons::dots_six_vertical()
                    .size(s.px(10.))
                    .text_color(tone(theme::fg(), 0.35)),
            )
            .child(mcp_status_icon(
                s,
                icons::hard_drives(),
                McpStatus::Connected,
            ))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(s.px(5.))
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_family(mono.clone())
                            .text_size(s.px(10.5))
                            .text_color(rgb(theme::fg_dim()))
                            .child(server.name.clone()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .px(s.px(3.))
                            .py(px(0.))
                            .rounded(s.px(2.))
                            .border_1()
                            .border_color(tone(theme::fg(), 0.16))
                            .font_family(mono)
                            .text_size(s.px(7.))
                            .line_height(s.px(9.))
                            .text_color(tone(theme::fg(), 0.5))
                            .child("INTERNAL"),
                    ),
            );
        let name = server.name.clone();
        let row = row.on_drag(McpDrag { name }, |drag, _offset, _window, cx| {
            let name = drag.name.clone();
            cx.new(move |_| McpDragPreview { name })
        });
        with_tooltip(
            row,
            "Built-in MCP server, connected. Drag into the context to add its MCP usage",
        )
        .into_any_element()
    }

    pub(super) fn render_mcp_config_row(
        s: Scale,
        index: usize,
        config: &McpConfig,
        status: McpStatus,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let mono = theme::mono(cx);
        let group = SharedString::from(format!("mcp-server-{index}"));
        let edit_name = config.name.clone();
        let delete_name = config.name.clone();
        let edit = Self::small_icon_button(
            s,
            view_id("mcp-edit", index, 0),
            icons::pencil_simple(),
            tone(theme::fg(), 0.55),
        )
        .opacity(0.)
        .group_hover(group.clone(), |style| style.opacity(1.))
        .on_click(cx.listener(move |this, _event: &ClickEvent, window, cx| {
            this.on_edit_mcp(&edit_name, window, cx);
        }));
        let remove = Self::small_icon_button(
            s,
            view_id("mcp-remove", index, 0),
            icons::x(),
            tone(theme::fg(), 0.4),
        )
        .opacity(0.)
        .group_hover(group.clone(), |style| style.opacity(1.))
        .on_click(cx.listener(move |this, _event: &ClickEvent, _window, cx| {
            this.on_delete_mcp(&delete_name, cx);
        }));
        let stop = config
            .process
            .as_deref()
            .is_some_and(|process| !process.trim().is_empty())
            .then(|| {
                let stop_name = config.name.clone();
                let button = Self::small_icon_button(
                    s,
                    view_id("mcp-stop", index, 0),
                    icons::power(),
                    tone(theme::red(), 0.8),
                )
                .opacity(0.)
                .group_hover(group.clone(), |style| style.opacity(1.))
                .on_click(cx.listener(
                    move |this, _event: &ClickEvent, _window, cx| {
                        this.on_stop_mcp(&stop_name, cx);
                    },
                ));
                with_tooltip(button, "Stop process")
            });
        let row = div()
            .id(view_id("mcp-server", index, 0))
            .group(group)
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(2.))
            .pl(s.px(4.))
            .pr(s.px(4.))
            .py(s.px(4.))
            .h(s.px(30.))
            .rounded(s.px(4.))
            .hover(|style| style.bg(rgb(theme::bg_hover())))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(s.px(6.))
                    .flex_1()
                    .min_w_0()
                    .cursor_pointer()
                    .child(
                        icons::dots_six_vertical()
                            .size(s.px(10.))
                            .text_color(tone(theme::fg(), 0.35)),
                    )
                    .child(mcp_status_icon(s, icons::hard_drives(), status))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(mono)
                            .text_size(s.px(10.5))
                            .text_color(rgb(theme::fg_dim()))
                            .child(config.name.clone()),
                    ),
            )
            .child(edit)
            .child(remove)
            .when_some(stop, gpui::ParentElement::child);
        let drag_name = config.name.clone();
        let row = row.on_drag(McpDrag { name: drag_name }, |drag, _offset, _window, cx| {
            let name = drag.name.clone();
            cx.new(move |_| McpDragPreview { name })
        });
        with_tooltip(row, mcp_status_tip(status)).into_any_element()
    }

    pub(super) fn render_pinned_dirs(
        &self,
        s: Scale,
        indices: &[usize],
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        if self.pinned_dirs.is_empty() {
            return div()
                .px(s.px(14.))
                .py(s.px(6.))
                .text_size(s.px(10.5))
                .text_color(rgb(theme::fg_faint()))
                .child("No pinned directories")
                .into_any_element();
        }
        let mono = theme::mono(cx);
        let rows = indices.iter().map(|&index| {
            let path = &self.pinned_dirs[index];
            let icon = icons::desktop();
            let row_group = SharedString::from(format!("pinned-dir-{index}"));
            let click_area = div()
                .flex()
                .flex_row()
                .items_center()
                .gap(s.px(6.))
                .flex_1()
                .min_w_0()
                .cursor_pointer()
                .child(
                    icons::dots_six_vertical()
                        .size(s.px(10.))
                        .text_color(tone(theme::fg(), 0.35)),
                )
                .child(icon.size(s.px(12.)).text_color(tone(theme::fg(), 0.55)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis_start()
                        .font_family(mono.clone())
                        .text_size(s.px(10.5))
                        .text_color(rgb(theme::fg_dim()))
                        .child(SharedString::from(display_path_label(path))),
                );
            let remove = Self::small_icon_button(
                s,
                view_id("pinned-remove", index, 0),
                icons::x(),
                tone(theme::fg(), 0.4),
            )
            .opacity(0.)
            .group_hover(row_group.clone(), |style| style.opacity(1.))
            .on_click(cx.listener(move |this, _event: &ClickEvent, _window, cx| {
                this.on_remove_pinned(index, cx);
            }));
            let row = div()
                .id(("pinned-dir", index))
                .group(row_group)
                .flex()
                .flex_row()
                .items_center()
                .gap(s.px(2.))
                .pl(s.px(4.))
                .pr(s.px(2.))
                .py(s.px(4.))
                .rounded(s.px(4.))
                .hover(|style| style.bg(rgb(theme::bg_hover())))
                .child(click_area)
                .child(remove);
            let row = row.on_drag(
                DirectoryDrag { path: path.clone() },
                |drag, _offset, _window, cx| {
                    let path = drag.path.clone();
                    cx.new(move |_| DirectoryDragPreview { path })
                },
            );
            with_tooltip(row, "Drag into the context to associate as a project").into_any_element()
        });
        div().flex().flex_col().children(rows).into_any_element()
    }

    pub(super) fn render_session_tree(
        &self,
        s: Scale,
        nodes: &[SessionNode],
        expand_all: bool,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        if nodes.is_empty() {
            return div()
                .px(s.px(14.))
                .py(s.px(6.))
                .text_size(s.px(10.5))
                .text_color(rgb(theme::fg_faint()))
                .child("No sessions")
                .into_any_element();
        }
        let Some(root) = self.sessions_root.clone() else {
            return self.render_session_nodes(s, nodes, expand_all, cx);
        };
        div()
            .id("session-tree-drop")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .on_drop(cx.listener(move |this, drag: &SessionDrag, _window, cx| {
                this.on_move_session(&drag.path, &root, cx);
            }))
            .drag_over::<SessionDrag>(|style, _drag, _window, _cx| {
                style.bg(tone(theme::accent(), 0.04))
            })
            .child(self.render_session_nodes(s, nodes, expand_all, cx))
            .into_any_element()
    }

    pub(super) fn render_session_nodes(
        &self,
        s: Scale,
        nodes: &[SessionNode],
        expand_all: bool,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let items = nodes.iter().map(|node| match node {
            SessionNode::Session(file) => self.session_row(s, file, cx),
            SessionNode::Folder(folder) => {
                let collapsed = !expand_all && !self.expanded_folders.contains(&folder.path);
                let caret = if collapsed {
                    icons::caret_right()
                } else {
                    icons::caret_down()
                };
                let path = folder.path.clone();
                let folder_row = div()
                    .id(SharedString::from(format!(
                        "tree-folder-{}",
                        folder.path.display()
                    )))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(s.px(6.))
                    .h(s.px(30.))
                    .pl(s.px(4.))
                    .pr(s.px(4.))
                    .rounded(s.px(4.))
                    .cursor_pointer()
                    .font_family(theme::mono(cx))
                    .text_size(s.px(10.5))
                    .text_color(rgb(theme::fg_dim()))
                    .hover(|style| style.bg(rgb(theme::bg_hover())))
                    .on_click(cx.listener(move |this, _event: &ClickEvent, _window, cx| {
                        this.on_toggle_folder(path.clone(), cx);
                    }))
                    .child(caret.size(s.px(10.)).text_color(tone(theme::fg(), 0.55)))
                    .child(
                        icons::folder_simple()
                            .size(s.px(12.))
                            .text_color(tone(theme::fg(), 0.55)),
                    )
                    .child(div().min_w_0().truncate().child(folder.name.clone()));
                let drop_dir = folder.path.clone();
                let folder_row = folder_row
                    .on_drop(cx.listener(move |this, drag: &SessionDrag, _window, cx| {
                        this.on_move_session(&drag.path, &drop_dir, cx);
                    }))
                    .drag_over::<SessionDrag>(|style, _drag, _window, _cx| {
                        style.bg(tone(theme::accent(), 0.16))
                    });
                let mut branch = div().flex().flex_col().child(folder_row);
                if !collapsed {
                    branch = branch.child(div().pl(s.px(14.)).child(self.render_session_nodes(
                        s,
                        &folder.children,
                        expand_all,
                        cx,
                    )));
                }
                branch.into_any_element()
            }
        });
        div().flex().flex_col().children(items).into_any_element()
    }

    pub(super) fn render_sessions_footer(&self, s: Scale, cx: &Context<'_, Self>) -> AnyElement {
        let has_checked = !self.checked_sessions.is_empty();
        let delete = with_tooltip(
            Self::small_icon_button(
                s,
                "sessions-delete",
                icons::trash(),
                if has_checked {
                    tone(theme::red(), 0.9)
                } else {
                    tone(theme::fg(), 0.3)
                },
            ),
            "Delete selected",
        );
        let delete = if has_checked {
            delete.on_click(cx.listener(|this, _event: &ClickEvent, window, cx| {
                let paths: Vec<PathBuf> = this.checked_sessions.iter().cloned().collect();
                this.delete_sessions(&paths, window, cx);
            }))
        } else {
            delete
        };
        let select_all = with_tooltip(
            Self::small_icon_button(
                s,
                "sessions-select-all",
                icons::checks(),
                tone(theme::fg(), 0.6),
            ),
            "Select all",
        )
        .on_click(cx.listener(|this, _event: &ClickEvent, _window, cx| {
            this.on_select_all_sessions(cx);
        }));
        let select_none = with_tooltip(
            Self::small_icon_button(
                s,
                "sessions-select-none",
                icons::square(),
                tone(theme::fg(), 0.6),
            ),
            "Deselect all",
        )
        .on_click(cx.listener(|this, _event: &ClickEvent, _window, cx| {
            this.on_deselect_all_sessions(cx);
        }));
        let open_folder = with_tooltip(
            Self::small_icon_button(
                s,
                "sessions-open-folder",
                icons::folder_open(),
                tone(theme::fg(), 0.6),
            ),
            "Open session folder",
        )
        .on_click(cx.listener(|this, _event: &ClickEvent, _window, cx| {
            this.open_session_folder(cx);
        }));
        let left = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(2.))
            .child(open_folder)
            .when(self.multi_select, |row| row.child(delete));
        let right = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(2.))
            .when(self.multi_select, |row| {
                row.child(select_all).child(select_none)
            });
        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .flex_none()
            .h(s.px(32.))
            .px(s.px(8.))
            .border_t_1()
            .border_color(rgb(theme::line()))
            .child(left)
            .child(right)
            .into_any_element()
    }

    pub(super) fn session_row(
        &self,
        s: Scale,
        file: &SessionFile,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let renaming = self.sheet_form.as_ref().is_some_and(|form| {
            form.kind == SheetFormKind::RenameSession
                && form.target.as_deref() == Some(file.path.as_path())
        });
        if renaming {
            return self.render_rename_row(s, cx);
        }
        let active = self.current_session.as_deref() == Some(file.path.as_path());
        let occupied = self
            .shared
            .occupied_by_other(&file.path, self.window_id);
        let checked = self.checked_sessions.contains(&file.path);
        let path = file.path.clone();
        let open_path = file.path.clone();
        let group = SharedString::from(format!("session-row-{}", file.path.display()));
        let row = div()
            .id(SharedString::from(format!(
                "session-{}",
                file.path.display()
            )))
            .group(group.clone())
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(6.))
            .h(s.px(30.))
            .pl(s.px(4.))
            .pr(s.px(4.))
            .rounded(s.px(4.))
            .when(!occupied, gpui::Styled::cursor_pointer)
            .font_family(theme::mono(cx))
            .text_size(s.px(10.5))
            .text_color(rgb(theme::fg_dim()))
            .when(occupied, |row| row.opacity(0.45))
            .when(self.multi_select && checked, |row| {
                row.bg(tone(theme::accent(), 0.16))
            })
            .when(!self.multi_select && active, |row| {
                row.bg(tone(theme::accent(), 0.13))
            })
            .when(!(occupied || active || (self.multi_select && checked)), |row| {
                row.hover(|style| style.bg(rgb(theme::bg_hover())))
            })
            .on_click(cx.listener(move |this, _event: &ClickEvent, window, cx| {
                if occupied {
                    return;
                }
                if this.multi_select {
                    this.on_toggle_checked(path.clone(), cx);
                } else {
                    this.open_session(open_path.clone(), window, cx);
                }
            }));
        if self.multi_select {
            let icon = if checked {
                icons::check_square_fill()
            } else {
                icons::square()
            };
            return row
                .child(icon.size(s.px(13.)).text_color(if checked {
                    rgb(theme::accent()).into()
                } else {
                    tone(theme::fg(), 0.55)
                }))
                .child(div().min_w_0().truncate().child(file.name.clone()))
                .into_any_element();
        }
        let actions = self.session_row_actions(s, file, group, cx);
        let leading = self.session_row_leading(s, file, cx);
        let drop_dir = file.path.parent().map(Path::to_path_buf);
        let row = row
            .on_drag(
                SessionDrag {
                    path: file.path.clone(),
                },
                |drag, _offset, _window, cx| {
                    let name = drag
                        .path
                        .file_stem()
                        .map_or_else(String::new, |stem| stem.to_string_lossy().into_owned());
                    cx.new(move |_| SessionDragPreview { name })
                },
            )
            .when_some(drop_dir, |row, dir| {
                row.on_drop(cx.listener(move |this, drag: &SessionDrag, _window, cx| {
                    this.on_move_session(&drag.path, &dir, cx);
                }))
                .drag_over::<SessionDrag>(|style, _drag, _window, _cx| {
                    style.bg(tone(theme::accent(), 0.12))
                })
            });
        row.child(leading)
            .child(div().flex_1().min_w_0().truncate().child(file.name.clone()))
            .child(actions)
            .into_any_element()
    }

    pub(super) fn session_row_leading(
        &self,
        s: Scale,
        file: &SessionFile,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        if self.live.is_some() && self.current_session.as_deref() == Some(file.path.as_path()) {
            let pause_path = file.path.clone();
            return with_tooltip(
                div()
                    .id(SharedString::from(format!(
                        "session-pause-{}",
                        file.path.display()
                    )))
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _event: &ClickEvent, _window, cx| {
                        cx.stop_propagation();
                        if this.current_session.as_deref() == Some(pause_path.as_path()) {
                            this.send_command(CommandBody::Stop, cx);
                        }
                    }))
                    .child(
                        icons::pause_fill()
                            .size(s.px(12.))
                            .text_color(rgb(theme::red())),
                    ),
                "Pause session",
            )
            .into_any_element();
        }
        icons::chat_dots()
            .size(s.px(12.))
            .text_color(tone(theme::fg(), 0.55))
            .into_any_element()
    }

    pub(super) fn session_row_actions(
        &self,
        s: Scale,
        file: &SessionFile,
        group: SharedString,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        if self
            .shared
            .occupied_by_other(&file.path, self.window_id)
        {
            return div().into_any_element();
        }
        let rename_path = file.path.clone();
        let delete_path = file.path.clone();
        let open = (!self.shared.occupied(&file.path)).then(|| {
            let open_path = file.path.clone();
            with_tooltip(
                Self::small_icon_button(
                    s,
                    SharedString::from(format!("session-open-window-{}", file.path.display())),
                    icons::arrow_square_out(),
                    tone(theme::fg(), 0.5),
                )
                .size(s.px(18.))
                .opacity(0.)
                .group_hover(group.clone(), |style| style.opacity(1.)),
                "Open in new window",
            )
            .on_click(cx.listener(move |this, _event: &ClickEvent, _window, cx| {
                cx.stop_propagation();
                this.open_session_in_new_window(open_path.clone(), cx);
            }))
            .into_any_element()
        });
        let rename = with_tooltip(
            Self::small_icon_button(
                s,
                SharedString::from(format!("session-rename-{}", file.path.display())),
                icons::pencil_simple(),
                tone(theme::fg(), 0.5),
            )
            .size(s.px(18.))
            .opacity(0.)
            .group_hover(group.clone(), |style| style.opacity(1.)),
            "Rename (F2)",
        )
        .on_click(cx.listener(move |this, _event: &ClickEvent, window, cx| {
            cx.stop_propagation();
            this.start_rename(rename_path.clone(), window, cx);
        }));
        let delete = with_tooltip(
            Self::small_icon_button(
                s,
                SharedString::from(format!("session-delete-{}", file.path.display())),
                icons::trash(),
                tone(theme::fg(), 0.5),
            )
            .size(s.px(18.))
            .opacity(0.)
            .group_hover(group, |style| style.opacity(1.)),
            "Delete (Del)",
        )
        .on_click(cx.listener(move |this, _event: &ClickEvent, window, cx| {
            cx.stop_propagation();
            this.delete_sessions(std::slice::from_ref(&delete_path), window, cx);
        }));
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(1.))
            .when_some(open, gpui::ParentElement::child)
            .child(rename)
            .child(delete)
            .into_any_element()
    }

    pub(super) fn render_rename_row(&self, s: Scale, cx: &Context<'_, Self>) -> AnyElement {
        let Some(form) = self.sheet_form.as_ref() else {
            return div().into_any_element();
        };
        let mono = theme::mono(cx);
        let field = Textarea::new(&form.input)
            .appearance(false)
            .bordered(false)
            .w_full()
            .font_family(mono)
            .text_size(s.px(11.))
            .line_height(s.px(20.))
            .text_color(rgb(theme::fg_strong()));
        let confirm = with_tooltip(
            Self::small_icon_button(
                s,
                "rename-save",
                icons::check(),
                rgb(theme::accent()).into(),
            ),
            "Rename",
        )
        .on_click(cx.listener(|this, _event: &ClickEvent, window, cx| {
            this.submit_sheet_form(window, cx);
        }));
        let cancel = with_tooltip(
            Self::small_icon_button(s, "rename-cancel", icons::x(), tone(theme::fg(), 0.6)),
            "Cancel",
        )
        .on_click(cx.listener(|this, _event: &ClickEvent, window, cx| {
            this.sheet_form = None;
            this.focus.focus(window, cx);
            cx.notify();
        }));
        let mut column = div()
            .flex()
            .flex_col()
            .gap(s.px(2.))
            .mx(s.px(4.))
            .my(s.px(1.))
            .p(s.px(4.))
            .rounded(s.px(4.))
            .bg(rgb(theme::bg_input()))
            .border_1()
            .border_color(rgb(theme::line_focus()))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(s.px(2.))
                    .child(div().flex_1().min_w_0().child(field))
                    .child(cancel)
                    .child(confirm),
            );
        if let Some(error) = form.error.as_deref() {
            column = column.child(
                div()
                    .text_size(s.px(10.5))
                    .text_color(tone(theme::red(), 0.95))
                    .child(error.to_string()),
            );
        }
        column.into_any_element()
    }

    pub(super) fn sheet_frame(
        s: Scale,
        width: Pixels,
        icon: Svg,
        title: &'static str,
        body: AnyElement,
        footer: Option<AnyElement>,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let close = with_tooltip(
            Self::small_icon_button(s, "sheet-overlay-close", icons::x(), tone(theme::fg(), 0.6)),
            "Close",
        )
        .on_click(cx.listener(|this, _event: &ClickEvent, window, cx| {
            this.close_overlay(window, cx);
        }));
        let head = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(6.))
            .h(s.px(38.))
            .flex_none()
            .pl(s.px(10.))
            .pr(s.px(6.))
            .border_b_1()
            .border_color(rgb(theme::line()))
            .child(icon.size(s.px(15.)).text_color(tone(theme::fg(), 0.6)))
            .child(
                div()
                    .flex_1()
                    .text_size(s.px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(theme::fg_strong()))
                    .child(title),
            )
            .child(close);
        let body = div()
            .id("sheet-body")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .pt(s.px(6.))
            .pb(s.px(10.))
            .px(s.px(4.))
            .child(body);
        let mut card = div()
            .id("sheet-overlay-card")
            .occlude()
            .relative()
            .w(width)
            .max_w(relative(0.92))
            .h(s.px(SESSIONS_OVERLAY_HEIGHT))
            .max_h(relative(0.86))
            .flex()
            .flex_col()
            .bg(rgb(theme::bg_popup()))
            .border_1()
            .border_color(rgb(theme::line_popup()))
            .child(head)
            .child(body);
        if let Some(footer) = footer {
            card = card.child(footer);
        }
        let backdrop = div()
            .id("sheet-overlay-backdrop")
            .occlude()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .bottom_0()
            .bg(theme::scrim(0.45))
            .on_click(cx.listener(|this, _event: &ClickEvent, window, cx| {
                this.close_overlay(window, cx);
            }));
        let card = card.with_animation(
            "sheet-overlay-enter",
            Animation::new(SESSIONS_OVERLAY_FADE).with_easing(ease_out_quint()),
            move |this, delta| {
                this.opacity(delta)
                    .top(s.px(SESSIONS_OVERLAY_TRAVEL) * (delta - 1.))
            },
        );
        div()
            .id("sheet-overlay")
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .bottom_0()
            .flex()
            .items_center()
            .justify_center()
            .child(backdrop)
            .child(card)
            .into_any_element()
    }
}
