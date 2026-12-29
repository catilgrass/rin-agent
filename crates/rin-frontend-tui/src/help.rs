//! Static key reference shown by the Help overlay.

/// Scroll position of the Help overlay.
#[derive(Debug, Default)]
pub struct HelpState {
    /// First visible line index.
    pub scroll: usize,
}

/// All global and overlay key bindings in display order.
pub const HELP_LINES: &[&str] = &[
    "Global keys",
    "Enter: send, stop, resume, or cancel retry",
    "Ctrl+J: insert a newline",
    "Ctrl+C: stop active work or clear the input",
    "Ctrl+Q or /quit: quit the frontend",
    "Ctrl+S: open Sessions",
    "Ctrl+L: open Models",
    "Ctrl+P: open Permissions",
    "Ctrl+U: open Usage",
    "Ctrl+I: open Index",
    "Ctrl+A: open Attachments",
    "Ctrl+K: cycle input lock",
    "Ctrl+E: edit the selected element",
    "Ctrl+D: delete the selected element",
    "Ctrl+T: cycle the selected element fold",
    "Ctrl+F: fork at the selected element or the whole session",
    "Alt+Up, Alt+Down, Ctrl+Up, Ctrl+Down: select elements",
    "Shift+Tab: cycle reasoning effort",
    "PageUp, PageDown: scroll the transcript",
    "Ctrl+End or End with empty input: follow the bottom",
    "F1: open Help",
    "Esc: close an overlay, clear an error, or clear selection",
    "",
    "Overlays",
    "Attachments: a or n attach, d or Enter remove, o open, Esc close",
    "Question: Up, Down move, Space or Enter toggle, Enter edit Other",
    "Question: Ctrl+S submit, Ctrl+C stop",
    "Element editor: Ctrl+S save, Esc cancel",
    "Delete element: y or Enter confirm, n or Esc cancel",
    "Confirm: y or Enter allow, n or Esc deny",
    "Sessions: Up, Down move, Enter activate, n new session, a add pinned",
    "Sessions: b browse, c new MCP, e edit, m move, Space check",
    "Sessions: d delete, s stop MCP, f fork, o open folder, F5 refresh",
    "Sessions forms: Tab or Shift+Tab field, Enter submit, Esc cancel",
    "Sessions directory forms: Ctrl+B browse",
    "Picker: Up, Down move, Enter confirm, Right enter, Left parent, Esc cancel",
    "Models: Enter select or add, e builtin key, r refresh, d delete custom",
    "Models: Shift+Tab cycle effort, Esc close",
    "Permissions: Up, Down move, Enter select, Esc close",
    "Usage: c compact, f fork, Esc close",
    "Index: Up, Down select project, Enter expand, PgUp, PgDn scroll files",
    "Index: r reindex, Esc close",
    "Help: Up, Down, PgUp, PgDn scroll, Esc close",
];

#[cfg(test)]
mod tests {
    use super::HELP_LINES;

    #[test]
    fn lists_global_and_overlay_bindings() {
        let text = HELP_LINES.join("\n");
        for needle in [
            "Ctrl+S: open Sessions",
            "Ctrl+L: open Models",
            "Ctrl+P: open Permissions",
            "Ctrl+U: open Usage",
            "Ctrl+I: open Index",
            "F1: open Help",
            "Attachments:",
            "Question:",
            "Picker:",
            "Overlays",
        ] {
            assert!(text.contains(needle), "missing {needle}");
        }
    }
}
