//! Unit tests for the main window view.

use super::context::{
    ContextRow, caret_scroll, context_rows_for, default_fold, exposed_share, markdown_chunk_ranges,
    pinned_element_index, preparing_label, preview_fills_area, share_scroll, smooth_scroll_step,
};
use super::elements::ansi_highlight_lines;
use super::input::{
    build_queue_content, clipboard_paths, is_paste_as_attachment_key, map_cursor_position,
    slash_candidates,
};
use super::overlays::{build_index_tree, format_index_bytes};
use super::sessions::{SheetSearch, filter_session_nodes};
use super::sync::skills_from_summaries;
use super::window::{drag_text_width, initial_window_state, near_handle, zoom_after};
use super::{
    FoldState, PREVIEW_CHARS, PREVIEW_LINES, ResizeDrag, ResizeSide, SessionsSection,
    TitleBarState, WindowMetrics, ZOOM_MAX, ZOOM_MIN, format_elapsed,
};
use crate::theme;
use gpui::{px, rgb};
use rin_core::{
    Element, ElementKind, Session, SessionFile, SessionFolder, SessionNode, Skill, SkillSummary,
    UiState, WindowStyle, tool_result_body,
};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::time::Duration;
use tempfile::tempdir;

#[test]
fn parses_sheet_search_prefixes_and_empty_input() {
    let empty = SheetSearch::parse("   ");
    assert!(!empty.is_active());
    assert!(empty.allows(SessionsSection::Directory));
    assert!(empty.allows(SessionsSection::Mcp));
    assert!(empty.allows(SessionsSection::Session));
    let dir = SheetSearch::parse(" DIR:  Src ");
    assert!(dir.is_active());
    assert!(dir.allows(SessionsSection::Directory));
    assert!(!dir.allows(SessionsSection::Mcp));
    assert!(!dir.allows(SessionsSection::Session));
    assert!(dir.matches("/project/src"));
    let mcp = SheetSearch::parse("mcp: server");
    assert!(mcp.allows(SessionsSection::Mcp));
    assert!(!mcp.allows(SessionsSection::Directory));
    assert!(mcp.matches("My Server"));
    let session = SheetSearch::parse("session: Fix");
    assert!(session.allows(SessionsSection::Session));
    assert!(!session.allows(SessionsSection::Mcp));
    assert!(session.matches("fix-bug"));
    let all = SheetSearch::parse("foo: bar");
    assert!(all.allows(SessionsSection::Directory));
    assert!(all.allows(SessionsSection::Mcp));
    assert!(all.allows(SessionsSection::Session));
    assert!(all.matches("prefix foo: bar suffix"));
}

#[test]
fn filters_session_tree_while_keeping_matching_ancestors() {
    let tree = vec![
        SessionNode::Folder(SessionFolder {
            name: "parser".to_string(),
            path: PathBuf::from("parser"),
            children: vec![
                SessionNode::Session(SessionFile {
                    name: "fix-bug".to_string(),
                    path: PathBuf::from("parser/fix-bug.md"),
                }),
                SessionNode::Session(SessionFile {
                    name: "other".to_string(),
                    path: PathBuf::from("parser/other.md"),
                }),
            ],
        }),
        SessionNode::Folder(SessionFolder {
            name: "docs".to_string(),
            path: PathBuf::from("docs"),
            children: vec![SessionNode::Session(SessionFile {
                name: "needle-note".to_string(),
                path: PathBuf::from("docs/needle-note.md"),
            })],
        }),
        SessionNode::Session(SessionFile {
            name: "needle-top".to_string(),
            path: PathBuf::from("needle-top.md"),
        }),
    ];
    let filtered = filter_session_nodes(&tree, &SheetSearch::parse("needle"));
    assert_eq!(filtered.len(), 2);
    let SessionNode::Folder(docs) = &filtered[0] else {
        panic!("expected docs folder");
    };
    assert_eq!(docs.name, "docs");
    assert_eq!(docs.children.len(), 1);
    assert!(matches!(&filtered[1], SessionNode::Session(file) if file.name == "needle-top"));
    let folder_match = filter_session_nodes(&tree, &SheetSearch::parse("parser"));
    assert_eq!(folder_match.len(), 1);
    let SessionNode::Folder(parser) = &folder_match[0] else {
        panic!("expected parser folder");
    };
    assert_eq!(parser.children.len(), 2);
}

#[test]
fn tiling_wm_ignores_saved_window_placement() {
    let state = UiState {
        width: 800.,
        height: 600.,
        window_x: Some(12.),
        window_y: Some(34.),
        window_display: Some("display".to_string()),
        window_maximized: true,
        window_minimized: true,
        ..UiState::default()
    };
    let metrics = WindowMetrics {
        width: 800.,
        height: 600.,
        x: Some(0.),
        y: Some(0.),
        display: Some("display".to_string()),
        maximized: false,
    };
    let tiling = initial_window_state(&state, &metrics, WindowStyle::TilingWm, false);
    assert_eq!(tiling.x, None);
    assert_eq!(tiling.y, None);
    assert_eq!(tiling.display, None);
    assert!(!tiling.maximized);
    assert!(!tiling.minimized);
    let normal = initial_window_state(&state, &metrics, WindowStyle::Windows, true);
    assert_eq!(normal.x, Some(12.));
    assert_eq!(normal.y, Some(34.));
    assert_eq!(normal.display, Some("display".to_string()));
    assert!(normal.maximized);
    assert!(normal.minimized);
}

#[test]
fn pinned_title_bar_stays_visible_while_scrolled_down() {
    let mut title_bar = TitleBarState {
        hidden: true,
        ..TitleBarState::default()
    };
    assert!(title_bar.collapsed());
    title_bar.pinned = true;
    assert!(!title_bar.collapsed());
    title_bar.pinned = false;
    title_bar.hovered = true;
    assert!(!title_bar.collapsed());
}

#[cfg(debug_assertions)]
#[test]
fn derives_debug_reload_ack_path() {
    use super::window::debug_reload_ack_path;

    let trigger = PathBuf::from("target").join("rin.reload");
    assert_eq!(
        debug_reload_ack_path(&trigger),
        Some(PathBuf::from("target").join("rin.reload.ack"))
    );
}

#[test]
fn lists_only_keep_plus_skills_plus_builtins() {
    let skills = vec![
        Skill {
            name: "bsc".to_string(),
            description: "BSC compiler".to_string(),
            path: PathBuf::from("bsc/SKILL.md"),
        },
        Skill {
            name: "compact".to_string(),
            description: "Shadowed by the built-in".to_string(),
            path: PathBuf::from("compact/SKILL.md"),
        },
        Skill {
            name: "quit".to_string(),
            description: "Shadowed by the built-in".to_string(),
            path: PathBuf::from("quit/SKILL.md"),
        },
        Skill {
            name: "install-rin".to_string(),
            description: "Shadowed by the built-in".to_string(),
            path: PathBuf::from("install-rin/SKILL.md"),
        },
    ];
    let labels: Vec<String> = slash_candidates(&skills, "")
        .into_iter()
        .map(|candidate| candidate.label)
        .collect();
    assert_eq!(
        labels,
        vec!["/keep", "/bsc", "/compact", "/quit", "/install-rin"]
    );
    let filtered: Vec<String> = slash_candidates(&skills, "CO")
        .into_iter()
        .map(|candidate| candidate.label)
        .collect();
    assert_eq!(filtered, vec!["/compact"]);
    let quitting: Vec<String> = slash_candidates(&skills, "q")
        .into_iter()
        .map(|candidate| candidate.label)
        .collect();
    assert_eq!(quitting, vec!["/quit"]);
}

#[test]
fn maps_cursor_through_text_changes() {
    assert_eq!(map_cursor_position("hello", "Xhello", 0), 0);
    assert_eq!(map_cursor_position("hello", "Xhello", 3), 4);
    assert_eq!(map_cursor_position("hello", "Xhello", 5), 6);
    assert_eq!(map_cursor_position("abcdef", "abef", 1), 1);
    assert_eq!(map_cursor_position("abcdef", "abef", 4), 2);
    assert_eq!(map_cursor_position("abcdef", "abef", 6), 4);
    assert_eq!(map_cursor_position("abc", "xyz", 1), 3);
    assert_eq!(map_cursor_position("abc", "xyz", 0), 3);
    assert_eq!(map_cursor_position("", "hello", 0), 5);
    assert_eq!(map_cursor_position("hello", "hello", 2), 2);
    assert_eq!(map_cursor_position("a你b", "a好你b", 4), 7);
}

#[test]
fn maps_snapshot_skills_into_slash_candidates() {
    let skills = skills_from_summaries(vec![SkillSummary {
        name: "bsc".to_string(),
        description: "BSC compiler".to_string(),
        path: PathBuf::from("bsc/SKILL.md"),
    }]);
    let labels: Vec<String> = slash_candidates(&skills, "b")
        .into_iter()
        .map(|candidate| candidate.label)
        .collect();
    assert_eq!(labels, vec!["/bsc"]);
}

#[test]
fn cycles_fold_states_in_order() {
    assert_eq!(FoldState::Half.next(), FoldState::Collapsed);
    assert_eq!(FoldState::Collapsed.next(), FoldState::Expanded);
    assert_eq!(FoldState::Expanded.next(), FoldState::Half);
}

#[test]
fn formats_elapsed_time() {
    assert_eq!(format_elapsed(Duration::from_secs(0)), "0:00");
    assert_eq!(format_elapsed(Duration::from_secs(65)), "1:05");
    assert_eq!(format_elapsed(Duration::from_secs(3600)), "1:00:00");
    assert_eq!(format_elapsed(Duration::from_secs(3661)), "1:01:01");
}

#[test]
fn splits_ansi_output_into_highlighted_lines() {
    let base = rgb(theme::code_block_fg()).into();
    let lines = ansi_highlight_lines("\x1b[31mred\x1b[0m\nplain", base);
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0].0, "red");
    assert_eq!(lines[0].1.len(), 1);
    assert_eq!(lines[0].1[0].0, 0..3);
    assert_eq!(lines[1].0, "plain");
    assert_eq!(lines[1].1.len(), 0);
}

#[test]
fn locks_the_half_fold_height_only_when_the_preview_is_filled() {
    assert!(!preview_fills_area("one line", "one line"));
    assert!(preview_fills_area("a\nb\nc", "a\nb\nc"));
    let long = "x".repeat(PREVIEW_CHARS + 1);
    let truncated = crate::content::preview(
        &long,
        crate::content::PreviewEnd::Tail,
        PREVIEW_LINES,
        PREVIEW_CHARS,
    );
    assert!(preview_fills_area(&long, &truncated));
}

#[test]
fn defaults_fold_by_element_kind() {
    assert_eq!(
        default_fold(&Element::new(ElementKind::User, None, "hi")),
        FoldState::Expanded
    );
    assert_eq!(
        default_fold(&Element::new(ElementKind::Assistant, None, "reply")),
        FoldState::Expanded
    );
    assert_eq!(
        default_fold(&Element::new(ElementKind::Thinking, None, "logic")),
        FoldState::Half
    );
    assert_eq!(
        default_fold(&Element::new(ElementKind::Question, None, "Which one?")),
        FoldState::Expanded
    );
    assert_eq!(
        default_fold(&Element::new(ElementKind::System, None, "rules")),
        FoldState::Collapsed
    );
    let read = Element::new(
        ElementKind::ToolResult,
        None,
        "read src/main.rs, 10 lines\nbody",
    );
    assert_eq!(default_fold(&read), FoldState::Collapsed);
    let terminal = Element::new(ElementKind::ToolCall, None, "terminal cargo test\n{}");
    assert_eq!(default_fold(&terminal), FoldState::Collapsed);
    let terminal_output = Element::new(
        ElementKind::ToolResult,
        None,
        "terminal cargo test, exit 0\nok",
    );
    assert_eq!(default_fold(&terminal_output), FoldState::Collapsed);
    let failed = Element::new(
        ElementKind::ToolResult,
        None,
        "read src/main.rs, FAILED\nerror",
    );
    assert_eq!(default_fold(&failed), FoldState::Expanded);
    assert_eq!(
        default_fold(&Element::new(
            ElementKind::Hint,
            None,
            "Time\n\nThe task took 00h 00m 31s."
        )),
        FoldState::Collapsed
    );
}

#[test]
fn resizes_the_text_column_symmetrically_and_clamps() {
    let left = ResizeDrag {
        side: ResizeSide::Left,
        start_x: 100.,
        start_percent: 100.,
    };
    assert!((drag_text_width(left, 150., 1000.) - 90.).abs() < 1e-3);
    assert!((drag_text_width(left, 0., 1000.) - 100.).abs() < 1e-3);
    let right = ResizeDrag {
        side: ResizeSide::Right,
        start_x: 900.,
        start_percent: 80.,
    };
    assert!((drag_text_width(right, 850., 1000.) - 70.).abs() < 1e-3);
    assert!((drag_text_width(right, 0., 1000.) - 30.).abs() < 1e-3);
}

#[test]
fn reveals_a_handle_only_close_to_a_column_edge() {
    let width = px(1000.);
    let inset = px(200.);
    let reach = px(14.);
    assert_eq!(
        near_handle(px(200.), width, inset, reach),
        Some(ResizeSide::Left)
    );
    assert_eq!(
        near_handle(px(186.), width, inset, reach),
        Some(ResizeSide::Left)
    );
    assert_eq!(near_handle(px(185.), width, inset, reach), None);
    assert_eq!(near_handle(px(500.), width, inset, reach), None);
    assert_eq!(
        near_handle(px(800.), width, inset, reach),
        Some(ResizeSide::Right)
    );
    assert_eq!(
        near_handle(px(813.), width, inset, reach),
        Some(ResizeSide::Right)
    );
    assert_eq!(near_handle(px(815.), width, inset, reach), None);
}

#[test]
fn builds_streamed_terminal_bodies_like_final_output() {
    assert_eq!(
        tool_result_body("terminal ls, running", "out\nwarn\n"),
        "terminal ls, running\nout\nwarn"
    );
    assert_eq!(
        tool_result_body("terminal ls, running", ""),
        "terminal ls, running"
    );
    assert_eq!(
        tool_result_body("terminal ls, running", "out"),
        "terminal ls, running\nout"
    );
}

#[test]
fn pins_the_title_after_the_row_header_crosses_the_top() {
    let rows = [
        ContextRow::Element(0),
        ContextRow::SplitHead(1),
        ContextRow::SplitBody { index: 1, chunk: 1 },
        ContextRow::Trailing(0),
    ];
    assert_eq!(pinned_element_index(&rows, 0, px(0.), px(8.)), None);
    assert_eq!(pinned_element_index(&rows, 0, px(4.), px(8.)), None);
    assert_eq!(pinned_element_index(&rows, 0, px(12.), px(8.)), Some(0));
    assert_eq!(pinned_element_index(&rows, 1, px(115.), px(8.)), Some(1));
    assert_eq!(pinned_element_index(&rows, 2, px(0.), px(8.)), Some(1));
    assert_eq!(pinned_element_index(&rows, 3, px(115.), px(8.)), None);
    assert_eq!(pinned_element_index(&rows, 9, px(115.), px(8.)), None);
}

#[test]
fn splits_long_markdown_at_blank_lines_outside_code_fences() {
    let short = "# Title\n\nBody";
    assert_eq!(markdown_chunk_ranges(short), vec![0..short.len()]);

    let block = format!("{}\n", "line\n".repeat(90));
    let long = block.repeat(3);
    let ranges = markdown_chunk_ranges(&long);
    assert!(ranges.len() > 1);
    let covered: String = ranges
        .iter()
        .flat_map(|range| long[range.clone()].lines())
        .filter(|line| !line.trim().is_empty())
        .collect();
    let expected: String = long
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    assert_eq!(covered, expected);

    let fence = format!("```\n{}```\n", "code\n\n".repeat(600));
    assert_eq!(markdown_chunk_ranges(&fence), vec![0..fence.len()]);
}

#[test]
fn expands_long_markdown_into_chunk_rows() {
    let body = "line\n\n".repeat(1_000);
    let mut session = Session::default();
    session
        .elements
        .push(Element::new(ElementKind::Assistant, None, body));
    let rows = context_rows_for(&session, &HashMap::new(), None);
    let chunks = rows
        .iter()
        .filter(|row| matches!(row, ContextRow::SplitBody { .. }))
        .count();
    assert!(chunks > 0);
    assert_eq!(rows[0], ContextRow::SplitHead(0));

    let mut folds = HashMap::new();
    folds.insert(0, FoldState::Half);
    let folded = context_rows_for(&session, &folds, None);
    assert_eq!(folded[0], ContextRow::Element(0));
    assert_eq!(
        folded
            .iter()
            .filter(|row| matches!(row, ContextRow::SplitBody { .. }))
            .count(),
        0
    );
}

#[test]
fn labels_loaded_skill_bodies_apart_from_the_index() {
    let index = Element::new(ElementKind::Skills, None, "- `bsc`: compiler");
    let details = Element::new(
        ElementKind::Skills,
        Some(1),
        "Skill: `bsc`\nPath: `bsc/SKILL.md`\n\n# bsc",
    );
    assert_eq!(super::RinView::element_title(&index), "Skill index");
    assert_eq!(super::RinView::element_title(&details), "Skill details");
}

#[test]
fn zooms_by_wheel_steps_and_clamps() {
    assert!(zoom_after(1., 1.) > 1.);
    assert!(zoom_after(1., -1.) < 1.);
    assert!((zoom_after(1., 0.) - 1.).abs() < 1e-6);
    assert!((zoom_after(10., 1.) - ZOOM_MAX).abs() < 1e-6);
    assert!((zoom_after(0.01, -1.) - ZOOM_MIN).abs() < 1e-6);
    assert!((zoom_after(2.9, 4.) - ZOOM_MAX).abs() < 1e-6);
    assert!((zoom_after(0.52, -4.) - ZOOM_MIN).abs() < 1e-6);
    assert!((zoom_after(1., 4.) - zoom_after(1., 1.)).abs() < 1e-6);
}

#[test]
fn reads_clipboard_path_text() {
    let root = tempdir().expect("temp dir");
    let first = root.path().join("shot one.png");
    let second = root.path().join("notes.txt");
    fs::write(&first, "png").expect("writes first");
    fs::write(&second, "notes").expect("writes second");
    let first_text = first.display().to_string();
    let second_text = second.display().to_string();

    assert_eq!(clipboard_paths(&first_text), Some(vec![first.clone()]));
    assert_eq!(
        clipboard_paths(&format!("\"{first_text}\"")),
        Some(vec![first.clone()])
    );
    assert_eq!(
        clipboard_paths(&format!("\"{first_text}\" \"{second_text}\"")),
        Some(vec![first.clone(), second.clone()])
    );
    assert_eq!(
        clipboard_paths(&format!("{first_text}\n{second_text}")),
        Some(vec![first, second])
    );

    let uri_path = first_text.replace('\\', "/");
    #[cfg(windows)]
    let uri = format!("file:///{uri_path}");
    #[cfg(not(windows))]
    let uri = format!("file://{uri_path}");
    assert!(clipboard_paths(&uri).is_some());

    assert_eq!(clipboard_paths("not a path"), None);
    assert_eq!(clipboard_paths("relative/file.txt"), None);
    assert_eq!(clipboard_paths(&root.path().display().to_string()), None);
}

#[test]
fn marks_attachment_references_as_inline_tokens() {
    let content = build_queue_content("see @a1b2c3d and @a1b2c3d ;; next").expect("tokens build");
    let tokens: Vec<_> = content
        .tokens()
        .iter()
        .map(|span| {
            (
                span.range(),
                span.token().id().to_string(),
                span.token().label().to_string(),
            )
        })
        .collect();
    assert_eq!(
        tokens,
        vec![
            (4..12, "a1b2c3d".to_string(), "@a1b2c3d".to_string()),
            (17..25, "a1b2c3d".to_string(), "@a1b2c3d".to_string()),
            (26..28, "breakpoint".to_string(), ";;".to_string()),
        ]
    );
}

#[test]
fn recognizes_the_paste_as_attachment_keystroke() {
    let v = gpui::Keystroke::parse("ctrl-shift-v").expect("valid keystroke");
    assert!(is_paste_as_attachment_key(&v));
    let plain = gpui::Keystroke::parse("ctrl-v").expect("valid keystroke");
    assert!(!is_paste_as_attachment_key(&plain));
    let copy = gpui::Keystroke::parse("ctrl-shift-c").expect("valid keystroke");
    assert!(!is_paste_as_attachment_key(&copy));
    let extra = gpui::Keystroke::parse("ctrl-alt-shift-v").expect("valid keystroke");
    assert!(!is_paste_as_attachment_key(&extra));
}

#[test]
fn builds_index_tree_from_relative_paths() {
    let tree = build_index_tree(&[
        "README.md".to_string(),
        "src/main.rs".to_string(),
        "src/ui/app.rs".to_string(),
    ]);
    assert_eq!(tree.files, vec!["README.md".to_string()]);
    let src = tree.directories.get("src").expect("src directory");
    assert_eq!(src.files, vec!["main.rs".to_string()]);
    let ui = src.directories.get("ui").expect("ui directory");
    assert_eq!(ui.files, vec!["app.rs".to_string()]);
}

#[test]
fn formats_index_sizes() {
    assert_eq!(format_index_bytes(0), "0 B");
    assert_eq!(format_index_bytes(1536), "1.5 KB");
    assert_eq!(format_index_bytes(2 * 1024 * 1024), "2.0 MB");
}

#[test]
fn labels_tool_preparation() {
    assert_eq!(
        preparing_label("edit_file"),
        Some("Preparing edit".to_string())
    );
    assert_eq!(
        preparing_label("write_file"),
        Some("Preparing edit".to_string())
    );
    assert_eq!(
        preparing_label("terminal"),
        Some("Preparing command".to_string())
    );
    assert_eq!(
        preparing_label("search"),
        Some("Preparing search".to_string())
    );
    assert_eq!(
        preparing_label("queue_write"),
        Some("Preparing queue update".to_string())
    );
    assert_eq!(
        preparing_label("mcp__ssh-mcp__bash"),
        Some("Preparing mcp__ssh-mcp__bash".to_string())
    );
    assert_eq!(preparing_label("question"), None);
}

#[test]
fn smooth_scroll_eases_and_clamps_steps() {
    assert_eq!(smooth_scroll_step(px(-100.), Duration::ZERO), px(0.));
    let first = smooth_scroll_step(px(-100.), Duration::from_millis(16));
    assert!(first < px(0.));
    assert!(first > px(-100.));
    let later = smooth_scroll_step(px(-100.), Duration::from_millis(32));
    assert!(later < first);
    assert_eq!(
        smooth_scroll_step(px(10_000.), Duration::from_millis(50)),
        px(300.)
    );
    assert_eq!(
        smooth_scroll_step(px(-10_000.), Duration::from_millis(50)),
        px(-300.)
    );
    assert_eq!(
        smooth_scroll_step(px(0.25), Duration::from_millis(16)),
        px(0.25)
    );
}

#[test]
fn measures_the_exposed_share_of_the_input_box() {
    let viewport = gpui::Bounds::new(gpui::point(px(0.), px(0.)), gpui::size(px(300.), px(500.)));
    let inside = gpui::Bounds::new(
        gpui::point(px(0.), px(300.)),
        gpui::size(px(300.), px(100.)),
    );
    assert_eq!(exposed_share(viewport, inside), 1.);
    let half = gpui::Bounds::new(
        gpui::point(px(0.), px(450.)),
        gpui::size(px(300.), px(100.)),
    );
    assert!((exposed_share(viewport, half) - 0.5).abs() < f32::EPSILON);
    let below = gpui::Bounds::new(
        gpui::point(px(0.), px(520.)),
        gpui::size(px(300.), px(100.)),
    );
    assert_eq!(exposed_share(viewport, below), 0.);
    let above = gpui::Bounds::new(
        gpui::point(px(0.), px(-120.)),
        gpui::size(px(300.), px(100.)),
    );
    assert_eq!(exposed_share(viewport, above), 0.);
}

#[test]
fn scrolls_to_keep_the_input_box_share() {
    let viewport = gpui::Bounds::new(gpui::point(px(0.), px(0.)), gpui::size(px(300.), px(500.)));
    let peek = gpui::Bounds::new(
        gpui::point(px(0.), px(490.)),
        gpui::size(px(300.), px(100.)),
    );
    assert_eq!(share_scroll(viewport, peek, 0.1), px(0.));
    let pushed = gpui::Bounds::new(
        gpui::point(px(0.), px(540.)),
        gpui::size(px(300.), px(100.)),
    );
    assert_eq!(share_scroll(viewport, pushed, 0.1), px(50.));
    let full = gpui::Bounds::new(
        gpui::point(px(0.), px(380.)),
        gpui::size(px(300.), px(100.)),
    );
    assert_eq!(share_scroll(viewport, full, 1.0), px(0.));
    let cut = gpui::Bounds::new(
        gpui::point(px(0.), px(440.)),
        gpui::size(px(300.), px(100.)),
    );
    assert_eq!(share_scroll(viewport, cut, 1.0), px(40.));
    assert_eq!(share_scroll(viewport, full, 0.5), px(-70.));
}

#[test]
fn keeps_the_view_when_the_input_box_covers_the_viewport() {
    let viewport = gpui::Bounds::new(gpui::point(px(0.), px(0.)), gpui::size(px(300.), px(500.)));
    let covering = gpui::Bounds::new(
        gpui::point(px(0.), px(-200.)),
        gpui::size(px(300.), px(900.)),
    );
    let share = exposed_share(viewport, covering);
    assert!((share - 500. / 900.).abs() < f32::EPSILON);
    assert_eq!(share_scroll(viewport, covering, share), px(0.));
    let grown = gpui::Bounds::new(
        gpui::point(px(0.), px(-200.)),
        gpui::size(px(300.), px(920.)),
    );
    assert_eq!(share_scroll(viewport, grown, share), px(0.));
}

#[test]
fn restores_the_share_from_the_bottom_edge_when_the_box_top_is_cut() {
    let viewport = gpui::Bounds::new(gpui::point(px(0.), px(0.)), gpui::size(px(300.), px(500.)));
    let cut = gpui::Bounds::new(
        gpui::point(px(0.), px(-100.)),
        gpui::size(px(300.), px(400.)),
    );
    let share = exposed_share(viewport, cut);
    assert!((share - 0.75).abs() < f32::EPSILON);
    assert_eq!(share_scroll(viewport, cut, share), px(0.));
    let grown = gpui::Bounds::new(
        gpui::point(px(0.), px(-100.)),
        gpui::size(px(300.), px(420.)),
    );
    assert_eq!(share_scroll(viewport, grown, share), px(5.));
}

#[test]
fn scrolls_to_reveal_the_input_caret_line() {
    let viewport = gpui::Bounds::new(gpui::point(px(0.), px(0.)), gpui::size(px(300.), px(500.)));
    let inside = gpui::Bounds::new(gpui::point(px(10.), px(200.)), gpui::size(px(1.), px(14.)));
    assert_eq!(caret_scroll(viewport, inside, px(20.), px(8.)), px(0.));
    let below = gpui::Bounds::new(gpui::point(px(10.), px(496.)), gpui::size(px(1.), px(14.)));
    assert_eq!(caret_scroll(viewport, below, px(20.), px(8.)), px(21.));
    let above = gpui::Bounds::new(gpui::point(px(10.), px(2.)), gpui::size(px(1.), px(14.)));
    assert_eq!(caret_scroll(viewport, above, px(20.), px(8.)), px(-9.));
}

#[cfg(target_os = "linux")]
#[test]
fn shortens_home_prefix_in_directory_labels() {
    use super::shorten_home;
    use std::path::Path;

    let home = Path::new("/home/user");
    assert_eq!(
        shorten_home("/home/user/Projects/rin", Some(home)),
        "~/Projects/rin"
    );
    assert_eq!(shorten_home("/home/user", Some(home)), "~");
    assert_eq!(
        shorten_home("/home/user2/rin", Some(home)),
        "/home/user2/rin"
    );
    assert_eq!(shorten_home("/tmp/rin", Some(home)), "/tmp/rin");
    assert_eq!(shorten_home("/home/user/rin", None), "/home/user/rin");
    assert_eq!(
        shorten_home("/home/user/rin", Some(Path::new(""))),
        "/home/user/rin"
    );
}
