#[cfg(test)]
use super::team_dialog::replacement_fingerprint;
use super::{super::Editor, team_dialog::TeamCredentialDialog, *};
use crate::ui::confirmation_dialog::dialog_frame;
#[cfg(test)]
use alumnus_sync_protocol::TeamHostCredentials;
use alumnus_sync_protocol::{CredentialProtocol, TeamCredentialEditRecord};
use gpui_component::WindowExt as _;
use mf2::Message;
type Secret = Zeroizing<String>;
#[derive(PartialEq, Eq)]
pub(super) enum TeamCredentialStorage {
    Personal,
    Shared { host: String, port: u16 },
    PreviousEndpoint,
    Unreadable,
}

impl TeamCredentialStorage {
    pub(super) fn from_record(record: Option<&TeamCredentialEditRecord<Secret>>) -> Self {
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

pub(super) fn storage_label(shared: bool) -> impl Message {
    if shared {
        tr!("credential_storage_team")
    } else {
        tr!("credential_storage_personal")
    }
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
