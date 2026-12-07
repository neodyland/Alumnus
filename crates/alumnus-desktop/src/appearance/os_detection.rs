use std::rc::Rc;

use alumnus_client_core::ssh::OsProbe;
use gpui::{App, Div, FontWeight, Role, Window, div, prelude::*, px};
use gpui_component::{
    ActiveTheme as _, Disableable as _, WindowExt as _, button::Button, switch::Switch,
};
use gpui_kit_assets::IconName;
use mf2::native::NativeI18n;

use super::{Appearance, Setting, setting_row};
use crate::{tr, ui};

impl Appearance {
    pub(super) fn os_detection_settings(&self, cx: &Context<Self>) -> Div {
        let label = self.messages.format(&tr!("detect_os"));
        let script = self.messages.format(&tr!("detect_os_script"));
        let messages = Rc::clone(&self.messages);
        ui::section(self.messages.format(&tr!("detect_host_os")))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .text_size(px(ui::TEXT_SM))
                    .text_color(ui::MUTED.rgb())
                    .child(self.messages.format(&tr!("detect_host_os_description")))
                    .child(self.messages.format(&tr!("detect_host_os_fallback"))),
            )
            .child(
                setting_row(label.clone()).child(
                    Switch::new("detect-host-os")
                        .accessibility_label(label)
                        .checked(self.preferences.terminal.detect_os)
                        .disabled(self.store.is_none() || self.pending)
                        .on_change(cx.listener(|this, &enabled: &bool, window, cx| {
                            let mut next = this.preferences.clone();
                            next.terminal.detect_os = enabled;
                            this.save(next, Setting::DetectOs, window, cx);
                        })),
                ),
            )
            .child(
                Button::new("detect-os-script")
                    .w_full()
                    .h(px(ui::FIELD_HEIGHT + 8.))
                    .border_0()
                    .accessibility_label(script.clone())
                    .child(
                        div()
                            .flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(div().min_w_0().child(script))
                            .child(
                                ui::icon(IconName::ChevronRight, 14.).text_color(ui::MUTED.rgb()),
                            ),
                    )
                    .on_click(move |_, window, cx| show_script(Rc::clone(&messages), window, cx)),
            )
            .when(self.error == Some(Setting::DetectOs), |section| {
                section.child(
                    div()
                        .text_color(ui::ERROR.rgb())
                        .child(self.messages.format(&tr!("terminal_settings_save_failed"))),
                )
            })
    }
}

fn show_script(messages: Rc<NativeI18n>, window: &mut Window, cx: &mut App) {
    window.open_dialog(cx, move |dialog, _, _| {
        let messages = Rc::clone(&messages);
        ui::confirmation_dialog::dialog_frame(dialog)
            .w(px(560.))
            .content(move |content, window, cx| {
                let scroll = window
                    .use_keyed_state("detect-os-script-scroll", cx, |_, _| {
                        gpui::ScrollHandle::new()
                    })
                    .read(cx)
                    .clone();
                let max_height = (window.viewport_size().height - px(150.)).min(px(460.));
                content
                    .gap_0()
                    .child(ui::confirmation_dialog::dialog_heading(
                        messages.format(&tr!("detect_os_script")),
                        messages.format(&tr!("close")),
                        None,
                        false,
                        window,
                    ))
                    .child(
                        ui::vertical_scroll(div().id("detect-os-commands"), &scroll)
                            .max_h(max_height)
                            .p_4()
                            .flex()
                            .flex_col()
                            .gap_3()
                            .children(OsProbe::ALL.map(|probe| {
                                let name = match probe {
                                    OsProbe::Unix => messages.format(&tr!("detect_os_probe_unix")),
                                    OsProbe::Windows => {
                                        messages.format(&tr!("detect_os_probe_windows"))
                                    }
                                    OsProbe::RouterOs => {
                                        messages.format(&tr!("detect_os_probe_routeros"))
                                    }
                                };
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(div().font_weight(FontWeight::SEMIBOLD).child(name))
                                    .child(
                                        div()
                                            .id(("detect-os-probe", probe as usize))
                                            .role(Role::Label)
                                            .aria_value(probe.command())
                                            .rounded(px(ui::CONTROL_RADIUS))
                                            .bg(ui::CONTROL.rgb())
                                            .p_3()
                                            .font_family(cx.theme().mono_font_family.clone())
                                            .text_size(px(ui::TEXT_SM))
                                            .child(probe.command()),
                                    )
                            })),
                    )
            })
    });
}
