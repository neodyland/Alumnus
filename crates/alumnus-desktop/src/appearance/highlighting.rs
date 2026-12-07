use alumnus_client_core::store::KeywordHighlighting;
use gpui::{
    Anchor, AnyElement, Div, ElementId, Focusable as _, FontWeight, KeyDownEvent, Window, div,
    prelude::*, px, rgb,
};
use gpui_component::{
    Disableable as _,
    button::{Button, ButtonVariants as _},
    input::InputState,
    popover::{Popover, PopoverState},
    switch::Switch,
};
use mf2::{Message, native::NativeI18n};

use super::{Appearance, Setting, setting_row};
use crate::{terminal::highlighting::HighlightKind, tr, ui};

impl Appearance {
    pub(super) fn keyword_highlight_settings(&self, cx: &Context<Self>) -> Div {
        let settings = self.preferences.terminal.keyword_highlighting;
        let disabled = self.store.is_none() || self.pending;
        let title = self.messages.format(&tr!("keyword_highlighting"));
        ui::section_surface()
            .gap_1()
            .child(
                setting_row(title.clone())
                    .font_weight(FontWeight::SEMIBOLD)
                    .mb_1()
                    .child(
                        Switch::new("keyword-highlighting")
                            .accessibility_label(title)
                            .checked(settings.enabled)
                            .disabled(disabled)
                            .on_change(cx.listener(|this, &enabled: &bool, window, cx| {
                                let mut next = this.preferences.clone();
                                next.terminal.keyword_highlighting.enabled = enabled;
                                this.save(next, Setting::KeywordHighlighting, window, cx);
                            })),
                    ),
            )
            .children(HighlightKind::ALL.map(|kind| {
                let label = category_label(kind, &self.messages);
                setting_row(label.clone()).child(self.keyword_color_picker(
                    kind,
                    kind.color(settings),
                    label,
                    disabled || !settings.enabled,
                    cx,
                ))
            }))
            .when(
                self.error == Some(Setting::KeywordHighlighting),
                |section| {
                    section.child(
                        div()
                            .text_color(ui::ERROR.rgb())
                            .child(self.messages.format(&tr!("terminal_settings_save_failed"))),
                    )
                },
            )
    }

    fn keyword_color_picker(
        &self,
        kind: HighlightKind,
        color: u32,
        label: String,
        disabled: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let label = self
            .messages
            .format(&tr!("keyword_color", category = label.as_str()));
        let trigger = color_swatch("keyword-color", color, 50., 25.)
            .accessibility_label(label.clone())
            .tooltip(hex_color(color))
            .disabled(disabled);
        if disabled {
            return div()
                .id(("keyword-color-row", kind as usize))
                .child(trigger.opacity(0.55))
                .into_any_element();
        }
        let target = cx.weak_entity();
        let messages = self.messages.clone();
        Popover::new(("keyword-color-picker", kind as usize))
            .anchor(Anchor::TopRight)
            .offset(px(6.))
            .trigger(trigger)
            .content(move |_, window, cx| {
                let input = window.use_state(cx, |window, cx| {
                    InputState::new(window, cx).default_value(hex_color(color))
                });
                let value = parse_hex_color(input.read(cx).value().as_ref());
                let input_focus = input.focus_handle(cx);
                let target = target.clone();
                let commit = move |popover: &mut PopoverState,
                                   color,
                                   window: &mut Window,
                                   cx: &mut Context<PopoverState>| {
                    let saved = target.update(cx, |this, cx| {
                        if this.pending || !this.preferences.terminal.keyword_highlighting.enabled {
                            return false;
                        }
                        let mut next = this.preferences.clone();
                        let field = kind.color_field(&mut next.terminal.keyword_highlighting);
                        if *field != color {
                            *field = color;
                            this.save(next, Setting::KeywordHighlighting, window, cx);
                        }
                        true
                    });
                    if matches!(saved, Ok(true)) {
                        popover.dismiss(window, cx);
                    }
                };
                let confirm_hex = commit.clone();
                let confirm_enter = commit.clone();
                let defaults = KeywordHighlighting::default();
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .w(px(238.))
                    .capture_key_down(cx.listener(
                        move |popover, event: &KeyDownEvent, window, cx| {
                            if event.keystroke.key == "enter"
                                && input_focus.is_focused(window)
                                && let Some(value) = value
                            {
                                confirm_enter(popover, value, window, cx);
                                cx.stop_propagation();
                            }
                        },
                    ))
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(label.clone()))
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .children(HighlightKind::ALL.map(|preset| {
                                let preset_color = preset.color(defaults);
                                let select_preset = commit.clone();
                                color_swatch(
                                    ("keyword-color-preset", preset as usize),
                                    preset_color,
                                    27.,
                                    25.,
                                )
                                .accessibility_label(category_label(preset, &messages))
                                .tooltip(hex_color(preset_color))
                                .on_click(cx.listener(
                                    move |popover, _, window, cx| {
                                        select_preset(popover, preset_color, window, cx);
                                    },
                                ))
                            })),
                    )
                    .child(
                        div()
                            .flex()
                            .items_end()
                            .gap_2()
                            .child(div().min_w_0().flex_1().child(ui::field(
                                messages.format(&tr!("keyword_hex_color")),
                                &input,
                            )))
                            .child(
                                Button::new("apply-keyword-color")
                                    .primary()
                                    .h(px(ui::FIELD_HEIGHT))
                                    .label(messages.format(&tr!("apply_keyword_color")))
                                    .disabled(value.is_none())
                                    .on_click(cx.listener(move |popover, _, window, cx| {
                                        if let Some(value) = value {
                                            confirm_hex(popover, value, window, cx);
                                        }
                                    })),
                            ),
                    )
            })
            .into_any_element()
    }
}

fn color_swatch(id: impl Into<ElementId>, color: u32, width: f32, height: f32) -> Button {
    Button::new(id)
        .ghost()
        .p_0()
        .w(px(width))
        .h(px(height))
        .child(
            div()
                .w(px(width))
                .h(px(height))
                .rounded(px(6.))
                .bg(rgb(color)),
        )
}

fn category_label(kind: HighlightKind, messages: &NativeI18n) -> String {
    fn text(messages: &NativeI18n, message: impl Message) -> String {
        messages.format(&message)
    }
    match kind {
        HighlightKind::Error => text(messages, tr!("keyword_error")),
        HighlightKind::Warning => text(messages, tr!("keyword_warning")),
        HighlightKind::Ok => text(messages, tr!("keyword_ok")),
        HighlightKind::Info => text(messages, tr!("keyword_info")),
        HighlightKind::Debug => text(messages, tr!("keyword_debug")),
        HighlightKind::Address => text(messages, tr!("keyword_address")),
    }
}

fn hex_color(color: u32) -> String {
    format!("#{color:06X}")
}

fn parse_hex_color(value: &str) -> Option<u32> {
    let value = value.trim();
    let hex = value.strip_prefix('#').unwrap_or(value);
    if hex.len() == 6 && hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        u32::from_str_radix(hex, 16).ok()
    } else {
        None
    }
}
