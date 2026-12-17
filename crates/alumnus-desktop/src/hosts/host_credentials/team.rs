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

use super::{super::Editor, *};
use crate::ui::confirmation_dialog::{dialog_frame, dialog_heading};

type Secret = Zeroizing<String>;
type StorageChanged = Box<dyn Fn(TeamCredentialStorage, &mut App)>;

fn replacement_fingerprint<'a>(shared: Option<&str>, trusted: Option<&'a str>) -> Option<&'a str> {
    trusted.filter(|trusted| shared.is_some_and(|shared| shared != *trusted))
}

#[derive(PartialEq, Eq)]
pub(super) enum TeamCredentialStorage {
    Personal,
    Shared { host: String, port: u16 },
    PreviousEndpoint,
    Unreadable,
}

impl TeamCredentialStorage {
    fn from_record(record: Option<&TeamCredentialEditRecord<Secret>>) -> Self {
        match record {
            Some(TeamCredentialEditRecord::Active { credentials, .. }) => Self::Shared {
                host: credentials.host.clone(),
                port: credentials.port,
            },
            Some(TeamCredentialEditRecord::PreviousEndpoint { .. }) => Self::PreviousEndpoint,
            Some(TeamCredentialEditRecord::Unreadable { .. }) => Self::Unreadable,
            None => Self::Personal,
        }
    }

    fn applies_to(&self, target: &Target) -> bool {
        match self {
            Self::Shared { host, port } => target.matches_endpoint(host, *port),
            Self::Personal | Self::PreviousEndpoint | Self::Unreadable => false,
        }
    }
}

#[derive(Default)]
pub(super) struct StorageState {
    current: Option<TeamCredentialStorage>,
    request: Option<Uuid>,
}

impl CredentialForm {
    fn storage(&self, protocol: CredentialProtocol) -> &StorageState {
        match protocol {
            CredentialProtocol::Ssh => &self.team_storage,
            CredentialProtocol::Telnet => &self.telnet_storage,
        }
    }

    fn storage_mut(&mut self, protocol: CredentialProtocol) -> &mut StorageState {
        match protocol {
            CredentialProtocol::Ssh => &mut self.team_storage,
            CredentialProtocol::Telnet => &mut self.telnet_storage,
        }
    }
}

impl Hosts {
    fn protocol_target(
        &self,
        library: Library,
        document: &Document,
        protocol: CredentialProtocol,
    ) -> Option<(Uuid, Target)> {
        match protocol {
            CredentialProtocol::Ssh => self.effective_profile_target(library, document),
            CredentialProtocol::Telnet => {
                let (host, port) = document.telnet_endpoint()?;
                Some((
                    document.key().id,
                    Target {
                        host: host.to_owned(),
                        port,
                        username: String::new(),
                    },
                ))
            }
        }
    }

    fn team_credential_editor_target(
        &self,
        editor: &Editor,
        protocol: CredentialProtocol,
        cx: &App,
    ) -> Option<(Uuid, Target)> {
        if editor.save_error.is_some() || self.autosave.saving_draft(editor.draft) {
            return None;
        }
        let saved = editor.original.as_ref()?;
        let draft = editor.document(cx).ok()?;
        let (id, saved) = self.protocol_target(editor.library, saved, protocol)?;
        let (_, draft) = self.protocol_target(editor.library, &draft, protocol)?;
        (saved.host == draft.host && saved.port == draft.port).then_some((id, saved))
    }

    pub(in crate::hosts) fn uses_shared_team_credentials(&self, editor: &Editor, cx: &App) -> bool {
        self.uses_shared_credentials(editor, CredentialProtocol::Ssh, cx)
    }

    pub(in crate::hosts) fn uses_shared_credentials(
        &self,
        editor: &Editor,
        protocol: CredentialProtocol,
        cx: &App,
    ) -> bool {
        editor
            .profile
            .as_ref()
            .and_then(|profile| profile.credentials.storage(protocol).current.as_ref())
            .is_some_and(|storage| {
                editor
                    .document(cx)
                    .ok()
                    .and_then(|document| self.protocol_target(editor.library, &document, protocol))
                    .is_some_and(|(_, target)| storage.applies_to(&target))
            })
    }

    pub(in crate::hosts) fn refresh_team_credential_storage(&mut self, cx: &mut Context<Self>) {
        for protocol in [CredentialProtocol::Ssh, CredentialProtocol::Telnet] {
            self.refresh_storage_for(protocol, cx);
        }
    }

    fn refresh_storage_for(&mut self, protocol: CredentialProtocol, cx: &mut Context<Self>) {
        let Some(editor) = &self.editor else { return };
        let Some(profile) = &editor.profile else {
            return;
        };
        let enabled = match protocol {
            CredentialProtocol::Ssh => profile.ssh_enabled,
            CredentialProtocol::Telnet => profile.telnet.enabled,
        };
        if !enabled
            || editor.original.is_none()
            || profile.credentials.storage(protocol).request.is_some()
        {
            return;
        }
        let Some(access) = self
            .cloud
            .team_credential_access(editor.library, editor.key.id)
        else {
            return;
        };
        let draft = editor.draft;
        let request = Uuid::new_v4();
        if let Some(form) = self.team_credential_form(draft) {
            form.storage_mut(protocol).request = Some(request);
        }
        let job = self
            .runtime
            .spawn(async move { access.for_protocol(protocol).load().await });
        cx.spawn(async move |hosts, cx| {
            let result = job.await;
            let _ = hosts.update(cx, |hosts, cx| {
                let Some(state) = hosts
                    .team_credential_form(draft)
                    .map(|form| form.storage_mut(protocol))
                    .filter(|state| state.request == Some(request))
                else {
                    return;
                };
                state.request = None;
                if let Ok(Ok(record)) = result {
                    let storage = TeamCredentialStorage::from_record(record.as_ref());
                    if state.current.as_ref() != Some(&storage) {
                        state.current = Some(storage);
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    pub(in crate::hosts) fn team_credential_storage(
        &self,
        editor: &Editor,
        profile: &ProfileFields,
        editable: bool,
        protocol: CredentialProtocol,
        cx: &Context<Self>,
    ) -> Option<Div> {
        if !matches!(editor.library, Library::Team(..)) {
            return None;
        }
        let draft = editor.draft;
        let label = match profile.credentials.storage(protocol).current.as_ref() {
            Some(TeamCredentialStorage::Shared { .. })
                if !self.uses_shared_credentials(editor, protocol, cx) =>
            {
                self.text(tr!("team_credential_previous_address"))
            }
            Some(TeamCredentialStorage::PreviousEndpoint) => {
                self.text(tr!("team_credential_previous_address"))
            }
            Some(TeamCredentialStorage::Unreadable) => {
                self.text(tr!("team_credential_unreadable_label"))
            }
            Some(storage) => {
                let storage = self.text(storage_label(matches!(
                    storage,
                    TeamCredentialStorage::Shared { .. }
                )));
                self.text(tr!("credential_storage_label", storage = storage.as_str()))
            }
            None => self.text(tr!("credential_storage")),
        };
        Some(
            div().child(
                Button::new(match protocol {
                    CredentialProtocol::Ssh => "host-credential-storage",
                    CredentialProtocol::Telnet => "telnet-credential-storage",
                })
                .outline()
                .h(px(ui::FIELD_HEIGHT))
                .label(label)
                .disabled(
                    !editable
                        || self
                            .team_credential_editor_target(editor, protocol, cx)
                            .is_none(),
                )
                .on_click(cx.listener(move |hosts, _, window, cx| {
                    hosts.open_team_credential_dialog(draft, protocol, window, cx);
                })),
            ),
        )
    }

    fn team_credential_form(&mut self, draft: Uuid) -> Option<&mut CredentialForm> {
        let editor = self
            .editor
            .as_mut()
            .filter(|editor| editor.draft == draft)?;
        Some(&mut editor.profile.as_mut()?.credentials)
    }

    fn open_team_credential_dialog(
        &mut self,
        draft: Uuid,
        protocol: CredentialProtocol,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = self.editor.as_ref().filter(|editor| editor.draft == draft) else {
            return;
        };
        if !self.can_edit_draft() || !self.cloud.can_write(editor.library) {
            return;
        }
        let Some((id, target)) = self.team_credential_editor_target(editor, protocol, cx) else {
            return;
        };
        let Some(access) = self.cloud.team_credential_access(editor.library, id) else {
            return;
        };
        let Some(store) = self.library_store.database.clone() else {
            return;
        };
        let hosts = cx.weak_entity();
        let dialog = cx.new(|cx| {
            TeamCredentialDialog::new(
                access.for_protocol(protocol),
                target,
                store,
                self,
                Box::new(move |storage, cx| {
                    let _ = hosts.update(cx, |hosts, cx| {
                        if let Some(form) = hosts.team_credential_form(draft) {
                            let state = form.storage_mut(protocol);
                            state.request = None;
                            state.current = Some(storage);
                            cx.notify();
                        }
                    });
                }),
                window,
                cx,
            )
        });
        dialog.update(cx, |dialog, cx| dialog.load(window, cx));
        window.open_dialog(cx, move |dialog_frame_state, window, _| {
            let dialog = dialog.clone();
            dialog_frame(dialog_frame_state)
                .w((window.viewport_size().width - px(40.)).min(px(510.)))
                .on_ok(|_, _, _| false)
                .content(move |content, _, _| content.gap_0().child(dialog.clone()))
        });
    }
}

struct TeamCredentialDialog {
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
    fn new(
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

    fn load(&mut self, window: &Window, cx: &mut Context<Self>) {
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

fn storage_label(shared: bool) -> impl Message {
    if shared {
        tr!("credential_storage_team")
    } else {
        tr!("credential_storage_personal")
    }
}

fn secret_input(input: &Entity<InputState>, cx: &App) -> Option<Secret> {
    let value = input.read(cx).value();
    (!value.is_empty()).then(|| Zeroizing::new(value.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repinning_requires_an_existing_pin_and_a_different_trusted_key() {
        assert_eq!(
            replacement_fingerprint(Some("old"), Some("new")),
            Some("new")
        );
        assert_eq!(replacement_fingerprint(Some("old"), None), None);
        assert_eq!(replacement_fingerprint(Some("same"), Some("same")), None);
        assert_eq!(replacement_fingerprint(None, Some("new")), None);
    }

    #[test]
    fn shared_credentials_for_an_old_endpoint_leave_personal_fields_available() {
        let record = TeamCredentialEditRecord::Active {
            revision: Uuid::new_v4(),
            credentials: TeamHostCredentials {
                host: "old.example.test".into(),
                port: 22,
                username: "shared".into(),
                password: None,
                key: None,
                host_fingerprint: None,
            },
        };
        let storage = TeamCredentialStorage::from_record(Some(&record));
        let mut target = Target {
            host: "OLD.EXAMPLE.TEST".into(),
            port: 22,
            username: "personal".into(),
        };
        assert!(storage.applies_to(&target));
        target.port = 2200;
        assert!(!storage.applies_to(&target));
        target.port = 22;
        target.host = "new.example.test".into();
        assert!(!storage.applies_to(&target));
        assert!(matches!(storage, TeamCredentialStorage::Shared { .. }));
    }
}
