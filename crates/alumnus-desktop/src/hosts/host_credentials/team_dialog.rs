use std::rc::Rc;

use alumnus_client_core::{
    cloud::{TeamCredentialAccess, VaultError},
    keychain::read_import,
    keys,
    ssh::Target,
    store::Store,
};
use alumnus_sync_protocol::{
    CredentialProtocol, ErrorCode, TeamCredentialEditRecord, TeamCredentialUpdate,
    TeamHostCredentials, TeamPrivateKey,
};
use gpui::{PathPromptOptions, ScrollHandle, Subscription};
use gpui_component::{WindowExt as _, input::InputEvent};
use mf2::Message;
use tokio::runtime::Handle;

use super::{
    team::{TeamCredentialStorage, storage_label},
    *,
};
use crate::ui::confirmation_dialog::dialog_heading;

type Secret = Zeroizing<String>;
type StorageChanged = Box<dyn Fn(TeamCredentialStorage, &mut App)>;

pub(super) fn replacement_fingerprint<'a>(
    shared: Option<&str>,
    trusted: Option<&'a str>,
) -> Option<&'a str> {
    trusted.filter(|trusted| shared.is_some_and(|shared| shared != *trusted))
}

pub(super) struct TeamCredentialDialog {
    access: TeamCredentialAccess,
    target: Target,
    store: Store,
    runtime: Handle,
    messages: Rc<NativeI18n>,
    username: Entity<InputState>,
    password: Entity<InputState>,
    passphrase: Entity<InputState>,
    key: Option<Secret>,
    key_label: Option<String>,
    revision: Option<Uuid>,
    fingerprint: Option<String>,
    trusted_fingerprint: Option<String>,
    confirmed_fingerprint: Option<String>,
    shared: bool,
    loaded: bool,
    busy: bool,
    reload: bool,
    feedback: Option<String>,
    changed: StorageChanged,
    scroll: ScrollHandle,
    _inputs: [Subscription; 3],
}

impl TeamCredentialDialog {
    pub(super) fn new(
        access: TeamCredentialAccess,
        target: Target,
        store: Store,
        hosts: &Hosts,
        changed: StorageChanged,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let username = cx.new(|cx| InputState::new(window, cx).default_value(&target.username));
        let password = cx.new(|cx| InputState::new(window, cx).masked(true));
        let passphrase = cx.new(|cx| InputState::new(window, cx).masked(true));
        let inputs = [&username, &password, &passphrase].map(|input| {
            cx.subscribe(input, |_, _, event, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            })
        });
        Self {
            access,
            target,
            store,
            runtime: hosts.runtime.clone(),
            messages: hosts.messages.clone(),
            username,
            password,
            passphrase,
            key: None,
            key_label: None,
            revision: None,
            fingerprint: None,
            trusted_fingerprint: None,
            confirmed_fingerprint: None,
            shared: false,
            loaded: false,
            busy: false,
            reload: false,
            feedback: None,
            changed,
            scroll: ScrollHandle::new(),
            _inputs: inputs,
        }
    }

    fn text(&self, message: impl Message) -> String {
        self.messages.format(&message)
    }

    pub(super) fn load(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.busy = true;
        self.feedback = None;
        self.reload = false;
        let access = self.access.clone();
        let target = self.target.clone();
        let store = self.store.clone();
        let job = self.runtime.spawn(async move {
            let record = access.load_for_editing(&target).await?;
            let fingerprint = if access.protocol() == CredentialProtocol::Telnet {
                None
            } else {
                store
                    .saved_host_key(&target.host, target.port)
                    .await
                    .ok()
                    .flatten()
                    .map(|key| key.fingerprint)
            };
            Ok::<_, VaultError>((record, fingerprint))
        });
        cx.spawn_in(window, async move |dialog, cx| {
            let result = job.await;
            let _ = dialog.update_in(cx, |dialog, window, cx| {
                dialog.busy = false;
                if let Ok(Ok((record, fingerprint))) = result {
                    dialog.trusted_fingerprint = fingerprint;
                    dialog.apply_record(record, window, cx);
                    dialog.loaded = true;
                } else {
                    dialog.reload = true;
                    dialog.feedback = Some(dialog.text(tr!("team_credential_load_error")));
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn apply_record(
        &mut self,
        record: Option<TeamCredentialEditRecord<Secret>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.revision = record.as_ref().map(TeamCredentialEditRecord::revision);
        self.shared = record.is_some();
        self.confirmed_fingerprint = None;
        (self.changed)(TeamCredentialStorage::from_record(record.as_ref()), cx);
        let mut credentials = match record {
            Some(TeamCredentialEditRecord::Active { credentials, .. })
                if self
                    .target
                    .matches_endpoint(&credentials.host, credentials.port) =>
            {
                Some(credentials)
            }
            Some(TeamCredentialEditRecord::Unreadable { .. }) => {
                self.feedback = Some(self.text(tr!("team_credential_unreadable")));
                None
            }
            Some(_) => {
                self.feedback = Some(self.text(tr!("team_credential_address_changed")));
                None
            }
            None => None,
        };
        let username = credentials
            .as_ref()
            .map_or(self.target.username.as_str(), |value| &value.username);
        self.username
            .update(cx, |input, cx| input.set_value(username, window, cx));
        let password = credentials.as_mut().and_then(|value| value.password.take());
        self.password.update(cx, |input, cx| {
            input.set_value(password.as_deref().map_or("", String::as_str), window, cx)
        });
        self.fingerprint = credentials
            .as_mut()
            .and_then(|value| value.host_fingerprint.take());
        let key = credentials.and_then(|value| value.key);
        let passphrase = key.as_ref().and_then(|key| key.passphrase.as_deref());
        self.passphrase.update(cx, |input, cx| {
            input.set_value(passphrase.map_or("", String::as_str), window, cx)
        });
        self.key = key.map(|key| key.secret);
        self.key_label = self
            .key
            .as_ref()
            .map(|_| self.text(tr!("team_credential_key_saved")));
    }

    fn select_key(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.feedback = None;
        self.busy = true;
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(self.text(tr!("select_private_key")).into()),
        });
        let runtime = self.runtime.clone();
        cx.spawn_in(window, async move |dialog, cx| {
            let imported = match picker.await {
                Ok(Ok(Some(paths))) => {
                    if let Some(path) = paths.into_iter().next() {
                        runtime
                            .spawn_blocking(move || {
                                let label = path
                                    .file_name()
                                    .unwrap_or_default()
                                    .to_string_lossy()
                                    .into_owned();
                                read_import(&path).ok().map(|key| (label, key))
                            })
                            .await
                            .ok()
                            .flatten()
                            .ok_or(())
                            .map(Some)
                    } else {
                        Ok(None)
                    }
                }
                Ok(Ok(None)) => Ok(None),
                _ => Err(()),
            };
            let _ = dialog.update_in(cx, |dialog, window, cx| {
                dialog.busy = false;
                match imported {
                    Ok(Some((label, key))) => {
                        dialog.key = Some(key);
                        dialog.key_label = Some(label);
                        dialog
                            .passphrase
                            .update(cx, |input, cx| input.set_value("", window, cx));
                    }
                    Ok(None) => {}
                    Err(()) => {
                        dialog.feedback = Some(dialog.text(tr!("team_credential_invalid_key")))
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn values(&self, cx: &App) -> TeamHostCredentials<Secret> {
        let password = secret_input(&self.password, cx);
        TeamHostCredentials {
            host: self.target.host.clone(),
            port: self.target.port,
            username: self.username.read(cx).value().trim().to_owned(),
            password,
            key: self.key.as_ref().map(|key| TeamPrivateKey {
                secret: key.clone(),
                passphrase: secret_input(&self.passphrase, cx),
            }),
            host_fingerprint: self.fingerprint.clone(),
        }
    }

    fn replacement_fingerprint(&self) -> Option<&str> {
        if !self.shared || self.revision.is_none() {
            return None;
        }
        replacement_fingerprint(
            self.fingerprint.as_deref(),
            self.trusted_fingerprint.as_deref(),
        )
    }

    fn host_key_confirmation(&self, replacement: String, cx: &Context<Self>) -> Div {
        let current = self.fingerprint.as_deref().unwrap_or_default();
        let action = self.text(tr!("team_credential_update_host_key"));
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(self.text(tr!("team_credential_update_host_key_description")))
            .child(
                div()
                    .text_size(px(ui::TEXT_SM))
                    .text_color(MUTED.rgb())
                    .child(self.text(tr!(
                        "team_credential_old_fingerprint",
                        fingerprint = current
                    ))),
            )
            .child(div().text_size(px(ui::TEXT_SM)).child(self.text(tr!(
                "team_credential_new_fingerprint",
                fingerprint = replacement.as_str()
            ))))
            .child(
                div().flex().justify_end().child(
                    Button::new("update-team-credential-host-key")
                        .outline()
                        .label(action)
                        .disabled(self.busy || self.reload)
                        .on_click(cx.listener(move |dialog, _, _, cx| {
                            if !dialog.busy
                                && !dialog.reload
                                && dialog.replacement_fingerprint() == Some(replacement.as_str())
                            {
                                dialog.fingerprint = Some(replacement.clone());
                                dialog.confirmed_fingerprint = Some(replacement.clone());
                                dialog.feedback =
                                    Some(dialog.text(tr!("team_credential_host_key_pending")));
                                cx.notify();
                            }
                        })),
                ),
            )
    }

    fn save(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.busy || self.reload || !self.loaded {
            return;
        }
        let credentials = self.shared.then(|| self.values(cx));
        if credentials
            .as_ref()
            .is_some_and(|value| !value.valid_for(self.access.protocol(), |text| text.as_str()))
        {
            self.feedback = Some(self.text(
                if self.access.protocol() == CredentialProtocol::Telnet {
                    tr!("telnet_invalid_shared")
                } else {
                    tr!("team_credential_invalid_values")
                },
            ));
            cx.notify();
            return;
        }
        let mut update = TeamCredentialUpdate {
            revision: self.revision,
            credentials,
        };
        let access = self.access.clone();
        let store = self.store.clone();
        let confirmed_fingerprint = self.confirmed_fingerprint.clone();
        self.busy = true;
        self.feedback = None;
        let job = self.runtime.spawn(async move {
            if access.protocol() == CredentialProtocol::Ssh
                && let Some(value) = &mut update.credentials
            {
                if let Some(key) = value.key.clone() {
                    let valid = tokio::task::spawn_blocking(move || {
                        keys::is_shareable_private_key(
                            &key.secret,
                            key.passphrase.as_deref().map(String::as_str),
                        )
                    })
                    .await
                    .unwrap_or(false);
                    if !valid {
                        return Err(WriteError::Key);
                    }
                }
                if value.host_fingerprint.is_none() || confirmed_fingerprint.is_some() {
                    let trusted = store
                        .saved_host_key(&value.host, value.port)
                        .await
                        .map_err(|_| WriteError::Save)?
                        .map(|key| key.fingerprint);
                    if confirmed_fingerprint.is_some() && confirmed_fingerprint != trusted {
                        return Err(WriteError::HostKeyChanged);
                    }
                    value.host_fingerprint = trusted;
                }
            }
            let revision = access.save(&update).await.map_err(|error| match error {
                VaultError::Request(error) if error.code() == Some(ErrorCode::Conflict) => {
                    WriteError::Conflict
                }
                _ => WriteError::Save,
            })?;
            Ok(revision
                .zip(update.credentials)
                .map(|(revision, credentials)| TeamCredentialEditRecord::Active {
                    revision,
                    credentials,
                }))
        });
        cx.spawn_in(window, async move |dialog, cx| {
            let result = job.await.unwrap_or(Err(WriteError::Save));
            let _ = dialog.update_in(cx, |dialog, window, cx| {
                dialog.busy = false;
                let feedback = match result {
                    Ok(record) => {
                        dialog.apply_record(record, window, cx);
                        tr!("team_credential_saved")
                    }
                    Err(WriteError::Key) => tr!("team_credential_invalid_key"),
                    Err(WriteError::Conflict) => {
                        dialog.reload = true;
                        tr!("team_credential_conflict")
                    }
                    Err(WriteError::HostKeyChanged) => {
                        dialog.reload = true;
                        tr!("team_credential_host_key_confirmation_expired")
                    }
                    Err(WriteError::Save) => tr!("team_credential_save_error"),
                };
                dialog.feedback = Some(dialog.text(feedback));
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

enum WriteError {
    Key,
    Conflict,
    HostKeyChanged,
    Save,
}

impl Render for TeamCredentialDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let telnet = self.access.protocol() == CredentialProtocol::Telnet;
        let save_enabled = self.loaded
            && !self.busy
            && !self.reload
            && if self.shared {
                !self.username.read(cx).value().trim().is_empty()
                    && (self.key.is_some() || !self.password.read(cx).value().is_empty())
            } else {
                self.revision.is_some()
            };
        let field = |input, label| {
            ui::FloatingField::input(input, self.text(label))
                .always_raised()
                .background(ui::CANVAS)
                .disabled(self.busy)
        };
        div()
            .flex()
            .flex_col()
            .child(dialog_heading(
                self.text(if telnet {
                    tr!("telnet_storage")
                } else {
                    tr!("credential_storage")
                }),
                self.text(tr!("close")),
                None,
                false,
                window,
            ))
            .child(
                ui::vertical_scroll(div().id("team-credential-dialog"), &self.scroll)
                    .max_h((window.viewport_size().height - px(120.)).max(px(100.)))
                    .flex()
                    .flex_col()
                    .gap_3()
                    .px_6()
                    .py_4()
                    .when(!self.loaded && self.busy, |body| {
                        body.child(self.text(tr!("team_credential_loading")))
                    })
                    .when(telnet, |body| body.child(self.text(tr!("telnet_insecure"))))
                    .when(self.loaded, |body| {
                        body.child(div().flex().gap_2().children([false, true].map(|shared| {
                            Button::new(if shared {
                                "team-storage"
                            } else {
                                "personal-storage"
                            })
                            .outline()
                            .when(shared == self.shared, |button| button.primary())
                            .label(self.text(storage_label(shared)))
                            .disabled(self.busy || self.reload)
                            .on_click(cx.listener(
                                move |dialog, _, _, cx| {
                                    dialog.shared = shared;
                                    dialog.feedback = None;
                                    cx.notify();
                                },
                            ))
                        })))
                        .child(
                            div()
                                .text_color(MUTED.rgb())
                                .child(self.text(if self.shared {
                                    tr!("team_credential_shared_detail")
                                } else if self.revision.is_some() {
                                    tr!("team_credential_unshare_detail")
                                } else if telnet {
                                    tr!("telnet_personal")
                                } else {
                                    tr!("team_credential_personal_detail")
                                })),
                        )
                        .when(self.shared, |body| {
                            body.child(field(&self.username, tr!("username")))
                                .child(field(&self.password, tr!("password")).mask_toggle())
                                .when(!telnet, |body| {
                                    body.child(
                                        div()
                                            .flex()
                                            .flex_wrap()
                                            .items_center()
                                            .gap_2()
                                            .children(self.key_label.clone())
                                            .child(
                                                Button::new("choose-team-key")
                                                    .outline()
                                                    .label(self.text(tr!("select_private_key")))
                                                    .disabled(self.busy)
                                                    .on_click(cx.listener(
                                                        |dialog, _, window, cx| {
                                                            dialog.select_key(window, cx);
                                                        },
                                                    )),
                                            )
                                            .when(self.key.is_some(), |row| {
                                                row.child(
                                                    Button::new("clear-team-key")
                                                        .ghost()
                                                        .label(self.text(tr!(
                                                            "team_credential_remove_key"
                                                        )))
                                                        .disabled(self.busy)
                                                        .on_click(cx.listener(
                                                            |dialog, _, window, cx| {
                                                                dialog.key = None;
                                                                dialog.key_label = None;
                                                                dialog.passphrase.update(
                                                                    cx,
                                                                    |input, cx| {
                                                                        input.set_value(
                                                                            "", window, cx,
                                                                        )
                                                                    },
                                                                );
                                                                cx.notify();
                                                            },
                                                        )),
                                                )
                                            }),
                                    )
                                })
                                .when(self.key.is_some(), |body| {
                                    body.child(
                                        field(&self.passphrase, tr!("key_passphrase"))
                                            .mask_toggle(),
                                    )
                                })
                        })
                        .when_some(
                            self.replacement_fingerprint().map(str::to_owned),
                            |body, replacement| {
                                body.child(self.host_key_confirmation(replacement, cx))
                            },
                        )
                    })
                    .children(self.feedback.clone())
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap_2()
                            .child(
                                Button::new("close-team-credentials")
                                    .ghost()
                                    .label(self.text(tr!("close")))
                                    .on_click(|_, window, cx| window.close_dialog(cx)),
                            )
                            .when(self.reload, |row| {
                                row.child(
                                    Button::new("reload-team-credentials")
                                        .outline()
                                        .label(self.text(tr!("retry")))
                                        .disabled(self.busy)
                                        .on_click(cx.listener(|dialog, _, window, cx| {
                                            dialog.load(window, cx)
                                        })),
                                )
                            })
                            .when(self.loaded && !self.reload, |row| {
                                row.child(
                                    Button::new("save-team-credentials")
                                        .primary()
                                        .label(self.text(tr!("save")))
                                        .disabled(!save_enabled)
                                        .on_click(cx.listener(|dialog, _, window, cx| {
                                            dialog.save(window, cx)
                                        })),
                                )
                            }),
                    ),
            )
    }
}

fn secret_input(input: &Entity<InputState>, cx: &App) -> Option<Secret> {
    let value = input.read(cx).value();
    (!value.is_empty()).then(|| Zeroizing::new(value.to_string()))
}
