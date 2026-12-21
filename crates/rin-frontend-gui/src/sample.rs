//! Demo session content shown until the backend serves a live session.

use std::collections::BTreeSet;

use rin_core::{ElementKind, FrontMatter, InputLock, Permission, Session};

/// Initial queue text, split into three sendable segments.
pub const QUEUE: &str = "Add the regression test;;\n\
Run cargo test and commit when everything is green;;\n\
/keep Keep the tests green";

/// One slice of the context usage breakdown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsageKind {
    /// System prompt.
    System,
    /// Skill index.
    Skills,
    /// User elements.
    User,
    /// Assistant elements.
    Assistant,
    /// Thinking elements.
    Thinking,
    /// Tool calls and results.
    Tools,
}

/// One usage slice shown in the usage popover.
#[derive(Debug, Clone, Copy)]
pub struct UsageSlice {
    pub kind: UsageKind,
    pub name: &'static str,
    pub percent: u8,
    pub color: u32,
}

/// Context usage breakdown shown in the top bar and its popover.
pub const USAGE: [UsageSlice; 6] = [
    UsageSlice {
        kind: UsageKind::System,
        name: "System",
        percent: 8,
        color: 0x7f_8ea3,
    },
    UsageSlice {
        kind: UsageKind::Skills,
        name: "Skills",
        percent: 3,
        color: 0xb4_8ead,
    },
    UsageSlice {
        kind: UsageKind::User,
        name: "User",
        percent: 17,
        color: 0x85_c08b,
    },
    UsageSlice {
        kind: UsageKind::Assistant,
        name: "Assistant",
        percent: 15,
        color: 0x6e_a0ec,
    },
    UsageSlice {
        kind: UsageKind::Thinking,
        name: "Thinking",
        percent: 4,
        color: 0x8d_99ab,
    },
    UsageSlice {
        kind: UsageKind::Tools,
        name: "Tools",
        percent: 9,
        color: 0xd0_a26e,
    },
];

/// Percent of the context window currently in use.
pub fn usage_total() -> u8 {
    USAGE.iter().map(|slice| slice.percent).sum()
}

/// Indexed file count shown beside the project chip.
pub const INDEX_COUNT: &str = "128";

/// Request-only memory note shown after the context stream.
pub const MEMORY: &str = "Related memory: `span_end` failures usually come from CRLF line endings that are not counted in the length.";

/// Explanation of the request-only additions shown after the context stream.
pub const TAIL_NOTE: &str = "Tail additions: tool definitions (read, edit, search, terminal, question); reply format rules; 1 related memory.";

/// One directory pinned at the top of the session sheet.
#[derive(Debug, Clone, Copy)]
pub struct PinnedDir {
    pub path: &'static str,
    pub ssh: bool,
}

/// Directories pinned above the session tree.
pub const PINNED_DIRS: &[PinnedDir] = &[
    PinnedDir {
        path: r"D:\rin",
        ssh: false,
    },
    PinnedDir {
        path: r"D:\rorolala-vcs",
        ssh: false,
    },
    PinnedDir {
        path: "ssh://catil@box/var/rin",
        ssh: true,
    },
];

/// One folder in the demo session tree.
#[derive(Debug, Clone, Copy)]
pub struct SessionFolder {
    pub name: &'static str,
    pub sessions: &'static [&'static str],
}

/// Session folders shown in the session sheet.
pub const SESSIONS: &[SessionFolder] = &[
    SessionFolder {
        name: "parser",
        sessions: &["fix-parser", "span-bounds"],
    },
    SessionFolder {
        name: "experiments",
        sessions: &["compaction", "memory-recall"],
    },
    SessionFolder {
        name: "archive",
        sessions: &[],
    },
];

/// Folder indices collapsed when the session sheet first opens.
pub fn collapsed_folders() -> BTreeSet<usize> {
    BTreeSet::from([2])
}

/// Model shown in the settings sheet.
pub const MODEL: &str = "claude-sonnet-4-5";
/// Shell shown in the settings sheet.
pub const SHELL: &str = "pwsh";
/// Image encoding shown in the settings sheet.
pub const IMAGE_OUTPUT: &str = "base64";
/// Masked API key shown in the settings sheet.
pub const API_KEY: &str = "********";

/// A demo image attachment pinned after one element body.
pub struct ImageNote {
    pub element: usize,
    pub name: &'static str,
    pub dims: &'static str,
}

/// The image attachment rendered after the first user element.
pub const IMAGE: ImageNote = ImageNote {
    element: 2,
    name: "span-panic.png",
    dims: "1440×900",
};

const SYSTEM: &str = "# rin\n\n\
Answer briefly and lead with the conclusion. Read the relevant files before editing. \
Write commit messages in Conventional Commits.";

const SKILLS: &str = "- commit-style: output one commit message, body only when needed\n\
- bsc: after writing `.bsl` files, run `bsc check`";

const USER_1: &str =
    "Remove the `unwrap` calls around `span` in the parser and get the tests green.";

const THINKING_1: &str =
    "First locate the boundary calculation for `span`, then check which test asserts a panic.";

const TOOL_CALL_1: &str = "read crates/rin-core/src/parser.rs L180-240\n\
{\n  \"path\": \"crates/rin-core/src/parser.rs\",\n  \"start\": 180,\n  \"end\": 240\n}";

const TOOL_RESULT_1: &str = "61 lines, 2 unwraps\n\
188  fn span_end(text: &str) -> usize {\n\
189      let mut end = text.len();\n\
190      end\n\
191  }";

const ASSISTANT_1: &str = "The right boundary of `span` is not closed. After removing the two \
`unwrap` calls, the `span_end` assertion passes.\n\n;;\n\nThen run `cargo test` and commit when \
everything is green.";

const USER_2: &str = "Add the regression test first, then fix the `span` boundary.";

const THINKING_2: &str = "The test runner is `cargo test`; add a case for empty-line input first.";

const TOOL_CALL_2: &str = "terminal cargo test -p rin-core";

const TOOL_RESULT_2: &str = "14 tests, 1 failed\n\
running 14 tests\n\
test parser::tests::empty_line ... ok\n\
test parser::tests::span_end ... FAILED\n\
test result: FAILED. 13 passed; 1 failed";

const QUESTION_1: &str = "Question 1: Expected value of `span_end`?\n\
A. 5 (recommended)\n\
B. 6\n\
Other:\n\
Question 2: Delete the old branch too?\n\
A. Delete (recommended)\n\
B. Keep for now\n\
Other: Keep it for now, clean up next session";

const ANSWER_1: &str = "Question 1: B\n\
Question 2: Keep it for now, clean up next session";

/// Builds the sample session matching the interface blueprint.
pub fn build() -> Session {
    let mut session = Session::new(FrontMatter {
        desc: Some("fix-parser".to_string()),
        projects: vec![project_root()],
        permission: Permission::AskTerminal,
        input_lock: InputLock::HalfOpen,
        ..FrontMatter::default()
    });

    session.push(ElementKind::System, None, SYSTEM);
    session.push(ElementKind::Skills, None, SKILLS);
    session.push(ElementKind::User, Some(1), USER_1);
    session.push(ElementKind::Thinking, Some(1), THINKING_1);
    session.push(ElementKind::ToolCall, Some(1), TOOL_CALL_1);
    session.push(ElementKind::ToolResult, Some(1), TOOL_RESULT_1);
    session.push(ElementKind::Assistant, Some(1), ASSISTANT_1);
    session.push(ElementKind::User, Some(2), USER_2);
    session.push(ElementKind::Thinking, Some(2), THINKING_2);
    session.push(ElementKind::ToolCall, Some(2), TOOL_CALL_2);
    session.push(ElementKind::ToolResult, Some(2), TOOL_RESULT_2);
    session.push(ElementKind::Question, Some(2), QUESTION_1);
    session.push(ElementKind::Answer, Some(2), ANSWER_1);
    session
}

/// Tool elements that start expanded, matching the blueprint.
pub fn expanded() -> BTreeSet<usize> {
    BTreeSet::from([9, 10])
}

/// Selected question options as (element, question, option) indices.
pub fn selected_options() -> BTreeSet<(usize, usize, usize)> {
    BTreeSet::from([(11, 0, 1)])
}

fn project_root() -> String {
    std::env::current_dir().map_or_else(|_| "rin".to_string(), |dir| dir.display().to_string())
}
