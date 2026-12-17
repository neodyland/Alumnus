use crate::device_data::DataReset;

use super::*;
use gpui_component::input::{Input, InputEvent, InputState};

pub(super) struct Retention {
    input: Entity<InputState>,
    _change: Subscription,
}

impl Retention {
    pub(super) fn new(days: u32, window: &mut Window, cx: &mut Context<Appearance>) -> Self {
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(days.to_string())
                .validate(|s, _| s.len() <= 4 && s.bytes().all(|byte| byte.is_ascii_digit()))
        });
        let change = cx.subscribe(&input, |_, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        Self {
            input,
            _change: change,
        }
    }

    fn days(&self, cx: &App) -> Option<u32> {
        self.input
            .read(cx)
            .value()
            .parse()
            .ok()
            .filter(|days| *days <= alumnus_client_core::store::session_logs::MAX_DAYS)
    }
}

impl Appearance {
    pub(super) fn data_settings(&self, cx: &Context<Self>) -> Div {
        let connections = self
            .owner
            .upgrade()
            .map_or_else(Vec::new, |owner| owner.read(cx).cache_reset_targets());
        let copy = |message: String| {
            div()
                .text_color(MUTED.rgb())
                .text_size(px(ui::TEXT_SM))
                .child(message)
        };
        div()
            .flex()
            .flex_col()
            .gap_4()
            .when_some(self.log_retention.as_ref(), |body, retention| {
                let capture = self.messages.format(&tr!("session_log_capture"));
                let label = self.messages.format(&tr!("session_log_retention"));
                let days = retention.days(cx);
                body.child(
                    ui::section(self.messages.format(&tr!("session_logs")))
                        .child(
                            setting_row(capture.clone()).child(
                                Switch::new("session-log-capture")
                                    .accessibility_label(capture)
                                    .checked(self.preferences.terminal.record_session_output)
                                    .disabled(self.pending)
                                    .on_change(cx.listener(|this, &enabled: &bool, window, cx| {
                                        let mut next = this.preferences.clone();
                                        next.terminal.record_session_output = enabled;
                                        this.save(next, Setting::SessionLogs, window, cx);
                                    })),
                            ),
                        )
                        .child(copy(self.messages.format(&tr!("session_log_capture_help"))))
                        .child(
                            setting_row(label.clone())
                                .child(
                                    Input::new(&retention.input)
                                        .aria_label(label)
                                        .w(px(82.))
                                        .h(px(ui::FIELD_HEIGHT))
                                        .disabled(self.pending),
                                )
                                .child(
                                    Button::new("save-session-retention")
                                        .outline()
                                        .label(self.messages.format(&tr!("save")))
                                        .disabled(
                                            self.pending
                                                || days.is_none()
                                                || days
                                                    == Some(
                                                        self.preferences.terminal.session_log_days,
                                                    ),
                                        )
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            if let Some(days) = this
                                                .log_retention
                                                .as_ref()
                                                .and_then(|input| input.days(cx))
                                            {
                                                let mut next = this.preferences.clone();
                                                next.terminal.session_log_days = days;
                                                this.save(next, Setting::SessionLogs, window, cx);
                                            }
                                        })),
                                ),
                        )
                        .child(
                            copy(self.messages.format(&tr!("session_log_days_help")))
                                .when(days.is_none(), |help| help.text_color(ERROR.rgb())),
                        )
                        .when(self.error == Some(Setting::SessionLogs), |section| {
                            section.child(
                                div().text_color(ERROR.rgb()).child(
                                    self.messages.format(&tr!("session_log_settings_failed")),
                                ),
                            )
                        }),
                )
            })
            .when(self.data_reset_blocked, |body| {
                body.child(
                    div()
                        .text_color(ERROR.rgb())
                        .child(self.messages.format(&tr!("data_reset_blocked"))),
                )
            })
            .child(
                ui::section(self.messages.format(&tr!("reset_sync_cache")))
                    .child(copy(self.messages.format(&tr!("reset_sync_cache_help"))))
                    .when(connections.is_empty(), |section| {
                        section.child(copy(
                            self.messages.format(&tr!("reset_sync_cache_no_connection")),
                        ))
                    })
                    .children(connections.into_iter().map(|(id, label)| {
                        div()
                            .id(SharedString::from(format!("reset-cloud-cache-{id}")))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(div().flex_1().min_w_0().truncate().child(label))
                            .child(self.data_reset_button(
                                "reset-cache",
                                self.messages.format(&tr!("reset_sync_cache")),
                                DataReset::SyncCache(id),
                                cx,
                            ))
                    })),
            )
            .child(
                ui::section(self.messages.format(&tr!("reset_device_data")))
                    .child(copy(self.messages.format(&tr!("reset_device_data_help"))))
                    .child(div().child(self.data_reset_button(
                        "reset-device",
                        self.messages.format(&tr!("reset_device_data")),
                        DataReset::Device,
                        cx,
                    ))),
            )
    }

    fn data_reset_button(
        &self,
        id: &'static str,
        label: String,
        action: DataReset,
        cx: &Context<Self>,
    ) -> Button {
        Button::new(id).outline().label(label).on_click(cx.listener(
            move |settings, _, window, cx| {
                settings.data_reset_blocked = false;
                cx.notify();
                let owner = settings.owner.clone();
                window.defer(cx, move |window, cx| {
                    let _ =
                        owner.update(cx, |owner, cx| owner.confirm_data_reset(action, window, cx));
                });
            },
        ))
    }

    pub(crate) fn report_data_reset_blocked(&mut self, cx: &mut Context<Self>) {
        self.data_reset_blocked = true;
        cx.notify();
    }
}
