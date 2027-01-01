//! Settings popup: UI scale, theme preference, accent colors, background image and custom colors.

use super::overlays::animate_popover;
use super::window::normalized_zoom;
use super::*;

const THEME_OPTIONS: [(ThemePreference, &str); 3] = [
    (ThemePreference::Light, "Day"),
    (ThemePreference::Dark, "Night"),
    (ThemePreference::System, "System"),
];

const COLOR_OPTIONS: [(ThemeColor, &str); 7] = [
    (ThemeColor::Blue, "Blue"),
    (ThemeColor::Green, "Green"),
    (ThemeColor::Yellow, "Yellow"),
    (ThemeColor::Red, "Red"),
    (ThemeColor::Purple, "Purple"),
    (ThemeColor::Custom, "Custom"),
    (ThemeColor::BackgroundImage, "From image"),
];

impl RinView {
    pub(super) fn new_color_input(
        window: &mut Window,
        cx: &mut Context<'_, Self>,
        color: u32,
    ) -> Entity<TextareaState> {
        let text = format!("#{color:06x}");
        cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 1)
                .default_value(text)
        })
    }

    pub(super) fn on_zoom_slider_event(
        &mut self,
        event: &SliderEvent,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if let SliderEvent::Change(value) = event {
            let zoom = normalized_zoom(value.end() / 100.);
            self.set_zoom(zoom, window, cx);
        }
    }

    pub(super) fn on_opacity_slider_event(
        &mut self,
        event: &SliderEvent,
        cx: &mut Context<'_, Self>,
    ) {
        if let SliderEvent::Change(value) = event {
            self.appearance.background_opacity = (value.end() / 100.).clamp(0., 1.);
            self.persist_ui_state();
            cx.notify();
        }
    }

    pub(super) fn on_blur_slider_event(
        &mut self,
        event: &SliderEvent,
        cx: &mut Context<'_, Self>,
    ) {
        if let SliderEvent::Change(value) = event {
            let blur = (value.end() / 100.).clamp(0., 1.);
            if (blur - self.appearance.background_blur).abs() < f32::EPSILON {
                return;
            }
            self.appearance.background_blur = blur;
            self.persist_ui_state();
            if self.appearance.background_image.is_some() {
                let target = blur;
                cx.spawn(async move |this, cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(120))
                        .await;
                    let _ = this.update(cx, |view, cx| {
                        if (view.appearance.background_blur - target).abs() < f32::EPSILON
                            && let Some(path) = view.appearance.background_image.clone()
                        {
                            view.reload_background(path, cx);
                        }
                    });
                })
                .detach();
            }
            cx.notify();
        }
    }

    pub(super) fn on_custom_color_event(
        &mut self,
        target: CustomColorTarget,
        input: &Entity<TextareaState>,
        event: &InputEvent,
        _window: &Window,
        cx: &mut Context<'_, Self>,
    ) {
        if !matches!(event, InputEvent::Change) {
            return;
        }
        let Some(color) = parse_hex_color(&input.read(cx).value()) else {
            return;
        };
        match target {
            CustomColorTarget::LightBackground => self.appearance.custom_light_bg = color,
            CustomColorTarget::DarkBackground => self.appearance.custom_dark_bg = color,
            CustomColorTarget::Primary => self.appearance.custom_primary = color,
        }
        self.appearance.theme_color = ThemeColor::Custom;
        self.apply_theme(self.appearance.dark, cx);
        self.persist_ui_state();
    }

    pub(super) fn set_theme_preference(
        &mut self,
        theme: ThemePreference,
        window: &Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.appearance.theme == theme {
            return;
        }
        self.appearance.theme = theme;
        let dark = theme.resolve(theme::appearance_is_dark(window.appearance()));
        self.apply_theme(dark, cx);
        self.persist_ui_state();
    }

    pub(super) fn set_theme_color(&mut self, color: ThemeColor, cx: &mut Context<'_, Self>) {
        if self.appearance.theme_color == color {
            return;
        }
        self.appearance.theme_color = color;
        self.apply_theme(self.appearance.dark, cx);
        self.persist_ui_state();
    }

    pub(super) fn pick_background_image(window: &Window, cx: &Context<'_, Self>) {
        let options = PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Select background image".into()),
        };
        cx.spawn_in(window, async move |this, cx| {
            let receiver = match cx.update(|_window, cx| cx.prompt_for_paths(options)) {
                Ok(receiver) => receiver,
                Err(error) => {
                    eprintln!("rin: cannot open image picker: {error}");
                    return;
                }
            };
            let paths = match receiver.await {
                Ok(Ok(Some(paths))) => paths,
                Ok(Ok(None)) => return,
                Ok(Err(error)) => {
                    eprintln!("rin: image picker failed: {error}");
                    return;
                }
                Err(error) => {
                    eprintln!("rin: image picker dropped: {error:?}");
                    return;
                }
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            if this
                .update(cx, |view, cx| view.set_background_image(path, cx))
                .is_err()
            {
                eprintln!("rin: image picker result dropped: view closed");
            }
        })
        .detach();
    }

    pub(super) fn set_background_image(&mut self, path: PathBuf, cx: &mut Context<'_, Self>) {
        self.appearance.background_accent = None;
        self.appearance.background_image = Some(path.clone());
        self.start_background_load(path, cx);
        self.apply_theme(self.appearance.dark, cx);
        self.persist_ui_state();
    }

    pub(super) fn clear_background_image(&mut self, cx: &mut Context<'_, Self>) {
        if self.appearance.background_image.take().is_none() {
            return;
        }
        self.stop_background_load();
        self.appearance.background_accent = None;
        self.apply_theme(self.appearance.dark, cx);
        self.persist_ui_state();
    }

    pub(super) fn render_settings_popover(&self, cx: &Context<'_, Self>) -> AnyElement {
        let s = Scale(self.zoom);
        let top = s.px(40.);
        let mono = theme::mono(cx);
        let popover = div()
            .id("settings-pop")
            .occlude()
            .absolute()
            .top(top)
            .right(s.px(8.))
            .w(s.px(260.))
            .p(s.px(7.))
            .flex()
            .flex_col()
            .bg(rgb(theme::bg_popup()))
            .border_1()
            .border_color(rgb(theme::line_popup()))
            .rounded(s.px(6.))
            .shadow_lg()
            .child(Self::settings_header(s))
            .child(
                div()
                    .id("settings-pop-body")
                    .flex()
                    .flex_col()
                    .gap(s.px(4.))
                    .max_h(s.px(420.))
                    .overflow_y_scroll()
                    .child(Self::settings_slider_row(
                        s,
                        &mono,
                        "Scale",
                        &self.zoom_slider,
                        format!("{:.0}%", self.zoom * 100.),
                    ))
                    .child(self.settings_theme_row(s, cx))
                    .child(self.settings_color_row(s, cx))
                    .child(self.settings_background_row(s, cx))
                    .child(Self::settings_slider_row(
                        s,
                        &mono,
                        "Alpha",
                        &self.opacity_slider,
                        format!("{:.0}%", self.appearance.background_opacity * 100.),
                    ))
                    .child(Self::settings_slider_row(
                        s,
                        &mono,
                        "Blur",
                        &self.blur_slider,
                        format!("{:.0}%", self.appearance.background_blur * 100.),
                    ))
                    .child(self.settings_custom_rows(s, cx)),
            );
        animate_popover("settings-pop-enter", popover, top, s.px(SURFACE_RISE))
    }

    fn settings_header(s: Scale) -> AnyElement {
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(4.))
            .pb(s.px(1.))
            .child(
                icons::gear_six()
                    .size(s.px(11.))
                    .text_color(rgb(theme::accent())),
            )
            .child(
                div()
                    .flex_1()
                    .text_size(s.px(11.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(theme::fg_strong()))
                    .child("Settings"),
            )
            .into_any_element()
    }

    fn settings_label(s: Scale, text: &'static str) -> Div {
        div()
            .w(s.px(42.))
            .flex_none()
            .text_size(s.px(9.))
            .text_color(rgb(theme::fg_dim()))
            .child(text)
    }

    fn settings_slider_row(
        s: Scale,
        mono: &SharedString,
        label: &'static str,
        slider: &Entity<SliderState>,
        value: String,
    ) -> AnyElement {
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(4.))
            .child(Self::settings_label(s, label))
            .child(
                div().flex_1().min_w_0().child(
                    Slider::new(slider)
                        .bg(rgb(theme::accent()))
                        .text_color(rgb(theme::accent())),
                ),
            )
            .child(
                div()
                    .w(s.px(30.))
                    .flex_none()
                    .text_right()
                    .font_family(mono.clone())
                    .text_size(s.px(9.))
                    .text_color(rgb(theme::fg_dim()))
                    .child(value),
            )
            .into_any_element()
    }

    fn settings_theme_row(&self, s: Scale, cx: &Context<'_, Self>) -> AnyElement {
        let items = THEME_OPTIONS
            .iter()
            .enumerate()
            .map(|(index, &(preference, label))| {
                let active = self.appearance.theme == preference;
                let icon = match preference {
                    ThemePreference::Light => icons::sun(),
                    ThemePreference::Dark => icons::moon(),
                    ThemePreference::System => icons::desktop(),
                };
                let button = div()
                    .id(("settings-theme", index))
                    .flex()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .py(s.px(2.))
                    .rounded(s.px(3.))
                    .border_1()
                    .border_color(rgb(if active {
                        theme::accent()
                    } else {
                        theme::line()
                    }))
                    .when(active, |button| button.bg(tone(theme::accent(), 0.16)))
                    .cursor_pointer()
                    .hover(|style| style.bg(tone(theme::fg(), 0.08)))
                    .child(icon.size(s.px(11.)).text_color(rgb(if active {
                        theme::fg_strong()
                    } else {
                        theme::fg_dim()
                    })))
                    .on_click(cx.listener(move |this, _event: &ClickEvent, window, cx| {
                        this.set_theme_preference(preference, window, cx);
                    }));
                with_tooltip(button, label).into_any_element()
            });
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(4.))
            .child(Self::settings_label(s, "Theme"))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_1()
                    .min_w_0()
                    .gap(s.px(3.))
                    .children(items),
            )
            .into_any_element()
    }

    fn settings_color_row(&self, s: Scale, cx: &Context<'_, Self>) -> AnyElement {
        let items = COLOR_OPTIONS
            .iter()
            .enumerate()
            .map(|(index, &(color, label))| {
                let active = self.appearance.theme_color == color;
                let swatch = theme::option_color(
                    color,
                    self.appearance.dark,
                    self.appearance.background_accent,
                    self.appearance.custom_primary,
                );
                let button = div()
                    .id(("settings-color", index))
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(s.px(18.))
                    .rounded(s.px(3.))
                    .border_1()
                    .border_color(rgb(if active {
                        theme::accent()
                    } else {
                        theme::line()
                    }))
                    .when(active, |button| button.bg(tone(theme::accent(), 0.14)))
                    .cursor_pointer()
                    .hover(|style| style.bg(tone(theme::fg(), 0.08)))
                    .child(Self::color_swatch(s, color, swatch))
                    .on_click(cx.listener(move |this, _event: &ClickEvent, _window, cx| {
                        this.set_theme_color(color, cx);
                    }));
                with_tooltip(button, label).into_any_element()
            });
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(4.))
            .child(Self::settings_label(s, "Color"))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_1()
                    .min_w_0()
                    .gap(s.px(2.))
                    .children(items),
            )
            .into_any_element()
    }

    fn color_swatch(s: Scale, color: ThemeColor, swatch: u32) -> AnyElement {
        let dot = div().size(s.px(9.)).rounded_full().overflow_hidden();
        if color == ThemeColor::Custom {
            return dot
                .flex()
                .flex_row()
                .child(div().flex_1().h_full().bg(rgb(0xe5_4b4b)))
                .child(div().flex_1().h_full().bg(rgb(0xf0_9a3e)))
                .child(div().flex_1().h_full().bg(rgb(0xe8_d44b)))
                .child(div().flex_1().h_full().bg(rgb(0x55_c46a)))
                .child(div().flex_1().h_full().bg(rgb(0x4b_9b_e5)))
                .child(div().flex_1().h_full().bg(rgb(0x9a_63_d9)))
                .into_any_element();
        }
        dot.bg(rgb(swatch)).into_any_element()
    }

    fn settings_background_row(&self, s: Scale, cx: &Context<'_, Self>) -> AnyElement {
        let mono = theme::mono(cx);
        let name = self
            .appearance
            .background_image
            .as_deref()
            .and_then(Path::file_name)
            .map_or_else(
                || "None".to_string(),
                |name| name.to_string_lossy().into_owned(),
            );
        let choose = Self::settings_icon_button(s, "settings-bg-choose", icons::folder_open())
            .on_click(cx.listener(|_this, _event: &ClickEvent, window, cx| {
                Self::pick_background_image(window, cx);
            }));
        let choose = with_tooltip(choose, "Background image").into_any_element();
        let mut buttons = vec![choose];
        if self.appearance.background_image.is_some() {
            let clear = Self::settings_icon_button(s, "settings-bg-clear", icons::x()).on_click(
                cx.listener(|this, _event: &ClickEvent, _window, cx| {
                    this.clear_background_image(cx);
                }),
            );
            buttons.push(with_tooltip(clear, "Clear image").into_any_element());
        }
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(4.))
            .child(Self::settings_label(s, "Image"))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family(mono)
                    .text_size(s.px(9.))
                    .text_color(rgb(theme::fg_dim()))
                    .child(name),
            )
            .children(buttons)
            .into_any_element()
    }

    fn settings_icon_button(s: Scale, id: &'static str, icon: Svg) -> Stateful<Div> {
        div()
            .id(id)
            .flex()
            .items_center()
            .justify_center()
            .flex_none()
            .size(s.px(18.))
            .rounded(s.px(3.))
            .border_1()
            .border_color(rgb(theme::line()))
            .cursor_pointer()
            .hover(|style| style.bg(tone(theme::fg(), 0.08)))
            .child(icon.size(s.px(10.)).text_color(rgb(theme::fg_dim())))
    }

    fn settings_custom_rows(&self, s: Scale, cx: &Context<'_, Self>) -> AnyElement {
        let mono = theme::mono(cx);
        div()
            .flex()
            .flex_col()
            .gap(s.px(3.))
            .child(Self::custom_color_row(
                s,
                &mono,
                "Light",
                self.appearance.custom_light_bg,
                &self.color_light_input,
            ))
            .child(Self::custom_color_row(
                s,
                &mono,
                "Dark",
                self.appearance.custom_dark_bg,
                &self.color_dark_input,
            ))
            .child(Self::custom_color_row(
                s,
                &mono,
                "Primary",
                self.appearance.custom_primary,
                &self.color_primary_input,
            ))
            .into_any_element()
    }

    fn custom_color_row(
        s: Scale,
        mono: &SharedString,
        label: &'static str,
        color: u32,
        input: &Entity<TextareaState>,
    ) -> AnyElement {
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(s.px(4.))
            .child(Self::settings_label(s, label))
            .child(
                div()
                    .flex_none()
                    .size(s.px(10.))
                    .rounded(s.px(3.))
                    .bg(rgb(color))
                    .border_1()
                    .border_color(rgb(theme::line_strong())),
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .px(s.px(4.))
                    .py(s.px(1.))
                    .rounded(s.px(3.))
                    .border_1()
                    .border_color(rgb(theme::line_popup()))
                    .bg(rgb(theme::bg_input()))
                    .child(
                        Textarea::new(input)
                            .appearance(false)
                            .bordered(false)
                            .w_full()
                            .font_family(mono.clone())
                            .text_size(s.px(9.))
                            .line_height(s.px(13.))
                            .text_color(rgb(theme::fg())),
                    ),
            )
            .into_any_element()
    }
}
pub(super) fn parse_hex_color(raw: &str) -> Option<u32> {
    let trimmed = raw.trim();
    let hex = trimmed.strip_prefix('#').unwrap_or(trimmed);
    if hex.len() != 6 || !hex.chars().all(|ch| ch.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(hex, 16)
        .ok()
        .map(|value| value & 0xff_ffff)
}

#[cfg(test)]
mod tests {
    use super::parse_hex_color;

    #[test]
    fn parses_hex_colors_with_or_without_hash() {
        assert_eq!(parse_hex_color("#6ea0ec"), Some(0x6e_a0ec));
        assert_eq!(parse_hex_color(" ff00aa "), Some(0xff_00aa));
        assert_eq!(parse_hex_color("#fff"), None);
        assert_eq!(parse_hex_color("#xyzxyz"), None);
    }
}
