//! The GUI-only install reminder dialog.

use super::*;

/// State of the install reminder shown at GUI startup.
pub(super) struct InstallPrompt {
    remember: bool,
    installing: bool,
    error: Option<String>,
}

impl InstallPrompt {
    pub(super) const fn new() -> Self {
        Self {
            remember: false,
            installing: false,
            error: None,
        }
    }
}

impl RinView {
    pub(super) fn render_install_dialog(&self, cx: &Context<'_, Self>) -> Option<AnyElement> {
        let prompt = self.install_prompt.as_ref()?;
        let s = Scale(self.zoom);
        let mut card = div()
            .id("install-dialog")
            .occlude()
            .w(s.px(380.))
            .flex()
            .flex_col()
            .gap(s.px(12.))
            .p(s.px(20.))
            .rounded(s.px(10.))
            .bg(rgb(theme::bg_raised()))
            .border_1()
            .border_color(rgb(theme::line_strong()))
            .shadow_lg()
            .child(
                div()
                    .text_size(s.px(18.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(theme::fg_strong()))
                    .child("Welcome!"),
            )
            .child(
                div()
                    .text_size(s.px(12.5))
                    .text_color(rgb(theme::fg()))
                    .child(
                        "This is my personal AI Agent. For a more convenient experience, you can install it now, or type `/install-rin` to install it.",
                    ),
            )
            .child(Self::render_install_checkbox(s, prompt, cx));
        if let Some(error) = prompt.error.as_deref() {
            card = card.child(
                div()
                    .text_size(s.px(11.5))
                    .text_color(tone(theme::red(), 0.95))
                    .child(error.to_string()),
            );
        }
        card = card.child(Self::render_install_buttons(s, prompt, cx));
        Some(
            div()
                .id("install-backdrop")
                .occlude()
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .bottom_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(tone(0x00_0000, 0.35))
                .child(card)
                .into_any_element(),
        )
    }

    fn render_install_checkbox(
        s: Scale,
        prompt: &InstallPrompt,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        div()
            .id("install-remember")
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(7.))
            .cursor_pointer()
            .on_click(cx.listener(|this, _event: &ClickEvent, _window, cx| {
                if let Some(prompt) = this.install_prompt.as_mut() {
                    prompt.remember = !prompt.remember;
                    cx.notify();
                }
            }))
            .child(
                div()
                    .size(s.px(14.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(s.px(3.))
                    .border_1()
                    .border_color(rgb(theme::line_strong()))
                    .when(prompt.remember, |box_| {
                        box_.bg(rgb(theme::accent()))
                            .border_color(rgb(theme::accent()))
                    })
                    .when(prompt.remember, |box_| {
                        box_.child(
                            icons::check()
                                .size(s.px(10.))
                                .text_color(rgb(theme::bg_editor())),
                        )
                    }),
            )
            .child(
                div()
                    .text_size(s.px(12.))
                    .text_color(tone(theme::fg(), 0.8))
                    .child("Do not remind me again"),
            )
            .into_any_element()
    }

    fn render_install_buttons(
        s: Scale,
        prompt: &InstallPrompt,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let cancel = div()
            .id("install-cancel")
            .px(s.px(12.))
            .py(s.px(6.))
            .rounded(s.px(5.))
            .border_1()
            .border_color(rgb(theme::line()))
            .when(prompt.installing, |button| button.opacity(0.5))
            .cursor_pointer()
            .hover(|style| style.bg(rgb(theme::bg_hover())))
            .on_click(cx.listener(|this, _event: &ClickEvent, _window, cx| {
                this.cancel_install_prompt(cx);
            }))
            .child(
                div()
                    .text_size(s.px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(theme::fg()))
                    .child("CANCEL"),
            );
        let install = div()
            .id("install-confirm")
            .px(s.px(12.))
            .py(s.px(6.))
            .rounded(s.px(5.))
            .bg(rgb(theme::accent()))
            .when(prompt.installing, |button| button.opacity(0.5))
            .cursor_pointer()
            .on_click(cx.listener(|this, _event: &ClickEvent, _window, cx| {
                this.install_rin(cx);
            }))
            .child(
                div()
                    .text_size(s.px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(theme::bg_editor()))
                    .child(if prompt.installing {
                        "INSTALLING"
                    } else {
                        "INSTALL"
                    }),
            );
        div()
            .flex()
            .flex_row()
            .justify_end()
            .gap(s.px(8.))
            .child(cancel)
            .child(install)
            .into_any_element()
    }

    pub(super) fn install_rin(&mut self, cx: &mut Context<'_, Self>) {
        let Some(prompt) = self.install_prompt.as_mut() else {
            return;
        };
        if prompt.installing {
            return;
        }
        prompt.installing = true;
        prompt.error = None;
        self.send_command(CommandBody::InstallRin, cx);
        cx.notify();
    }

    pub(super) fn cancel_install_prompt(&mut self, cx: &mut Context<'_, Self>) {
        let Some(prompt) = self.install_prompt.as_ref() else {
            return;
        };
        if prompt.installing {
            return;
        }
        if prompt.remember {
            crate::state::dismiss_install_prompt();
        }
        self.install_prompt = None;
        cx.notify();
    }

    pub(super) fn on_install_result(
        &mut self,
        result: Result<PathBuf, String>,
        cx: &mut Context<'_, Self>,
    ) {
        match result {
            Ok(_) => {
                self.install_prompt = None;
                cx.notify();
            }
            Err(message) => {
                if let Some(prompt) = self.install_prompt.as_mut() {
                    prompt.installing = false;
                    prompt.error = Some(message);
                    cx.notify();
                } else {
                    self.show_error(message, cx);
                }
            }
        }
    }
}
