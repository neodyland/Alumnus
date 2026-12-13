use std::rc::Rc;

use alumnus_client_core::{
    ssh::{Target, compatibility::LegacyRsaHostKey},
    store::Store,
};
use gpui::{App, Window, div, prelude::*, px};
use gpui_component::{Disableable as _, WindowExt as _, switch::Switch};
use mf2::native::NativeI18n;
use tokio::runtime::Handle;

use super::{
    ERROR, MUTED,
    confirmation_dialog::{dialog_frame, dialog_heading},
};
use crate::tr;

pub(crate) fn open(
    store: Store,
    runtime: Handle,
    messages: Rc<NativeI18n>,
    preference: LegacyRsaHostKey,
    target: &Target,
    window: &mut Window,
    cx: &mut App,
) {
    if window.has_active_dialog(cx) {
        return;
    }
    let endpoint = alumnus_sync_protocol::host_port(&target.host, target.port);
    let editor = cx.new(|cx| {
        let mut editor = Editor {
            store,
            runtime,
            messages,
            preference,
            endpoint,
            allowed: None,
            busy: false,
            error: None,
        };
        editor.request(None, cx);
        editor
    });
    window.open_dialog(cx, move |dialog, window, _| {
        let cancel = editor.clone();
        let editor = editor.clone();
        dialog_frame(dialog)
            .w((window.viewport_size().width - px(40.)).min(px(500.)))
            .on_ok(|_, _, _| false)
            .on_cancel(move |_, _, cx| !cancel.read(cx).saving())
            .content(move |content, _, _| content.gap_0().child(editor.clone()))
    });
}

struct Editor {
    store: Store,
    runtime: Handle,
    messages: Rc<NativeI18n>,
    preference: LegacyRsaHostKey,
    endpoint: String,
    allowed: Option<bool>,
    busy: bool,
    error: Option<String>,
}

impl Editor {
    fn saving(&self) -> bool {
        self.allowed.is_some() && self.busy
    }

    fn request(&mut self, allowed: Option<bool>, cx: &mut Context<Self>) {
        self.busy = true;
        self.error = None;
        let store = self.store.clone();
        let preference = self.preference.clone();
        let job = self.runtime.spawn(async move {
            if let Some(allowed) = allowed {
                preference.set_allowed(&store, allowed).await?;
                Ok(allowed)
            } else {
                preference.is_allowed(&store).await
            }
        });
        cx.spawn(async move |editor, cx| {
            let result = job.await;
            let _ = editor.update(cx, |editor, cx| {
                editor.busy = false;
                if let Ok(Ok(allowed)) = result {
                    editor.allowed = Some(allowed);
                } else {
                    editor.error = Some(if allowed.is_some() {
                        editor
                            .messages
                            .format(&tr!("ssh_compatibility_save_failed"))
                    } else {
                        editor.messages.format(&tr!("ssh_settings_load_failed"))
                    });
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

impl Render for Editor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let label = self.messages.format(&tr!("ssh_allow_legacy_rsa_host_key"));
        div()
            .child(dialog_heading(
                self.messages.format(&tr!("ssh_compatibility")),
                self.messages.format(&tr!("close")),
                None,
                self.saving(),
                window,
            ))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .p_5()
                    .child(self.endpoint.clone())
                    .child(
                        div().text_color(MUTED.rgb()).child(
                            self.messages
                                .format(&tr!("ssh_legacy_rsa_host_key_description")),
                        ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .child(label.clone())
                            .child(
                                Switch::new("ssh-allow-legacy-rsa-host-key")
                                    .accessibility_label(label)
                                    .checked(self.allowed.unwrap_or_default())
                                    .disabled(self.busy || self.allowed.is_none())
                                    .on_change(cx.listener(|this, &enabled: &bool, _, cx| {
                                        if !this.busy && this.allowed.is_some() {
                                            this.request(Some(enabled), cx);
                                        }
                                    })),
                            ),
                    )
                    .children(
                        self.error
                            .as_ref()
                            .map(|error| div().text_color(ERROR.rgb()).child(error.clone())),
                    ),
            )
    }
}
