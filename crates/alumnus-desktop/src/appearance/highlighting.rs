use alumnus_client_core::store::KeywordHighlighting;
use gpui::{Div, FontWeight, div, prelude::*};
use gpui_component::{Disableable as _, switch::Switch};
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
                let accessible = self
                    .messages
                    .format(&tr!("keyword_color", category = label.as_str()));
                let defaults = KeywordHighlighting::default();
                let presets = HighlightKind::ALL
                    .into_iter()
                    .map(|preset| {
                        (
                            category_label(preset, &self.messages),
                            preset.color(defaults),
                        )
                    })
                    .collect();
                setting_row(label).child(self.color_picker(
                    ("keyword-color", kind as usize),
                    (accessible, kind.color(settings)),
                    presets,
                    disabled || !settings.enabled,
                    move |this, color, window, cx| {
                        if !this.preferences.terminal.keyword_highlighting.enabled {
                            return false;
                        }
                        let mut next = this.preferences.clone();
                        let field = kind.color_field(&mut next.terminal.keyword_highlighting);
                        if *field != color {
                            *field = color;
                            this.save(next, Setting::KeywordHighlighting, window, cx);
                        }
                        true
                    },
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
