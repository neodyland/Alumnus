use alumnus_client_core::{
    credentials::{
        CredentialMove, MoveFailure, MovedIdentityLogin, ProfilePreferences, profile_id,
    },
    replica::{MoveDestination, RecordMove, StorageMove},
    ssh::proxy::ProxyLogin,
};
use gpui::{Window, div, prelude::*, px};
use gpui_component::{
    Disableable as _,
    button::{Button, ButtonVariants as _},
};
use gpui_kit_assets::IconName;

use super::{
    Document, Editor, EntityKey, Hosts, Library, Scope, Uuid, Workspace, cloud_panel::ReplicaView,
    wrapping_button,
};
use crate::{
    keychain::RelinkedIdentity,
    tr,
    ui::{
        DIVIDER, MUTED,
        storage_select::{StorageChoice, StorageOptions, StorageSelect},
    },
};

#[derive(Clone, Copy, Eq, PartialEq)]
enum StorageTarget {
    Library(Library),
    Setup,
}

pub(super) struct StoragePicker(StorageSelect<StorageTarget>);

impl StoragePicker {
    pub(super) fn new(draft: Uuid, window: &mut Window, cx: &mut Context<Hosts>) -> Self {
        Self::with_handler(
            window,
            cx,
            move |hosts| {
                !hosts.storage_busy()
                    && hosts.show_details
                    && hosts.editor.as_ref().is_some_and(|editor| {
                        editor.draft == draft && hosts.cloud.can_write(editor.library)
                    })
            },
            move |hosts, library, window, cx| hosts.change_storage(draft, library, window, cx),
        )
    }

    pub(super) fn for_snippet(draft: Uuid, window: &mut Window, cx: &mut Context<Hosts>) -> Self {
        Self::with_handler(
            window,
            cx,
            move |hosts| hosts.can_change_snippet_storage(draft),
            move |hosts, library, window, cx| {
                hosts.change_snippet_storage(draft, library, window, cx);
            },
        )
    }

    fn with_handler(
        window: &mut Window,
        cx: &mut Context<Hosts>,
        enabled: impl Fn(&Hosts) -> bool + 'static,
        choose: impl Fn(&mut Hosts, Library, &mut Window, &mut Context<Hosts>) + 'static,
    ) -> Self {
        Self(StorageSelect::new(
            window,
            cx,
            move |hosts, target, window, cx| {
                if !enabled(hosts) {
                    return;
                }
                match target {
                    StorageTarget::Library(library) => choose(hosts, library, window, cx),
                    StorageTarget::Setup => {
                        hosts.switch_workspace(Workspace::CloudSync, window, cx)
                    }
                }
            },
        ))
    }

    pub(super) fn render(
        &self,
        id: &'static str,
        label: String,
        disabled: bool,
    ) -> impl IntoElement {
        self.0.render(id, label, disabled)
    }
}

impl Library {
    pub(super) fn icon(self) -> IconName {
        match self {
            Self::Local => IconName::HardDrive,
            Self::Cloud(_) | Self::Team(_, _) => IconName::Cloud,
        }
    }

    pub(super) fn label(self, hosts: &Hosts) -> String {
        let label = match self {
            Self::Local => hosts.text(tr!("on_this_device")),
            Self::Cloud(_) => hosts.text(tr!("storage_cloud")),
            Self::Team(connection, id) => hosts
                .cloud
                .team_label(connection, id)
                .unwrap_or_default()
                .to_owned(),
        };
        crate::ui::visible_text(&self.with_account_label(hosts, label), false)
    }

    pub(super) fn with_account_label(self, hosts: &Hosts, label: String) -> String {
        if let Some(account) = hosts.cloud.library_account_label(self) {
            hosts.text(tr!(
                "cloud_vault_label",
                vault = label.as_str(),
                account = account.as_str()
            ))
        } else {
            label
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum MoveOrigin {
    Editor { draft: Uuid, key: EntityKey },
    Snippet { draft: Uuid, key: EntityKey },
    Selection,
}

impl Hosts {
    pub(super) fn storage_busy(&self) -> bool {
        self.pending
            || self.library_store.saving_stars
            || self.proxy_saving()
            || self.autosave.busy()
            || self.credential_writes.busy()
            || self.delete.is_some()
            || self.cloud.signing_in()
    }

    pub(super) fn refresh_storage_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = &self.editor else {
            return;
        };
        let selected = editor.library;
        let options = self.storage_options(selected, false);
        if let Some(editor) = &mut self.editor {
            editor
                .storage_picker
                .0
                .refresh(options, StorageTarget::Library(selected), window, cx);
        }
    }

    pub(super) fn refresh_snippet_storage_picker(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(selected) = self.snippet_storage_library() else {
            return;
        };
        let options = self.storage_options(selected, true);
        if let Some(picker) = self.snippet_storage_picker_mut() {
            picker
                .0
                .refresh(options, StorageTarget::Library(selected), window, cx);
        }
    }

    fn storage_options(
        &self,
        selected: Library,
        local_short: bool,
    ) -> StorageOptions<StorageTarget> {
        let mut options = StorageOptions::for_vaults(&self.messages);
        for library in self.cloud.libraries() {
            if library != selected && self.cloud.same_vault(selected, library) {
                continue;
            }
            let writable = self.cloud.can_write(library);
            let mut label = if local_short && library == Library::Local {
                self.text(tr!("host_card_local"))
            } else {
                library.label(self)
            };
            if library == selected && self.moving_storage {
                label = self.text(tr!("storage_moving"));
            } else if matches!(library, Library::Team(_, _)) && !writable {
                label = self.text(tr!("vault_read_only_option", vault = label.as_str()));
            }
            options.sections[usize::from(library != Library::Local)].push(StorageChoice {
                id: format!("storage-choice-{library:?}").into(),
                target: StorageTarget::Library(library),
                icon: library.icon(),
                label: label.into(),
                disabled: !writable,
            });
        }
        if !self.cloud.connected() {
            options.sections[1].push(StorageChoice {
                id: "storage-choice-setup".into(),
                target: StorageTarget::Setup,
                icon: IconName::Settings,
                label: self.text(tr!("storage_setup_cloud")).into(),
                disabled: false,
            });
        }
        options
    }

    pub(super) fn writable_storage_options(&self, selected: Library) -> StorageOptions<Library> {
        let options = self.storage_options(selected, true);
        StorageOptions {
            labels: options.labels,
            sections: options.sections.map(|choices| {
                choices
                    .into_iter()
                    .filter_map(|choice| match choice.target {
                        StorageTarget::Library(target) if !choice.disabled => Some(StorageChoice {
                            id: choice.id,
                            target,
                            label: choice.label,
                            icon: choice.icon,
                            disabled: false,
                        }),
                        _ => None,
                    })
                    .collect()
            }),
        }
    }

    pub(super) fn storage_control(&self, editor: &Editor) -> impl IntoElement {
        editor.storage_picker.render(
            "host-storage",
            self.text(tr!("host_storage")),
            self.storage_busy() || !self.cloud.can_write(editor.library),
        )
    }

    pub(super) fn group_storage_confirmation(
        &self,
        draft: Uuid,
        destination: Library,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let prompt = match destination {
            Library::Local => self.text(tr!("storage_move_group_to_device")),
            library => self.text(tr!("vault_move_group", vault = library.label(self))),
        };
        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .gap_2()
            .p_4()
            .border_t_1()
            .border_color(DIVIDER.rgb())
            .child(prompt)
            .child(
                div()
                    .text_size(px(crate::ui::TEXT_SM))
                    .text_color(MUTED.rgb())
                    .child(self.text(tr!("storage_move_group_help"))),
            )
            .child(
                wrapping_button("move-group-with-hosts", self.text(tr!("storage_move_all")))
                    .primary()
                    .disabled(self.storage_busy())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.move_storage(draft, destination, true, window, cx);
                    })),
            )
            .child(
                wrapping_button("move-group-only", self.text(tr!("storage_move_group_only")))
                    .outline()
                    .disabled(self.storage_busy())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.move_storage(draft, destination, false, window, cx);
                    })),
            )
            .child(
                Button::new("cancel-group-storage")
                    .label(self.text(tr!("cancel")))
                    .ghost()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(editor) = &mut this.editor
                            && editor.draft == draft
                        {
                            editor.move_group_to = None;
                            cx.notify();
                        }
                    })),
            )
    }

    pub(super) fn change_storage(
        &mut self,
        draft: Uuid,
        destination: Library,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.storage_busy() || !self.cloud.can_write(destination) {
            return;
        }
        let Some(editor) = self.editor.as_mut().filter(|editor| editor.draft == draft) else {
            return;
        };
        if !self.cloud.can_write(editor.library) {
            return;
        }
        if editor.library == destination {
            editor.move_group_to = None;
            cx.notify();
            return;
        }
        if self.cloud.same_vault(editor.library, destination) {
            return;
        }
        if editor.original.is_none() {
            self.move_draft_storage(draft, destination, window, cx);
        } else if editor.profile.is_none() {
            editor.move_group_to = Some(destination);
            self.focus.focus(window, cx);
            cx.notify();
        } else {
            self.move_storage(draft, destination, false, window, cx);
        }
    }

    fn move_storage(
        &mut self,
        draft: Uuid,
        destination: Library,
        include_members: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.storage_busy() {
            return;
        }
        let Some(editor) = &self.editor else {
            return;
        };
        if editor.draft != draft
            || editor.library == destination
            || !self.cloud.can_write(editor.library)
            || !self.cloud.can_write(destination)
            || (editor.profile.is_none() && editor.move_group_to != Some(destination))
        {
            return;
        }
        let Some(original) = editor.original.clone() else {
            return;
        };
        let mut document = match editor.document(cx) {
            Ok(document) => document,
            Err(error) => {
                self.show_validation_error(error, cx);
                return;
            }
        };
        if let Some(profile) = &editor.profile
            && (profile.telnet.dirty(cx)
                || profile.telnet.error
                || original.telnet_endpoint() != document.telnet_endpoint())
        {
            self.error = Some(self.text(tr!("telnet_save_before_move")));
            self.flush_editor(cx);
            cx.notify();
            return;
        }
        let source = editor.library;
        let is_group = editor.profile.is_none();
        let old_id = original.key().id;
        assign_new_id(&mut document);
        let record = RecordMove {
            source: original,
            destination: document,
        };
        let members = (is_group && include_members).then(|| {
            self.group_members(source, old_id)
                .map(|document| {
                    let mut destination = document.clone();
                    assign_new_id(&mut destination);
                    RecordMove {
                        source: document.clone(),
                        destination,
                    }
                })
                .collect::<Vec<_>>()
        });
        let origin = MoveOrigin::Editor {
            draft,
            key: record.source.key(),
        };
        self.run_storage_move(
            source,
            destination,
            StorageMove::record(record, members),
            origin,
            window,
            cx,
        );
    }

    pub(super) fn move_selected_hosts(
        &mut self,
        source: Library,
        destination: Library,
        records: Vec<Document>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let moves = records
            .into_iter()
            .map(|source| {
                let mut destination = source.clone();
                assign_new_id(&mut destination);
                RecordMove {
                    source,
                    destination,
                }
            })
            .collect();
        self.run_storage_move(
            source,
            destination,
            StorageMove::hosts(moves),
            MoveOrigin::Selection,
            window,
            cx,
        );
    }

    pub(super) fn run_storage_move(
        &mut self,
        source: Library,
        destination: Library,
        transfer: StorageMove,
        origin: MoveOrigin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.storage_busy()
            || self.cloud.same_vault(source, destination)
            || !self.cloud.can_write(source)
            || !self.cloud.can_write(destination)
        {
            return;
        }
        let Some(scope) = self.credential_scope(source) else {
            return;
        };
        let proxies: Vec<_> = transfer
            .items()
            .filter(|item| matches!(item.source, Document::Profile { .. }))
            .filter_map(|item| {
                let settings = item
                    .destination
                    .proxy()
                    .filter(|settings| settings.requires_authentication)?;
                let key = item.source.key();
                Some((key, ProxyLogin::lookup_id(&scope, key.id, settings)))
            })
            .collect();
        let route = StorageRoute {
            source,
            destination,
        };
        let telnet: Vec<_> = transfer
            .items()
            .filter(|_| source.connection() != destination.connection())
            .filter_map(|item| {
                Some((
                    item.source.key(),
                    crate::credentials::telnet_profile_id(&scope, &item.source)?,
                ))
            })
            .collect();
        let vault = self.keychain.read(cx).login_vault(source.connection());
        if proxies.is_empty() && telnet.is_empty() {
            self.review_storage_move(route, transfer, origin, Default::default(), window, cx);
            return;
        }
        let available: std::collections::HashSet<_> = self
            .keychain
            .read(cx)
            .identity_options(destination.personal_connection())
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        let proxies = self.runtime.spawn_blocking(move || {
            let mut detached = Vec::new();
            for (key, id) in proxies {
                match ProxyLogin::load(&id)? {
                    Some(ProxyLogin::Direct(_)) => {}
                    Some(ProxyLogin::Identity(id)) if available.contains(&id) => {}
                    _ => detached.push(key),
                }
            }
            Ok::<_, alumnus_client_core::credentials::CredentialError>(detached)
        });
        let inspect = self.runtime.spawn(async move {
            let proxies = proxies.await.ok()?.ok()?;
            let mut identities = Vec::new();
            for (key, id) in telnet {
                if vault
                    .as_ref()?
                    .telnet_login(&id)
                    .await
                    .ok()?
                    .identity
                    .is_some()
                {
                    identities.push(key);
                }
            }
            Some((proxies, identities))
        });
        self.pending = true;
        cx.notify();
        cx.spawn_in(window, async move |hosts, cx| {
            let result = inspect.await;
            let _ = hosts.update_in(cx, |hosts, window, cx| {
                hosts.pending = false;
                match result {
                    Ok(Some(detached)) => {
                        hosts.review_storage_move(route, transfer, origin, detached, window, cx)
                    }
                    _ => {
                        hosts.error = Some(hosts.text(tr!("host_credentials_load_failed")));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn review_storage_move(
        &mut self,
        route: StorageRoute,
        mut transfer: StorageMove,
        origin: MoveOrigin,
        detached: (Vec<EntityKey>, Vec<EntityKey>),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut references = self.prepare_move_references(
            route.source,
            route.destination,
            &mut transfer,
            &detached.0,
            cx,
        );
        for item in transfer
            .items()
            .filter(|item| detached.1.contains(&item.source.key()))
        {
            references.detached.push(format!(
                "{} · Telnet · {}",
                self.document_summary(&item.source),
                self.text(tr!("identity_field"))
            ));
        }
        // Shared credentials can change remotely before the source deletions sync.
        let warn_shared_credentials = matches!(route.source, Library::Team(..))
            && transfer
                .items()
                .any(|item| matches!(item.source, Document::Profile { .. }));
        self.confirm_storage_changes(
            references.detached,
            warn_shared_credentials,
            window,
            cx,
            move |hosts, window, cx| {
                hosts.begin_storage_move(
                    route,
                    transfer,
                    references.identities,
                    origin,
                    window,
                    cx,
                );
            },
        );
    }

    fn begin_storage_move(
        &mut self,
        route: StorageRoute,
        mut transfer: StorageMove,
        identities: Vec<RelinkedIdentity>,
        origin: MoveOrigin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let StorageRoute {
            source,
            destination,
        } = route;
        if self.storage_busy()
            || !self.cloud.can_write(source)
            || !self.cloud.can_write(destination)
        {
            return;
        }
        let Some(store) = self.library_store.database.clone() else {
            return;
        };
        let (Some(source_scope), Some(destination_scope)) = (
            self.credential_scope(source),
            self.credential_scope(destination),
        ) else {
            self.error = Some(self.text(tr!("storage_move_failed")));
            cx.notify();
            return;
        };
        let proxy_identities = self
            .keychain
            .read(cx)
            .identity_options(destination.personal_connection())
            .into_iter()
            .map(|(id, _)| id)
            .collect::<Vec<_>>();
        let source_replica = self.cloud.replica(source).cloned();
        let destination_replica = self.cloud.replica(destination).cloned();
        let authorization = self.cloud.move_authorization(destination);
        let mut credentials = Vec::new();
        let mut moved_hosts = Vec::new();
        let login_source = self.keychain.read(cx).login_vault(source.connection());
        let login_destination = self.keychain.read(cx).login_vault(destination.connection());
        let mut telnet_moves = Vec::new();
        let mut group_proxy_logins = Vec::new();
        let destination_groups =
            Self::move_destination_groups(self.library_documents(destination), &transfer);
        for item in transfer.items() {
            if let (Some(from), Some(to)) = (
                crate::credentials::telnet_profile_id(&source_scope, &item.source),
                crate::credentials::telnet_profile_id(&destination_scope, &item.destination),
            ) && from != to
            {
                if item.source.telnet_endpoint() != item.destination.telnet_endpoint() {
                    self.error = Some(self.text(tr!("telnet_save_before_move")));
                    cx.notify();
                    return;
                }
                telnet_moves.push((from, to));
            }
            if let Document::Group { id, .. } = &item.source
                && let Some(proxy) = item
                    .source
                    .proxy()
                    .filter(|proxy| proxy.requires_authentication)
            {
                group_proxy_logins.push(ProxyLogin::lookup_id(&source_scope, *id, proxy));
            }
            if let (Some((source_id, source_target)), Some((destination_id, target))) = (
                self.effective_profile_target(source, &item.source),
                alumnus_client_core::credentials::profile_target_in(
                    &item.destination,
                    &destination_groups,
                ),
            ) {
                let (Some(from), Some(edited)) = (
                    self.association(source, source_id, &source_target),
                    self.association(source, source_id, &target),
                ) else {
                    self.error = Some(self.text(tr!("storage_move_failed")));
                    cx.notify();
                    return;
                };
                let same_target = from == edited;
                let current = self.credentials_for_move(&edited, same_target, cx);
                let password_edited = self.password_edited_for_move(&from, &edited, cx);
                let source_preferences =
                    ProfilePreferences::new(&source_scope, &item.source, &source_target);
                let linked_login = if matches!(source, Library::Team(..)) {
                    self.keychain
                        .read(cx)
                        .linked_username(&from)
                        .map(|username| {
                            let destination =
                                profile_id(&destination_scope, destination_id, &target);
                            MovedIdentityLogin {
                                username: username.to_owned(),
                                retained: identities.iter().any(|edit| {
                                    edit.identity.username == username
                                        && edit
                                            .identity
                                            .links
                                            .iter()
                                            .any(|link| link.association == destination)
                                }),
                            }
                        })
                } else {
                    None
                };
                credentials.push(CredentialMove {
                    from,
                    current,
                    password_edited,
                    same_target,
                    port_changed: !same_target
                        && alumnus_client_core::store::canonical_host(&source_target.host)
                            == alumnus_client_core::store::canonical_host(&target.host)
                        && source_target.username == target.username,
                    source_target,
                    source_id,
                    source_scope: source_scope.clone(),
                    destination_connection: destination.connection(),
                    destination_id,
                    destination_scope: destination_scope.clone(),
                    destination_target: target,
                    source_team: matches!(source, Library::Team(..)),
                    destination_team: matches!(destination, Library::Team(..)),
                    linked_login,
                    source_preferences,
                    proxy_identities: proxy_identities.clone(),
                });
                moved_hosts.push((source_id, destination_id));
            }
        }
        if let MoveOrigin::Editor { draft, .. } = origin {
            if let Some(editor) = &mut self.editor {
                editor.move_group_to = None;
            }
            self.autosave.discard_draft(draft);
        }
        self.cloud.cancel_library_sync(source);
        self.cloud.cancel_library_sync(destination);
        self.moving_storage = true;
        self.pending = true;
        self.error = None;
        self.focus.focus(window, cx);
        cx.notify();
        let work = self.runtime.spawn(async move {
            let mut identity_links = Vec::with_capacity(identities.len());
            for identity in identities {
                identity_links.push(
                    identity
                        .vault
                        .prepare_identity_link_edit(identity.previous, identity.identity)
                        .await
                        .map_err(|_| MoveFailure::Credentials)?,
                );
            }
            transfer.set_identity_link_edits(identity_links);
            let telnet = if telnet_moves.is_empty() {
                None
            } else {
                Some(
                    alumnus_client_core::private_vault::TelnetTransfer::prepare(
                        login_source.ok_or(MoveFailure::Credentials)?,
                        login_destination.ok_or(MoveFailure::Credentials)?,
                        telnet_moves,
                    )
                    .await
                    .map_err(|_| MoveFailure::Credentials)?,
                )
            };
            let mut result = if let Some(replica) = &destination_replica
                && (matches!(destination, Library::Team(_, _)) || source_replica.is_some())
            {
                let Some(authorization) = authorization else {
                    if let Some(telnet) = telnet {
                        telnet.finish(false).await;
                    }
                    return Err(MoveFailure::Offline);
                };
                let mut authorization = authorization.lock().await;
                replica
                    .move_into_vault_with_credentials(
                        source_replica.as_deref(),
                        transfer,
                        credentials,
                        &mut authorization,
                    )
                    .await
            } else {
                let replica = source_replica
                    .as_ref()
                    .or(destination_replica.as_ref())
                    .ok_or(MoveFailure::Write)?;
                let direction = if destination == Library::Local {
                    MoveDestination::Local
                } else {
                    MoveDestination::Cloud
                };
                replica
                    .move_with_credentials(direction, transfer, credentials)
                    .await
            };
            if let Some(telnet) = telnet {
                match &mut result {
                    Ok((_, cleaned)) => *cleaned &= telnet.finish(true).await,
                    Err(MoveFailure::Unconfirmed) => {}
                    Err(_) => {
                        telnet.finish(false).await;
                    }
                }
            }
            if let Ok((_, cleaned)) = &mut result
                && !group_proxy_logins.is_empty()
            {
                *cleaned &= tokio::task::spawn_blocking(move || {
                    let mut cleaned = true;
                    for id in group_proxy_logins {
                        cleaned &= ProxyLogin::save(&id, None).is_ok();
                    }
                    cleaned
                })
                .await
                .unwrap_or(false);
            }
            let mut views = Vec::new();
            for (library, replica) in [(source, source_replica), (destination, destination_replica)]
            {
                let view = match replica {
                    Some(replica) => super::cloud_panel::read_replica(&replica).await.ok(),
                    None => store.local_documents().await.ok().map(ReplicaView::local),
                };
                if let Some(view) = view {
                    views.push((library, view));
                }
            }
            Ok((result, views))
        });
        cx.spawn_in(window, async move |this, cx| {
            let (result, views) = work
                .await
                .unwrap_or(Err(MoveFailure::Write))
                .unwrap_or_else(|error| (Err(error), Vec::new()));
            let _ = this.update_in(cx, |this, window, cx| {
                this.pending = false;
                this.moving_storage = false;
                let group_was_open = matches!(origin, MoveOrigin::Editor { key, .. }
                    if key.kind == alumnus_sync_protocol::EntityKind::Group
                        && this.scope == Scope::Group(source, key.id));
                for (library, view) in views {
                    this.publish_library(library, view);
                }
                match result {
                    Ok((documents, cleaned)) => {
                        this.keychain
                            .update(cx, |keychain, cx| keychain.refresh_private(cx));
                        this.reconcile_forwarding_connections(cx);
                        if !cleaned {
                            this.error = Some(this.text(tr!("host_credentials_remove_failed")));
                        }
                        match origin {
                            MoveOrigin::Selection => {
                                this.selection = None;
                                this.scope = Scope::All;
                            }
                            MoveOrigin::Editor { draft, .. } => {
                                if let Some(document) = documents.into_iter().next() {
                                    this.finish_editor_storage_move(
                                        draft,
                                        route,
                                        document,
                                        group_was_open,
                                        window,
                                        cx,
                                    );
                                }
                            }
                            MoveOrigin::Snippet { draft, key } => {
                                if let Some(document) = documents.into_iter().next() {
                                    this.finish_snippet_storage_move(
                                        draft,
                                        source,
                                        key,
                                        destination,
                                        document,
                                        cx,
                                    );
                                }
                            }
                        }
                        let stars = moved_hosts
                            .iter()
                            .filter(|(id, _)| this.library_store.is_starred(source, *id))
                            .flat_map(|&(from, to)| {
                                [
                                    (source.host_star(from), false),
                                    (destination.host_star(to), true),
                                ]
                            })
                            .collect();
                        this.save_stars(stars, cx);
                        for recent in &mut this.shell.recent_hosts {
                            if recent.library == source
                                && let Some((_, id)) =
                                    moved_hosts.iter().find(|(id, _)| *id == recent.id)
                            {
                                recent.library = destination;
                                recent.id = *id;
                            }
                        }
                    }
                    Err(error) => {
                        this.error = Some(match error {
                            MoveFailure::Changed => this.text(tr!("storage_source_changed")),
                            MoveFailure::Credentials => {
                                this.text(tr!("host_credentials_save_failed"))
                            }
                            MoveFailure::UnverifiedSource => {
                                this.text(tr!("storage_move_unverified_source"))
                            }
                            MoveFailure::Write => this.text(tr!("storage_move_failed")),
                            MoveFailure::Offline => this.text(tr!("vault_move_online")),
                            MoveFailure::Unconfirmed => this.text(tr!("vault_move_unconfirmed")),
                        });
                        this.cancel_deferred_close();
                    }
                }
                this.finish_library_write(true, cx);
            });
        })
        .detach();
    }

    fn finish_editor_storage_move(
        &mut self,
        draft: Uuid,
        route: StorageRoute,
        document: Document,
        group_was_open: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let StorageRoute {
            source,
            destination,
        } = route;
        let key = document.key();
        if group_was_open && self.groups(destination).any(|(id, _)| id == key.id) {
            self.scope = Scope::Group(destination, key.id);
        } else if matches!(document, Document::Profile { .. })
            && matches!(self.scope, Scope::Group(library, _) if library == source)
        {
            self.scope = Scope::All;
        }
        if let Some(previous) = self.editor.as_ref().filter(|editor| editor.draft == draft) {
            let inherited_id = self.profile_group_defaults(destination, &document).identity;
            let available = self
                .inherited_identity(destination, inherited_id, "", cx)
                .is_some();
            let mut editor = Editor::new(
                document,
                destination,
                available,
                true,
                &self.messages,
                window,
                cx,
            );
            editor.scroll = previous.scroll.clone();
            self.editor = Some(editor);
            self.refresh_profile_credentials(window, cx);
            self.refresh_team_credential_storage(cx);
        }
    }
}

#[derive(Clone, Copy)]
struct StorageRoute {
    source: Library,
    destination: Library,
}

pub(super) fn assign_new_id(document: &mut Document) {
    match document {
        Document::Group { id, .. }
        | Document::Profile { id, .. }
        | Document::Snippet { id, .. }
        | Document::SnippetPackage { id, .. }
        | Document::ForwardingRule { id, .. } => *id = Uuid::new_v4(),
        _ => unreachable!("only library records use this storage picker"),
    }
}
