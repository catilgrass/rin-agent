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
    arrow_clockwise => "arrow-clockwise",
    arrow_down => "arrow-down",
    arrow_square_out => "arrow-square-out",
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
    circle_notch => "circle-notch",
    clock => "clock",
    database => "database",
    desktop => "desktop",
    dots_six_vertical => "dots-six-vertical",
    eye => "eye",
    file_text => "file-text",
    folder_open => "folder-open",
    folder_simple => "folder-simple",
    folder_simple_dashed => "folder-simple-dashed",
    gear_six => "gear-six",
    git_fork => "git-fork",
    hand_palm => "hand-palm",
    hard_drives => "hard-drives",
    image => "image",
    info => "info",
    lightning => "lightning",
    list_checks => "list-checks",
    link_simple => "link-simple",
    lock_simple_open => "lock-simple-open",
    magnifying_glass => "magnifying-glass",
    moon => "moon",
    paperclip => "paperclip",
    pencil_simple => "pencil-simple",
    plugs_connected => "plugs-connected",
    plus => "plus",
    power => "power",
    push_pin => "push-pin",
    question => "question",
    sparkle => "sparkle",
    square => "square",
    star => "star",
    sun => "sun",
    terminal_window => "terminal-window",
    trash => "trash",
    user => "user",
    warning => "warning",
    wrench => "wrench",
    x => "x",
);

icon_set!("fill";
    check_square_fill => "check-square-fill",
    folder_simple_fill => "folder-simple-fill",
    lock_simple_fill => "lock-simple-fill",
    pause_fill => "pause-fill",
    play_fill => "play-fill",
    push_pin_fill => "push-pin-fill",
    stop_fill => "stop-fill",
);

macro_rules! provider_icon_set {
    ($($name:ident => $file:literal),* $(,)?) => {
        $(
            fn $name() -> Svg {
                svg().data(include_bytes!(concat!(
                    env!("RIN_PROVIDER_ICONS_DIR"),
                    "/",
                    $file
                )))
            }
        )*
    };
}

provider_icon_set!(
    deepseek_provider => "deepseek.svg",
    openai_provider => "openai.svg",
    anthropic_provider => "anthropic.svg",
    stepfun_provider => "stepfun.svg",
    kimi_provider => "kimi.svg",
    glm_provider => "glm.svg",
    mimo_provider => "mimo.svg",
    minimax_provider => "minimax.svg",
    hunyuan_provider => "hunyuan.svg",
    gemini_provider => "gemini.svg",
);

/// Returns the provider brand icon for a compiled catalog icon key.
#[must_use]
pub fn provider(name: &str) -> Option<Svg> {
    match name {
        "deepseek" => Some(deepseek_provider()),
        "openai" => Some(openai_provider()),
        "anthropic" => Some(anthropic_provider()),
        "stepfun" => Some(stepfun_provider()),
        "kimi" => Some(kimi_provider()),
        "glm" => Some(glm_provider()),
        "mimo" => Some(mimo_provider()),
        "minimax" => Some(minimax_provider()),
        "hunyuan" => Some(hunyuan_provider()),
        "gemini" => Some(gemini_provider()),
        _ => None,
    }
}
