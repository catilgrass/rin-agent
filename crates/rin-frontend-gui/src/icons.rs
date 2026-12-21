//! Phosphor icons compiled into the binary.

use gpui::{Svg, svg};

macro_rules! icon_set {
    ($dir:literal; $($name:ident => $file:literal),* $(,)?) => {
        $(
            pub fn $name() -> Svg {
                svg().data(include_bytes!(concat!(
                    env!("RIN_PHOSPHOR_ICONS_DIR"),
                    "/assets/",
                    $dir,
                    "/",
                    $file,
                    ".svg"
                )))
            }
        )*
    };
}

icon_set!("regular";
    arrow_down => "arrow-down",
    arrows_in => "arrows-in",
    books => "books",
    brain => "brain",
    caret_down => "caret-down",
    caret_right => "caret-right",
    chat_circle => "chat-circle",
    chat_dots => "chat-dots",
    check => "check",
    check_square => "check-square",
    checks => "checks",
    clock => "clock",
    database => "database",
    desktop => "desktop",
    dots_six_vertical => "dots-six-vertical",
    eye => "eye",
    eye_slash => "eye-slash",
    file_text => "file-text",
    folder_open => "folder-open",
    folder_simple => "folder-simple",
    gear_six => "gear-six",
    git_fork => "git-fork",
    globe => "globe",
    hand_palm => "hand-palm",
    image => "image",
    info => "info",
    lightning => "lightning",
    list_checks => "list-checks",
    lock_simple => "lock-simple",
    lock_simple_open => "lock-simple-open",
    pencil_simple => "pencil-simple",
    plugs_connected => "plugs-connected",
    plus => "plus",
    question => "question",
    sparkle => "sparkle",
    square => "square",
    star => "star",
    terminal_window => "terminal-window",
    trash => "trash",
    tree_structure => "tree-structure",
    user => "user",
    warning => "warning",
    wrench => "wrench",
    x => "x",
);

icon_set!("fill";
    check_square_fill => "check-square-fill",
    lock_simple_fill => "lock-simple-fill",
    play_fill => "play-fill",
    stop_fill => "stop-fill",
);
