use gpui::Window;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

pub(crate) fn window_owner(window: &Window) -> Option<isize> {
    match HasWindowHandle::window_handle(window).ok()?.as_raw() {
        RawWindowHandle::Win32(handle) => Some(handle.hwnd.get()),
        _ => None,
    }
}

#[cfg(feature = "fido2")]
mod fido2 {
    use gpui::{Div, div, prelude::*, px};
    use gpui_component::{
        Disableable as _,
        button::{Button, ButtonVariants as _},
        switch::Switch,
    };
    use gpui_kit_assets::IconName;
    use zeroize::Zeroizing;

    use super::super::{Editor, Keychain, SaveIntent};
    use crate::{
        tr,
        ui::{self, DIVIDER, ERROR, MUTED, SURFACE},
    };

    #[derive(Default)]
    pub(in crate::keychain) struct Fido2Form {
        pub(in crate::keychain) configured: bool,
        pub(in crate::keychain) verify_user: bool,
        pub(in crate::keychain) generated_key: Option<Zeroizing<String>>,
    }

    impl Keychain {
        pub(in crate::keychain) fn fido2_details(
            &self,
            editor: &Editor,
            compact: bool,
            cx: &Context<Self>,
        ) -> Div {
            let form = &editor.fido2;
            let unlocking = self.editor_unlock_open();
            let error = self.error.as_ref().filter(|_| !unlocking);
            let failed = error.is_some();
            let ready = !unlocking
                && !editor.label.read(cx).value().trim().is_empty()
                && (!editor.remember_passphrase || !editor.passphrase.read(cx).value().is_empty());
            ui::inspector_panel(compact)
                .child(
                    ui::inspector_header()
                        .child(
                            div()
                                .flex_1()
                                .child(ui::inspector_title(self.text(tr!("generate_fido2_key")))),
                        )
                        .child(
                            ui::inspector_close(
                                "close-key-details",
                                self.text(tr!("close_key_details")),
                            )
                            .disabled(self.pending)
                            .on_click(cx.listener(
                                |this, _, window, cx| {
                                    this.close_editor(window, cx);
                                },
                            )),
                        ),
                )
                .child(
                    ui::vertical_scroll(div().id("fido2-details-scroll"), &self.details_scroll)
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h_0()
                        .p_4()
                        .gap_3()
                        .child(editor.storage_picker.render(
                            "key-location",
                            self.text(tr!("host_storage")),
                            self.pending || failed || !editor.storage_picker.has_alternative(),
                        ))
                        .children(self.editor_unlock_panel(cx))
                        .child(if self.pending && !unlocking {
                            let label = if form.generated_key.is_some() {
                                self.text(tr!("fido2_saving"))
                            } else {
                                self.text(tr!("fido2_waiting"))
                            };
                            ui::section_surface()
                                .child(
                                    div()
                                        .flex()
                                        .justify_center()
                                        .py_3()
                                        .text_color(MUTED.rgb())
                                        .child(ui::icon(IconName::KeyRound, 38.)),
                                )
                                .child(if cx.reduce_motion() {
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .text_color(MUTED.rgb())
                                        .child(ui::icon(IconName::LoaderCircle, 14.))
                                        .child(label)
                                } else {
                                    ui::loading(label, cx)
                                })
                        } else if let Some(error) = error {
                            ui::section_surface()
                                .child(div().text_color(ERROR.rgb()).child(error.clone()))
                        } else if form.configured {
                            let verification = self.text(tr!("fido2_verify_user"));
                            div()
                                .flex()
                                .flex_col()
                                .gap_3()
                                .child(
                                    ui::section_surface()
                                        .child(ui::FloatingField::input(
                                            &editor.label,
                                            self.text(tr!("key_label")),
                                        ))
                                        .child(
                                            div()
                                                .text_color(MUTED.rgb())
                                                .child(self.text(tr!("fido2_presence"))),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .justify_between()
                                                .gap_2()
                                                .child(
                                                    div()
                                                        .text_color(MUTED.rgb())
                                                        .child(verification.clone()),
                                                )
                                                .child(
                                                    Switch::new("fido2-verify-user")
                                                        .checked(form.verify_user)
                                                        .accessibility_label(verification)
                                                        .on_change(cx.listener(
                                                            |this, verify_user: &bool, _, cx| {
                                                                if let Some(editor) =
                                                                    &mut this.editor
                                                                {
                                                                    editor.fido2.verify_user =
                                                                        *verify_user;
                                                                    cx.notify();
                                                                }
                                                            },
                                                        )),
                                                ),
                                        ),
                                )
                                .child(
                                    ui::section_surface().child(self.passphrase_fields(editor, cx)),
                                )
                        } else {
                            ui::section_surface()
                                .child(
                                    div()
                                        .text_color(MUTED.rgb())
                                        .child(self.text(tr!("fido2_picker_description"))),
                                )
                                .child(
                                    Button::new("choose-fido2-authenticator")
                                        .secondary()
                                        .w_full()
                                        .h_auto()
                                        .rounded(px(ui::CONTROL_RADIUS))
                                        .accessibility_label(self.text(tr!("fido2_picker")))
                                        .disabled(unlocking)
                                        .child(
                                            ui::record_card_content(
                                                IconName::KeyRound,
                                                self.text(tr!("fido2_picker")),
                                                Some(self.text(tr!("fido2_picker_devices"))),
                                            )
                                            .py_2(),
                                        )
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            if let Some(editor) = &mut this.editor {
                                                editor.fido2.configured = true;
                                                cx.focus_view(&editor.label, window);
                                                cx.notify();
                                            }
                                        })),
                                )
                        }),
                )
                .when(form.configured && !self.pending, |panel| {
                    panel.child(
                        div()
                            .flex()
                            .flex_shrink_0()
                            .gap_2()
                            .p_4()
                            .border_t_1()
                            .border_color(DIVIDER.rgb())
                            .bg(SURFACE.rgb())
                            .child(
                                Button::new("fido2-back")
                                    .secondary()
                                    .flex_1()
                                    .h(px(ui::FIELD_HEIGHT))
                                    .label(self.text(if failed {
                                        tr!("cancel")
                                    } else {
                                        tr!("fido2_back")
                                    }))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        if failed {
                                            this.close_editor(window, cx);
                                        } else if let Some(editor) = &mut this.editor {
                                            editor.fido2.configured = false;
                                            window.blur(cx);
                                            cx.notify();
                                        }
                                    })),
                            )
                            .child(
                                Button::new("generate-key")
                                    .primary()
                                    .flex_1()
                                    .h(px(ui::FIELD_HEIGHT))
                                    .label(self.text(if failed {
                                        tr!("retry")
                                    } else {
                                        tr!("windows_hello_generate")
                                    }))
                                    .disabled(!ready || self.export_open)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.save(SaveIntent::Generate, window, cx);
                                    })),
                            ),
                    )
                })
        }
    }
}

#[cfg(feature = "fido2")]
pub(super) use fido2::Fido2Form;
