//! Read-only directory picker window backed by the connected backend.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use gpui::{
    AnyElement, App, ClickEvent, Context, Div, FocusHandle, Focusable, FontWeight, Hsla,
    InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement as _, Render, SharedString, Stateful,
    StatefulInteractiveElement as _, Styled as _, Svg, Window, WindowControlArea, div,
    prelude::FluentBuilder as _, px, rgb,
};
use gpui_component::InteractiveElementExt as _;
use gpui_component::tooltip::Tooltip;
use rin_core::{
    CommandBody, DirectoryEntry, DirectoryEntryKind, DirectoryView, WindowStyle, ZOOM_MAX, ZOOM_MIN,
};

use crate::client::BackendClient;
use crate::icons;
use crate::theme;
use crate::theme::tone;

/// Name of the synthetic entry that navigates to the parent directory.
const PARENT_ENTRY: &str = "..";

/// One action of a self-drawn window control.
#[derive(Clone, Copy, PartialEq, Eq)]
enum WindowAction {
    Minimize,
    Maximize,
    Close,
}

fn with_tooltip(button: Stateful<Div>, text: &'static str) -> Stateful<Div> {
    button.tooltip(move |window, cx| Tooltip::new(text).build(window, cx))
}

/// Callback invoked with the chosen directory when the user confirms a pick.
pub type ConfirmHandler = Box<dyn Fn(PathBuf, &mut Window, &mut App) + 'static>;

/// Request identifier source shared by every picker window in the process.
static NEXT_REQUEST: AtomicU32 = AtomicU32::new(1);

fn next_request() -> u32 {
    NEXT_REQUEST.fetch_add(1, Ordering::Relaxed).max(1)
}

/// Blueprint pixel lengths scaled by the current zoom factor.
#[derive(Clone, Copy)]
struct Scale(f32);

impl Scale {
    fn px(self, value: f32) -> gpui::Pixels {
        px(value * self.0)
    }
}

/// What a click on one listing row does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EntryClick {
    /// Files are shown but never selectable.
    Ignore,
    /// A normal directory becomes the selected row.
    Select,
    /// A link to a directory enters its target directly.
    Enter,
}

fn entry_click(entry: &DirectoryEntry) -> EntryClick {
    if entry.name == PARENT_ENTRY {
        return EntryClick::Enter;
    }
    match (entry.kind, entry.is_link) {
        (DirectoryEntryKind::File, _) => EntryClick::Ignore,
        (DirectoryEntryKind::Dir, true) => EntryClick::Enter,
        (DirectoryEntryKind::Dir, false) => EntryClick::Select,
    }
}

/// Adds the synthetic parent entry at the top of a listing.
fn prepend_parent_entry(entries: &mut Vec<DirectoryEntry>, parent: Option<&Path>) {
    if let Some(parent) = parent {
        entries.insert(
            0,
            DirectoryEntry {
                name: PARENT_ENTRY.to_string(),
                path: parent.to_path_buf(),
                kind: DirectoryEntryKind::Dir,
                is_link: false,
            },
        );
    }
}

/// Splits an absolute backend path into clickable ancestor levels.
fn path_crumbs(path: &Path) -> Vec<(String, PathBuf)> {
    use std::path::Component;
    let mut crumbs = Vec::new();
    let mut collected = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(_) | Component::ParentDir => {
                collected.push(component.as_os_str());
            }
            Component::RootDir => {
                collected.push(component.as_os_str());
                // A drive prefix alone is not an absolute directory, so the root
                // crumb is emitted once the root separator joins it.
                crumbs.push((collected.display().to_string(), collected.clone()));
            }
            Component::CurDir => {}
            Component::Normal(part) => {
                collected.push(part);
                crumbs.push((part.to_string_lossy().into_owned(), collected.clone()));
            }
        }
    }
    crumbs
}

/// Returns the entry at a selectable directory index, rejecting files.
fn selected_directory(
    entries: &[DirectoryEntry],
    selected: Option<usize>,
) -> Option<&DirectoryEntry> {
    let entry = entries.get(selected?)?;
    (entry.kind == DirectoryEntryKind::Dir).then_some(entry)
}

/// Moves the selection across directories only, clamping at both ends.
fn step_selection(
    entries: &[DirectoryEntry],
    selected: Option<usize>,
    down: bool,
) -> Option<usize> {
    let directories: Vec<usize> = entries
        .iter()
        .enumerate()
        .filter_map(|(index, entry)| (entry.kind == DirectoryEntryKind::Dir).then_some(index))
        .collect();
    let first = directories.first().copied();
    let last = directories.last().copied();
    let position = selected.and_then(|index| directories.iter().position(|&dir| dir == index));
    if down {
        return position.map_or(first, |position| {
            directories
                .get(position + 1)
                .copied()
                .or_else(|| directories.get(position).copied())
        });
    }
    position.map_or(last, |position| {
        directories.get(position.saturating_sub(1)).copied()
    })
}

/// One dedicated picker window for a remote backend.
pub struct PickerView {
    backend: BackendClient,
    zoom: f32,
    window_style: WindowStyle,
    on_confirm: ConfirmHandler,
    focus: FocusHandle,
    pending: u32,
    current: Option<PathBuf>,
    parent: Option<PathBuf>,
    entries: Vec<DirectoryEntry>,
    selected: Option<usize>,
    error: Option<String>,
    loading: bool,
    drag_should_move: bool,
}

impl PickerView {
    /// Creates a picker view that starts at the backend home directory.
    #[must_use]
    pub fn new(
        backend: BackendClient,
        zoom: f32,
        window_style: WindowStyle,
        on_confirm: ConfirmHandler,
        cx: &Context<'_, Self>,
    ) -> Self {
        Self {
            backend,
            zoom: zoom.clamp(ZOOM_MIN, ZOOM_MAX),
            window_style,
            on_confirm,
            focus: cx.focus_handle(),
            pending: 0,
            current: None,
            parent: None,
            entries: Vec::new(),
            selected: None,
            error: None,
            loading: false,
            drag_should_move: false,
        }
    }

    /// Takes keyboard focus and asks the backend for the home directory listing.
    pub fn mount(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        self.focus.focus(window, cx);
        self.load(None, cx);
    }

    /// Applies the interface scale of the main window.
    pub fn set_zoom(&mut self, zoom: f32, cx: &mut Context<'_, Self>) {
        self.zoom = zoom.clamp(ZOOM_MIN, ZOOM_MAX);
        cx.notify();
    }

    fn load(&mut self, path: Option<PathBuf>, cx: &mut Context<'_, Self>) {
        let request = next_request();
        self.pending = request;
        self.loading = true;
        self.error = None;
        if let Err(error) = self
            .backend
            .send(CommandBody::ListDirectory { request, path })
        {
            self.loading = false;
            self.error = Some(error);
        }
        cx.notify();
    }

    /// Applies one directory listing result if it answers the latest request.
    pub fn on_directory(
        &mut self,
        request: u32,
        result: Result<DirectoryView, String>,
        cx: &mut Context<'_, Self>,
    ) {
        if request != self.pending {
            return;
        }
        self.loading = false;
        match result {
            Ok(mut view) => {
                prepend_parent_entry(&mut view.entries, view.parent.as_deref());
                self.current = Some(view.path);
                self.parent = view.parent;
                self.entries = view.entries;
                self.selected = None;
            }
            Err(message) => {
                // Keep the previous listing visible so the user still sees where they are.
                self.error = Some(message);
            }
        }
        cx.notify();
    }

    fn move_selection(&mut self, down: bool, cx: &mut Context<'_, Self>) {
        self.selected = step_selection(&self.entries, self.selected, down);
        cx.notify();
    }

    fn select(&mut self, index: usize, cx: &mut Context<'_, Self>) {
        if self
            .entries
            .get(index)
            .is_some_and(|entry| entry.kind == DirectoryEntryKind::Dir)
        {
            self.selected = Some(index);
            cx.notify();
        }
    }

    fn enter_selected(&mut self, cx: &mut Context<'_, Self>) {
        let Some(path) =
            selected_directory(&self.entries, self.selected).map(|entry| entry.path.clone())
        else {
            return;
        };
        self.load(Some(path), cx);
    }

    fn go_parent(&mut self, cx: &mut Context<'_, Self>) {
        let Some(parent) = self.parent.clone() else {
            self.error = Some("Cannot go up: already at the filesystem root.".to_string());
            cx.notify();
            return;
        };
        self.load(Some(parent), cx);
    }

    fn confirm(&self, window: &mut Window, cx: &mut App) {
        let Some(path) =
            selected_directory(&self.entries, self.selected).map(|entry| entry.path.clone())
        else {
            return;
        };
        (self.on_confirm)(path, window, cx);
        window.remove_window();
    }

    fn on_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if event.keystroke.modifiers.modified() {
            return;
        }
        match event.keystroke.key.to_lowercase().as_str() {
            "enter" => {
                cx.stop_propagation();
                self.confirm(window, cx);
            }
            "escape" => {
                cx.stop_propagation();
                window.remove_window();
            }
            "up" => {
                cx.stop_propagation();
                self.move_selection(false, cx);
            }
            "down" => {
                cx.stop_propagation();
                self.move_selection(true, cx);
            }
            "left" => {
                cx.stop_propagation();
                self.go_parent(cx);
            }
            "right" => {
                cx.stop_propagation();
                self.enter_selected(cx);
            }
            _ => {}
        }
    }

    fn on_window_action(action: WindowAction, window: &mut Window, cx: &mut Context<'_, Self>) {
        match action {
            WindowAction::Minimize => window.minimize_window(),
            WindowAction::Maximize => {
                window.zoom_window();
                cx.notify();
            }
            WindowAction::Close => window.remove_window(),
        }
    }

    fn window_control_button(
        id: &'static str,
        action: WindowAction,
        area: WindowControlArea,
        cx: &Context<'_, Self>,
    ) -> Stateful<Div> {
        let button = div()
            .id(id)
            .flex()
            .items_center()
            .justify_center()
            .flex_none()
            .h_full();
        if cfg!(target_os = "windows") && !matches!(action, WindowAction::Minimize) {
            button.window_control_area(area)
        } else {
            button.on_click(cx.listener(move |_this, _event: &ClickEvent, window, cx| {
                Self::on_window_action(action, window, cx);
            }))
        }
    }

    fn maximize_icon(s: Scale, maximized: bool, color: Hsla) -> AnyElement {
        if maximized {
            return div()
                .relative()
                .size(s.px(10.))
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .right_0()
                        .size(s.px(7.))
                        .border_1()
                        .border_color(color),
                )
                .child(
                    div()
                        .absolute()
                        .bottom_0()
                        .left_0()
                        .size(s.px(7.))
                        .border_1()
                        .border_color(color),
                )
                .into_any_element();
        }
        div()
            .size(s.px(9.))
            .border_1()
            .border_color(color)
            .into_any_element()
    }

    fn on_title_mouse_down(
        &mut self,
        _event: &MouseDownEvent,
        window: &mut Window,
        _cx: &mut Context<'_, Self>,
    ) {
        self.drag_should_move = !window.default_prevented();
    }

    const fn on_title_mouse_up(
        &mut self,
        _event: &MouseUpEvent,
        _window: &mut Window,
        _cx: &mut Context<'_, Self>,
    ) {
        self.drag_should_move = false;
    }

    const fn on_title_mouse_down_out(
        &mut self,
        _event: &MouseDownEvent,
        _window: &mut Window,
        _cx: &mut Context<'_, Self>,
    ) {
        self.drag_should_move = false;
    }

    fn on_title_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        _cx: &mut Context<'_, Self>,
    ) {
        if event.pressed_button != Some(MouseButton::Left) {
            self.drag_should_move = false;
            return;
        }
        if self.drag_should_move {
            self.drag_should_move = false;
            window.start_window_move();
        }
    }

    fn toggle_titlebar_double_click(window: &Window) {
        if cfg!(target_os = "macos") {
            window.titlebar_double_click();
        } else if !cfg!(target_os = "windows") {
            window.zoom_window();
        }
    }

    fn render_windows_controls(s: Scale, window: &Window, cx: &Context<'_, Self>) -> AnyElement {
        let ink = tone(theme::fg(), 0.86);
        let maximized = window.is_maximized();
        let minimize = with_tooltip(
            Self::window_control_button(
                "picker-window-minimize",
                WindowAction::Minimize,
                WindowControlArea::Min,
                cx,
            )
            .w(s.px(46.))
            .hover(|style| style.bg(rgb(theme::bg_hover())))
            .active(|style| style.bg(rgb(theme::bg_active())))
            .child(div().w(s.px(10.)).h(s.px(1.)).bg(ink)),
            "Minimize",
        );
        let maximize = with_tooltip(
            Self::window_control_button(
                "picker-window-maximize",
                WindowAction::Maximize,
                WindowControlArea::Max,
                cx,
            )
            .w(s.px(46.))
            .hover(|style| style.bg(rgb(theme::bg_hover())))
            .active(|style| style.bg(rgb(theme::bg_active())))
            .child(Self::maximize_icon(s, maximized, ink)),
            if maximized { "Restore" } else { "Maximize" },
        );
        let close = with_tooltip(
            Self::window_control_button(
                "picker-window-close",
                WindowAction::Close,
                WindowControlArea::Close,
                cx,
            )
            .group("picker-win-close")
            .w(s.px(46.))
            .hover(|style| style.bg(rgb(theme::WINDOW_CLOSE_HOVER)))
            .active(|style| style.bg(rgb(theme::WINDOW_CLOSE_ACTIVE)))
            .child(
                icons::x()
                    .size(s.px(12.))
                    .text_color(rgb(theme::fg_strong()))
                    .group_hover("picker-win-close", |style| style.text_color(rgb(0xff_ffff))),
            ),
            "Close",
        );
        div()
            .flex()
            .flex_row()
            .items_center()
            .h_full()
            .flex_none()
            .child(minimize)
            .child(maximize)
            .child(close)
            .into_any_element()
    }

    fn render_mac_controls(s: Scale, cx: &Context<'_, Self>) -> AnyElement {
        let ink = tone(0x00_0000, 0.55);
        let light = |id: &'static str,
                     action: WindowAction,
                     area: WindowControlArea,
                     color: u32,
                     glyph: AnyElement| {
            let group = SharedString::from(format!("{id}-light"));
            let glyph = div()
                .flex()
                .items_center()
                .justify_center()
                .opacity(0.)
                .group_hover(group.clone(), |style| style.opacity(1.))
                .child(glyph);
            Self::window_control_button(id, action, area, cx)
                .group(group)
                .w(s.px(20.))
                .child(
                    div()
                        .size(s.px(12.))
                        .rounded_full()
                        .bg(rgb(color))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(glyph),
                )
        };
        let close = light(
            "picker-window-close",
            WindowAction::Close,
            WindowControlArea::Close,
            theme::WINDOW_MAC_CLOSE,
            icons::x().size(s.px(7.)).text_color(ink).into_any_element(),
        );
        let minimize = light(
            "picker-window-minimize",
            WindowAction::Minimize,
            WindowControlArea::Min,
            theme::WINDOW_MAC_MINIMIZE,
            div().w(s.px(6.)).h(s.px(1.)).bg(ink).into_any_element(),
        );
        let maximize = light(
            "picker-window-maximize",
            WindowAction::Maximize,
            WindowControlArea::Max,
            theme::WINDOW_MAC_ZOOM,
            icons::plus()
                .size(s.px(7.))
                .text_color(ink)
                .into_any_element(),
        );
        div()
            .flex()
            .flex_row()
            .items_center()
            .h_full()
            .flex_none()
            .child(with_tooltip(close, "Close"))
            .child(with_tooltip(minimize, "Minimize"))
            .child(with_tooltip(maximize, "Zoom"))
            .into_any_element()
    }

    fn render_title_bar(&self, s: Scale, window: &Window, cx: &Context<'_, Self>) -> AnyElement {
        let shows_frame = !cfg!(target_os = "linux")
            || matches!(
                window.window_decorations(),
                gpui::Decorations::Client { .. }
            );
        let show_controls = self.window_style != WindowStyle::TilingWm && shows_frame;
        let drag_enabled = if cfg!(target_os = "linux") {
            self.window_style != WindowStyle::TilingWm && shows_frame
        } else {
            true
        };
        let mac = show_controls && self.window_style == WindowStyle::Mac;
        let windows = show_controls && self.window_style == WindowStyle::Windows;
        let start_controls = mac.then(|| Self::render_mac_controls(s, cx));
        let end_controls = windows.then(|| Self::render_windows_controls(s, window, cx));
        let drag = div()
            .id("picker-title-drag")
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .h_full()
            .when(drag_enabled, |this| {
                this.window_control_area(WindowControlArea::Drag)
                    .on_mouse_down(MouseButton::Left, cx.listener(Self::on_title_mouse_down))
                    .on_mouse_up(MouseButton::Left, cx.listener(Self::on_title_mouse_up))
                    .on_mouse_down_out(cx.listener(Self::on_title_mouse_down_out))
                    .on_mouse_move(cx.listener(Self::on_title_mouse_move))
                    .on_double_click(|_event: &ClickEvent, window, _cx| {
                        Self::toggle_titlebar_double_click(window);
                    })
            })
            .child(
                div()
                    .text_size(s.px(12.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(theme::fg_strong()))
                    .pl(s.px(2.))
                    .truncate()
                    .child("Select directory"),
            );
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(6.))
            .h(s.px(36.))
            .flex_none()
            .pl(s.px(if mac { 10. } else { 8. }))
            .when(!windows, |this| this.pr(s.px(8.)))
            .bg(rgb(theme::bg_chrome()))
            .border_b_1()
            .border_color(rgb(theme::line()))
            .when_some(start_controls, gpui::ParentElement::child)
            .child(drag)
            .when_some(end_controls, gpui::ParentElement::child)
            .into_any_element()
    }

    fn render_crumbs(&self, s: Scale, mono: &SharedString, cx: &Context<'_, Self>) -> AnyElement {
        let Some(current) = self.current.as_deref() else {
            return div().into_any_element();
        };
        let crumbs = path_crumbs(current);
        let last = crumbs.len().saturating_sub(1);
        let mut row = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap(s.px(1.));
        for (index, (label, path)) in crumbs.into_iter().enumerate() {
            if index > 0 {
                row = row.child(
                    div()
                        .text_size(s.px(11.))
                        .text_color(tone(theme::fg(), 0.3))
                        .child("/"),
                );
            }
            let last_crumb = index == last;
            row = row.child(
                div()
                    .id(("picker-crumb", index))
                    .px(s.px(3.))
                    .py(s.px(1.))
                    .rounded(s.px(3.))
                    .cursor_pointer()
                    .hover(|style| style.bg(rgb(theme::bg_hover())))
                    .font_family(mono.clone())
                    .text_size(s.px(11.))
                    .when(last_crumb, |crumb| crumb.text_color(rgb(theme::fg_dim())))
                    .when(!last_crumb, |crumb| {
                        crumb.text_color(tone(theme::fg(), 0.7))
                    })
                    .on_click(cx.listener(move |this, _event: &ClickEvent, _window, cx| {
                        this.load(Some(path.clone()), cx);
                    }))
                    .child(label),
            );
        }
        row.into_any_element()
    }

    fn render_header(&self, s: Scale, mono: &SharedString, cx: &Context<'_, Self>) -> AnyElement {
        let mut column = div()
            .flex()
            .flex_col()
            .gap(s.px(2.))
            .px(s.px(10.))
            .py(s.px(6.))
            .border_b_1()
            .border_color(rgb(theme::line()));
        if self.current.is_some() {
            column = column.child(self.render_crumbs(s, mono, cx));
        } else {
            let label = if self.loading {
                "Loading..."
            } else {
                "Select a directory"
            };
            column = column.child(
                div()
                    .text_size(s.px(11.))
                    .text_color(rgb(theme::fg_dim()))
                    .child(label),
            );
        }
        column
            .when_some(self.error.clone(), |column, error| {
                column.child(
                    div()
                        .text_size(s.px(11.))
                        .text_color(rgb(theme::red()))
                        .child(error),
                )
            })
            .into_any_element()
    }

    fn footer_button(s: Scale, id: &'static str, icon: Svg, color: Hsla) -> Stateful<Div> {
        div()
            .id(id)
            .flex()
            .items_center()
            .justify_center()
            .flex_none()
            .size(s.px(24.))
            .rounded(s.px(4.))
            .border_1()
            .border_color(rgb(theme::line()))
            .child(icon.size(s.px(13.)).text_color(color))
    }

    fn render_footer(&self, s: Scale, cx: &Context<'_, Self>) -> AnyElement {
        let confirmable = selected_directory(&self.entries, self.selected).is_some();
        let cancel = with_tooltip(
            Self::footer_button(s, "picker-cancel", icons::x(), tone(theme::fg(), 0.7))
                .cursor_pointer()
                .hover(|style| style.bg(rgb(theme::bg_hover())))
                .active(|style| style.bg(rgb(theme::bg_active())))
                .on_click(cx.listener(|_this, _event: &ClickEvent, window, _cx| {
                    window.remove_window();
                })),
            "Cancel",
        );
        let confirm = if confirmable {
            with_tooltip(
                Self::footer_button(
                    s,
                    "picker-confirm",
                    icons::check(),
                    tone(theme::accent(), 1.),
                )
                .cursor_pointer()
                .hover(|style| style.bg(rgb(theme::bg_hover())))
                .active(|style| style.bg(rgb(theme::bg_active())))
                .on_click(cx.listener(|this, _event: &ClickEvent, window, cx| {
                    this.confirm(window, cx);
                })),
                "Confirm",
            )
        } else {
            with_tooltip(
                Self::footer_button(s, "picker-confirm", icons::check(), tone(theme::fg(), 0.3))
                    .opacity(0.5),
                "Confirm",
            )
        };
        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_end()
            .gap(s.px(6.))
            .px(s.px(12.))
            .py(s.px(8.))
            .border_t_1()
            .border_color(rgb(theme::line()))
            .child(cancel)
            .child(confirm)
            .into_any_element()
    }

    fn render_entry(
        &self,
        s: Scale,
        index: usize,
        entry: &DirectoryEntry,
        mono: &SharedString,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let is_dir = entry.kind == DirectoryEntryKind::Dir;
        let selected = self.selected == Some(index) && is_dir;
        let icon = if is_dir {
            icons::folder_simple_fill()
        } else {
            icons::file_text()
        };
        let icon_color = if is_dir {
            tone(theme::fg(), 0.65)
        } else {
            tone(theme::fg(), 0.45)
        };
        let click = entry_click(entry);
        let mut row = div()
            .id(("picker-entry", index))
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(7.))
            .px(s.px(12.))
            .py(s.px(4.))
            .when(selected, |row| row.bg(rgb(theme::bg_active())))
            .when(is_dir, |row| {
                row.cursor_pointer()
                    .hover(|style| style.bg(rgb(theme::bg_hover())))
            })
            .child(icon.size(s.px(14.)).text_color(icon_color))
            .when(entry.is_link, |row| {
                row.child(
                    icons::link_simple()
                        .size(s.px(11.))
                        .text_color(rgb(theme::fg_dim())),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family(mono.clone())
                    .text_size(s.px(11.5))
                    .when(is_dir, |name| name.text_color(rgb(theme::fg_strong())))
                    .when(!is_dir, |name| name.text_color(rgb(theme::fg_faint())))
                    .child(entry.name.clone()),
            );
        match click {
            EntryClick::Ignore => {}
            EntryClick::Select => {
                row = row.on_click(cx.listener(move |this, _event: &ClickEvent, _window, cx| {
                    this.select(index, cx);
                }));
            }
            EntryClick::Enter => {
                let path = entry.path.clone();
                row = row.on_click(cx.listener(move |this, _event: &ClickEvent, _window, cx| {
                    this.load(Some(path.clone()), cx);
                }));
            }
        }
        row.into_any_element()
    }
}

impl Focusable for PickerView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for PickerView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let s = Scale(self.zoom);
        let mono = theme::mono(cx);
        let title_bar = self.render_title_bar(s, window, cx);
        let header = self.render_header(s, &mono, cx);
        let footer = self.render_footer(s, cx);
        let mut list = div()
            .id("picker-list")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .py(s.px(4.))
            .overflow_y_scroll();
        for (index, entry) in self.entries.iter().enumerate() {
            list = list.child(self.render_entry(s, index, entry, &mono, cx));
        }
        div()
            .id("picker-root")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key_down))
            .flex()
            .flex_col()
            .size_full()
            .bg(rgb(theme::bg_editor()))
            .text_color(rgb(theme::fg()))
            .font_family("Noto Sans")
            .text_size(s.px(13.))
            .child(title_bar)
            .child(header)
            .child(list)
            .child(footer)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        EntryClick, entry_click, path_crumbs, prepend_parent_entry, selected_directory,
        step_selection,
    };
    use rin_core::{DirectoryEntry, DirectoryEntryKind};
    use std::path::{Path, PathBuf};

    fn entry(name: &str, kind: DirectoryEntryKind, is_link: bool) -> DirectoryEntry {
        DirectoryEntry {
            name: name.to_string(),
            path: PathBuf::from(name),
            kind,
            is_link,
        }
    }

    fn sample_entries() -> Vec<DirectoryEntry> {
        vec![
            entry("dir-a", DirectoryEntryKind::Dir, false),
            entry("file-a", DirectoryEntryKind::File, false),
            entry("link-b", DirectoryEntryKind::Dir, true),
            entry("file-b", DirectoryEntryKind::File, false),
            entry("dir-c", DirectoryEntryKind::Dir, false),
        ]
    }

    #[test]
    fn selection_moves_between_directories_only() {
        let entries = sample_entries();
        assert_eq!(step_selection(&entries, None, true), Some(0));
        assert_eq!(step_selection(&entries, Some(0), true), Some(2));
        assert_eq!(step_selection(&entries, Some(2), true), Some(4));
        assert_eq!(step_selection(&entries, Some(4), true), Some(4));
        assert_eq!(step_selection(&entries, None, false), Some(4));
        assert_eq!(step_selection(&entries, Some(4), false), Some(2));
        assert_eq!(step_selection(&entries, Some(0), false), Some(0));
        assert_eq!(step_selection(&entries, Some(1), true), Some(0));
    }

    #[test]
    fn files_are_never_selected_or_confirmed() {
        let entries = sample_entries();
        assert!(selected_directory(&entries, None).is_none());
        assert!(selected_directory(&entries, Some(1)).is_none());
        assert!(selected_directory(&entries, Some(3)).is_none());
        assert_eq!(
            selected_directory(&entries, Some(2)).map(|entry| entry.name.as_str()),
            Some("link-b")
        );
    }

    #[test]
    fn clicks_select_directories_and_enter_links() {
        let entries = sample_entries();
        assert_eq!(entry_click(&entries[0]), EntryClick::Select);
        assert_eq!(entry_click(&entries[1]), EntryClick::Ignore);
        assert_eq!(entry_click(&entries[2]), EntryClick::Enter);
        assert_eq!(entry_click(&entries[3]), EntryClick::Ignore);
    }

    #[test]
    fn parent_entry_navigates_up_and_is_prepended() {
        let mut entries = sample_entries();
        let parent = PathBuf::from("parent");
        prepend_parent_entry(&mut entries, Some(&parent));
        assert_eq!(entries[0].name, "..");
        assert_eq!(entries[0].path, parent);
        assert_eq!(entries[0].kind, DirectoryEntryKind::Dir);
        assert_eq!(entry_click(&entries[0]), EntryClick::Enter);
        assert_eq!(step_selection(&entries, None, true), Some(0));
        assert_eq!(step_selection(&entries, Some(0), true), Some(1));
        let mut root = sample_entries();
        let count = root.len();
        prepend_parent_entry(&mut root, None);
        assert_eq!(root.len(), count);
    }

    #[test]
    fn breadcrumbs_cover_each_ancestor_level() {
        #[cfg(windows)]
        {
            let crumbs = path_crumbs(Path::new(r"C:\Users\rin\project"));
            let labels: Vec<&str> = crumbs.iter().map(|(label, _)| label.as_str()).collect();
            assert_eq!(labels, vec![r"C:\", "Users", "rin", "project"]);
            assert_eq!(crumbs[2].1, PathBuf::from(r"C:\Users\rin"));
            assert_eq!(crumbs[3].1, PathBuf::from(r"C:\Users\rin\project"));
        }
        #[cfg(unix)]
        {
            let crumbs = path_crumbs(Path::new("/home/rin"));
            let labels: Vec<&str> = crumbs.iter().map(|(label, _)| label.as_str()).collect();
            assert_eq!(labels, vec!["/", "home", "rin"]);
            assert_eq!(crumbs[1].1, PathBuf::from("/home"));
        }
    }
}
