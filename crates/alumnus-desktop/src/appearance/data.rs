use crate::device_data::DataReset;

use super::*;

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
