use std::{collections::HashMap, rc::Rc};

use alumnus_client_core::{
    ssh::{Target, compatibility::LegacyRsaHostKey},
    store::Store,
};
use gpui::{
    AnyElement, App, Entity, Global, Subscription, WeakEntity, Window, div, prelude::*, px,
};
use gpui_component::{
    Disableable as _, WindowExt as _, button::Button, notification::Notification, switch::Switch,
    tooltip::Tooltip,
};
use mf2::native::NativeI18n;
use tokio::runtime::Handle;

use super::{ERROR, MUTED, TEXT_SM};
use crate::tr;

#[derive(Default)]
struct OpenSettings(HashMap<String, WeakEntity<Setting>>);

impl Global for OpenSettings {}

pub(crate) struct Editor {
    setting: Entity<Setting>,
    _observation: Subscription,
}

impl Editor {
    pub(crate) fn saving(&self, cx: &App) -> bool {
        let setting = self.setting.read(cx);
        setting.allowed.is_some() && setting.busy
    }

    pub(crate) fn view(&self) -> AnyElement {
        self.setting.clone().into_any_element()
    }
}

pub(crate) fn editor<T: 'static>(
    store: Store,
    runtime: Handle,
    messages: Rc<NativeI18n>,
    preference: LegacyRsaHostKey,
    target: &Target,
    window: &Window,
    cx: &mut Context<T>,
) -> Editor {
    let settings = &mut cx.default_global::<OpenSettings>().0;
    settings.retain(|_, weak| weak.upgrade().is_some());
    let setting = if let Some(existing) = settings
        .get(preference.preference_id())
        .and_then(WeakEntity::upgrade)
    {
        existing
    } else {
        let id = preference.preference_id().to_owned();
        let setting = cx.new(|_| Setting {
            store,
            runtime,
            messages,
            preference,
            endpoint: alumnus_sync_protocol::host_port(&target.host, target.port),
            allowed: None,
            busy: false,
            error: None,
        });
        cx.default_global::<OpenSettings>()
            .0
            .insert(id, setting.downgrade());
        setting.update(cx, |setting, cx| setting.request(None, window, cx));
        setting
    };
    Editor {
        _observation: cx.observe(&setting, |_, _, cx| cx.notify()),
        setting,
    }
}

struct Setting {
    store: Store,
    runtime: Handle,
    messages: Rc<NativeI18n>,
    preference: LegacyRsaHostKey,
    endpoint: String,
    allowed: Option<bool>,
    busy: bool,
    error: Option<String>,
}

impl Setting {
    fn request(&mut self, allowed: Option<bool>, window: &Window, cx: &mut Context<Self>) {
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
        // A tab or inspector can disappear before the database finishes the write.
        let setting = cx.entity();
        cx.spawn_in(window, async move |_, cx| {
            let result = job.await;
            let _ = setting.update_in(cx, |editor, window, cx| {
                editor.busy = false;
                if let Ok(Ok(value)) = result {
                    editor.allowed = Some(value);
                    if allowed.is_some() {
                        window.remove_notification1::<Setting>(
                            editor.preference.preference_id().to_owned(),
                            cx,
                        );
                    }
                } else if allowed.is_some() {
                    window.push_notification(
                        Notification::error(
                            editor
                                .messages
                                .format(&tr!("ssh_compatibility_save_failed")),
                        )
                        .id1::<Setting>(editor.preference.preference_id().to_owned())
                        .title(editor.endpoint.clone())
                        .autohide(false),
                        cx,
                    );
                } else {
                    editor.error = Some(editor.messages.format(&tr!("ssh_settings_load_failed")));
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

impl Render for Setting {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let label = self.messages.format(&tr!("ssh_allow_legacy_rsa_host_key"));
        let endpoint = self.endpoint.clone();
        super::section_surface()
            .child(
                div()
                    .id("ssh-compatibility-endpoint")
                    .whitespace_normal()
                    .tooltip(move |window, cx| Tooltip::new(endpoint.clone()).build(window, cx))
                    .text_size(px(TEXT_SM))
                    .text_color(MUTED.rgb())
                    .child(self.endpoint.clone()),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(div().flex_1().min_w_0().child(label.clone()))
                    .child(
                        Switch::new("ssh-allow-legacy-rsa-host-key")
                            .accessibility_label(label)
                            .checked(self.allowed.unwrap_or_default())
                            .disabled(self.busy || self.allowed.is_none())
                            .on_change(cx.listener(|this, &enabled: &bool, window, cx| {
                                if !this.busy && this.allowed.is_some() {
                                    this.request(Some(enabled), window, cx);
                                }
                            })),
                    ),
            )
            .child(
                div().text_size(px(TEXT_SM)).text_color(MUTED.rgb()).child(
                    self.messages
                        .format(&tr!("ssh_legacy_rsa_host_key_description")),
                ),
            )
            .when_some(self.error.clone(), |panel, error| {
                panel
                    .child(div().text_color(ERROR.rgb()).child(error))
                    .when(self.allowed.is_none(), |panel| {
                        panel.child(
                            Button::new("retry-ssh-compatibility")
                                .label(self.messages.format(&tr!("retry")))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.request(None, window, cx)
                                })),
                        )
                    })
            })
    }
}
