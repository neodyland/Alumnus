use alumnus_client_core::store::TerminalPreferences;
use gpui::{Div, Entity, FontWeight, Subscription, Task, Window, div, prelude::*, px};
use gpui_component::{
    Disableable as _,
    input::{Input, InputEvent, InputState},
    switch::Switch,
};

use super::{Appearance, Setting};
use crate::{tr, ui};

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum TerminalNumber {
    Keepalive,
    Scrollback,
}

impl TerminalNumber {
    pub(super) const ALL: [Self; 2] = [Self::Keepalive, Self::Scrollback];

    fn max(self) -> u32 {
        match self {
            Self::Keepalive => u32::MAX,
            Self::Scrollback => TerminalPreferences::MAX_SCROLLBACK_ROWS,
        }
    }

    fn value(self, settings: &mut TerminalPreferences) -> &mut u32 {
        match self {
            Self::Keepalive => &mut settings.keepalive_interval_secs,
            Self::Scrollback => &mut settings.scrollback_rows,
        }
    }
}

pub(super) struct NumberSetting {
    input: Entity<InputState>,
    invalid: bool,
    pub(super) autosave: Option<Task<()>>,
    _events: Subscription,
}

impl NumberSetting {
    pub(super) fn new(
        field: TerminalNumber,
        mut preferences: TerminalPreferences,
        window: &mut Window,
        cx: &mut Context<Appearance>,
    ) -> Self {
        let value = field.value(&mut preferences).to_string();
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(value)
                .validate(|text, _| text.bytes().all(|byte| byte.is_ascii_digit()))
        });
        let events = cx.subscribe_in(
            &input,
            window,
            move |this, _, event, window, cx| match event {
                InputEvent::Change => this.schedule_terminal_number_save(field, window, cx),
                InputEvent::PressEnter { .. } => this.save_terminal_number(field, window, cx),
                _ => {}
            },
        );
        Self {
            input,
            invalid: false,
            autosave: None,
            _events: events,
        }
    }

    fn number(&self, field: TerminalNumber, cx: &gpui::App) -> Option<u32> {
        self.input
            .read(cx)
            .value()
            .parse::<u32>()
            .ok()
            .filter(|number| *number <= field.max())
    }
}

impl Appearance {
    pub(crate) fn invalid_terminal_numbers(&self, cx: &gpui::App) -> bool {
        self.terminal_numbers.as_ref().is_some_and(|numbers| {
            TerminalNumber::ALL
                .into_iter()
                .zip(numbers)
                .any(|(field, setting)| setting.number(field, cx).is_none())
        })
    }

    pub(crate) fn discard_invalid_terminal_numbers(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(numbers) = &mut self.terminal_numbers else {
            return;
        };
        let mut preferences = self.preferences.terminal;
        for (field, setting) in TerminalNumber::ALL.into_iter().zip(numbers) {
            if setting.number(field, cx).is_none() {
                setting.autosave = None;
                setting.invalid = false;
                let value = field.value(&mut preferences).to_string();
                setting
                    .input
                    .update(cx, |input, cx| input.set_value(value, window, cx));
            }
        }
        cx.notify();
    }

    fn schedule_terminal_number_save(
        &mut self,
        field: TerminalNumber,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(numbers) = &mut self.terminal_numbers else {
            return;
        };
        let setting = &mut numbers[field as usize];
        setting.invalid = false;
        let clock = cx.background_executor().clone();
        setting.autosave = Some(cx.spawn_in(window, async move |this, window| {
            clock.timer(ui::AUTOSAVE_DELAY).await;
            let _ = this.update_in(window, |this, window, cx| {
                this.save_terminal_number(field, window, cx);
            });
        }));
        cx.notify();
    }

    fn save_terminal_number(
        &mut self,
        field: TerminalNumber,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.pending {
            self.schedule_terminal_number_save(field, window, cx);
            return;
        }
        let Some(numbers) = &mut self.terminal_numbers else {
            return;
        };
        let setting = &mut numbers[field as usize];
        setting.autosave = None;
        let number = setting.number(field, cx);
        setting.invalid = number.is_none();
        cx.notify();
        let Some(number) = number else {
            return;
        };
        let mut next = self.preferences.clone();
        let value = field.value(&mut next.terminal);
        if *value != number {
            *value = number;
            self.save(next, Setting::TerminalNumber(field), window, cx);
        }
    }

    pub(super) fn terminal_number_settings(&self, numbers: &[NumberSetting; 2]) -> Div {
        div()
            .flex()
            .flex_col()
            .gap_4()
            .children(
                TerminalNumber::ALL
                    .into_iter()
                    .zip(numbers)
                    .map(|(field, setting)| {
                        let (title, description, label, invalid) = match field {
                            TerminalNumber::Keepalive => (
                                self.messages.format(&tr!("keepalive_interval")),
                                self.messages.format(&tr!("keepalive_interval_description")),
                                self.messages.format(&tr!("keepalive_interval_seconds")),
                                self.messages.format(&tr!(
                                    "keepalive_interval_invalid",
                                    seconds = u64::from(field.max())
                                )),
                            ),
                            TerminalNumber::Scrollback => (
                                self.messages.format(&tr!("terminal_scrollback")),
                                self.messages.format(&tr!(
                                    "terminal_scrollback_description",
                                    rows = u64::from(field.max())
                                )),
                                self.messages.format(&tr!("terminal_scrollback_rows")),
                                self.messages.format(&tr!(
                                    "terminal_scrollback_invalid",
                                    rows = u64::from(field.max())
                                )),
                            ),
                        };
                        ui::section(title)
                            .child(
                                div()
                                    .text_size(px(ui::TEXT_SM))
                                    .text_color(ui::MUTED.rgb())
                                    .child(description),
                            )
                            .child(ui::labeled_field(
                                label.clone(),
                                Input::new(&setting.input)
                                    .aria_label(label)
                                    .h(px(ui::FIELD_HEIGHT))
                                    .disabled(self.pending),
                            ))
                            .when(setting.invalid, |section| {
                                section.child(div().text_color(ui::ERROR.rgb()).child(invalid))
                            })
                            .when(
                                self.error == Some(Setting::TerminalNumber(field)),
                                |section| section.child(self.terminal_limit_save_error()),
                            )
                    }),
            )
    }

    pub(super) fn post_quantum_setting(&self, cx: &Context<Self>) -> Div {
        let title = self.messages.format(&tr!("post_quantum_key_exchange"));
        ui::section_surface()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(div().font_weight(FontWeight::SEMIBOLD).child(title.clone()))
                            .child(
                                div()
                                    .text_size(px(ui::TEXT_SM))
                                    .text_color(ui::MUTED.rgb())
                                    .child(
                                        self.messages
                                            .format(&tr!("post_quantum_key_exchange_description")),
                                    ),
                            ),
                    )
                    .child(
                        Switch::new("post-quantum-key-exchange")
                            .accessibility_label(title)
                            .checked(self.preferences.terminal.post_quantum_key_exchange)
                            .disabled(self.store.is_none() || self.pending)
                            .on_change(cx.listener(|this, &enabled: &bool, window, cx| {
                                let mut next = this.preferences.clone();
                                next.terminal.post_quantum_key_exchange = enabled;
                                this.save(next, Setting::PostQuantumKeyExchange, window, cx);
                            })),
                    ),
            )
            .when(
                self.error == Some(Setting::PostQuantumKeyExchange),
                |section| section.child(self.terminal_limit_save_error()),
            )
    }

    fn terminal_limit_save_error(&self) -> Div {
        div()
            .text_color(ui::ERROR.rgb())
            .child(self.messages.format(&tr!("terminal_settings_save_failed")))
    }
}
