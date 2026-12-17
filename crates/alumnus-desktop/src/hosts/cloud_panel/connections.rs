use std::{collections::HashSet, sync::Arc};

use alumnus_client_core::{
    private_vault::PrivateVault,
    replica::{self, Resolution, SyncIssue},
    store::{CloudConnection, CloudPreferences, CloudSettings},
    sync_api::SyncApi,
};
use tokio::{
    sync::Mutex,
    task::{AbortHandle, Id, JoinHandle},
};
use tokio_util::sync::CancellationToken;

use crate::{
    cloud::{Authorization, Status},
    keychain::PersonalCredentials,
};

use crate::hosts::*;

use super::{
    login::PasswordForm,
    vaults::{self, Team, VaultControls},
};

#[derive(Default)]
pub(in crate::hosts) struct Cloud {
    pub(super) connections: Vec<CloudAccount>,
    pub(super) restoring: bool,
    pub(super) selected: Option<Uuid>,
    pub(super) default_connection: Option<Uuid>,
    pub(super) server_input: Option<Entity<InputState>>,
    _server_input_events: Option<Subscription>,
    pub(super) login_task: Option<AbortHandle>,
    pub(super) login_attempt: Option<Uuid>,
    pub(super) login_in_browser: bool,
    pub(super) password_form: Option<PasswordForm>,
    pub(super) import: Option<HashSet<EntityKey>>,
    pub(super) vault_controls: VaultControls,
    pub(in crate::hosts) saving_default_storage: bool,
}

pub(super) struct CloudAccount {
    pub(super) id: Uuid,
    pub(super) settings: CloudSettings,
    pub(super) replica: Arc<Replica>,
    pub(super) view: ReplicaView,
    pub(super) authorization: Arc<Mutex<Authorization>>,
    pub(super) status: Status,
    pub(super) sync_task: Option<(Id, CancellationToken)>,
    pub(super) teams: Vec<Team>,
}

impl CloudAccount {
    pub(super) fn new(
        connection: CloudConnection,
        replica: Arc<Replica>,
        authorization: Authorization,
    ) -> Self {
        let teams = connection
            .settings
            .teams
            .iter()
            .map(|team| Team::new(team.clone(), &replica))
            .collect();
        Self {
            id: connection.id,
            settings: connection.settings,
            replica,
            view: ReplicaView::default(),
            authorization: Arc::new(Mutex::new(authorization)),
            status: Status::Locked,
            sync_task: None,
            teams,
        }
    }

    pub(super) fn cancel_sync(&mut self) {
        if let Some((_, cancel)) = self.sync_task.take() {
            cancel.cancel();
        }
    }

    pub(super) fn subject(&self) -> &str {
        self.settings
            .display_name
            .as_deref()
            .or_else(|| {
                self.settings
                    .account
                    .as_ref()
                    .map(|account| account.subject.as_str())
            })
            .unwrap_or_default()
    }

    pub(super) fn server_label(&self) -> &str {
        self.settings
            .server
            .trim_start_matches("https://")
            .trim_end_matches('/')
    }
}

impl Drop for CloudAccount {
    fn drop(&mut self) {
        self.cancel_sync();
    }
}

impl Drop for Cloud {
    fn drop(&mut self) {
        if let Some(task) = &self.login_task {
            task.abort();
        }
    }
}

impl Cloud {
    pub(in crate::hosts) fn connected(&self) -> bool {
        !self.connections.is_empty()
    }

    pub(super) fn connection(&self, id: Uuid) -> Option<&CloudAccount> {
        self.connections
            .iter()
            .find(|connection| connection.id == id)
    }

    pub(super) fn connection_mut(&mut self, id: Uuid) -> Option<&mut CloudAccount> {
        self.connections
            .iter_mut()
            .find(|connection| connection.id == id)
    }

    pub(super) fn selected(&self) -> Option<&CloudAccount> {
        self.connection(self.selected?)
    }

    pub(in crate::hosts) fn default_library(&self) -> Library {
        self.default_connection
            .filter(|&id| self.connection(id).is_some())
            .map_or(Library::Local, Library::Cloud)
    }

    pub(in crate::hosts) fn writable_default_library(&self) -> Library {
        let library = self.default_library();
        if self.can_write(library) {
            library
        } else {
            Library::Local
        }
    }

    pub(in crate::hosts) fn signing_in(&self) -> bool {
        self.login_attempt.is_some()
    }

    pub(in crate::hosts) fn cancel_library_sync(&mut self, library: Library) {
        if let Some(connection) = library.connection().and_then(|id| self.connection_mut(id)) {
            connection.cancel_sync();
        }
    }
}

impl Hosts {
    pub(super) fn personal_replica(
        store: Store,
        api: SyncApi,
        account: alumnus_client_core::Account,
    ) -> Arc<Replica> {
        let scope = crate::credentials::identifier(&[
            api.server().as_str(),
            &account.issuer,
            &account.subject,
        ]);
        let replica = Replica::new(store, api, account);
        let keyring = PrivateVault::personal(scope.clone(), Arc::new(replica.credentials()));
        Arc::new(replica.with_private_vault(scope, keyring))
    }

    pub(super) fn update_personal_credentials(&mut self, cx: &mut Context<Self>) {
        let connections = self
            .cloud
            .connections
            .iter()
            .filter_map(|connection| {
                let library = Library::Cloud(connection.id);
                let replica = Arc::new(connection.replica.credentials());
                Some(PersonalCredentials {
                    id: connection.id,
                    name: library.label(self),
                    vault: PrivateVault::personal(
                        self.cloud_credential_scope(library)?,
                        replica.clone(),
                    ),
                    replica,
                    authorization: connection.authorization.clone(),
                })
            })
            .collect();
        self.keychain.update(cx, |keychain, cx| {
            keychain.set_default_connection(self.cloud.default_connection);
            keychain.set_personal_credentials(connections, cx)
        });
    }

    pub(in crate::hosts) fn cloud_credential_scope(&self, library: Library) -> Option<String> {
        let settings = &self.cloud.connection(library.connection()?)?.settings;
        let account = settings.account.as_ref()?;
        let parts = [&*settings.server, &*account.issuer, &*account.subject];
        Some(match library {
            Library::Team(_, id) => {
                crate::credentials::identifier(&[parts[0], parts[1], parts[2], &id.to_string()])
            }
            _ => crate::credentials::identifier(&parts),
        })
    }

    pub(in crate::hosts) fn prepare_cloud_form(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cloud.vault_controls.prepare(window, cx);
        if SyncApi::restricted_server().is_some() || self.cloud.server_input.is_some() {
            return;
        }
        let server = self
            .cloud
            .selected()
            .map(|connection| connection.settings.server.clone());
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("https://sync.example.com")
                .default_value(server.unwrap_or_default())
        });
        self.cloud._server_input_events =
            Some(
                cx.subscribe_in(&input, window, |hosts, _, event, window, cx| {
                    if matches!(event, InputEvent::PressEnter { .. })
                        && hosts.shell.workspace == Workspace::CloudSync
                        && hosts.shell.active_tab.is_none()
                    {
                        hosts.discover_sign_in(window, cx);
                    }
                }),
            );
        self.cloud.server_input = Some(input);
    }

    pub(super) fn select_cloud(
        &mut self,
        id: Option<Uuid>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cloud.selected = id;
        self.cloud.import = None;
        self.cloud.password_form = None;
        self.cloud.vault_controls.reset(window, cx);
        let server = self
            .cloud
            .selected()
            .map(|connection| connection.settings.server.clone());
        if let Some(input) = &self.cloud.server_input {
            input.update(cx, |input, cx| {
                input.set_value(server.unwrap_or_default(), window, cx)
            });
        }
        self.error = None;
        cx.notify();
    }

    pub(in crate::hosts) fn restore_cloud(
        &mut self,
        preferences: CloudPreferences,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(store) = self.library_store.database.clone() else {
            return;
        };
        for connection in preferences.connections {
            let (Some(account), Ok(api)) = (
                connection.settings.account.clone(),
                SyncApi::new(&connection.settings.server),
            ) else {
                continue;
            };
            let replica = Self::personal_replica(store.clone(), api, account.clone());
            let authorization = Authorization::restore(connection.settings.clone(), account);
            let connection = CloudAccount::new(connection, replica, authorization);
            self.cloud.connections.push(connection);
        }
        self.cloud.default_connection = preferences
            .default_connection
            .filter(|id| self.cloud.connection(*id).is_some());
        let selected = self
            .cloud
            .connections
            .first()
            .map(|connection| connection.id);
        if selected.is_none() {
            return;
        }
        self.select_cloud(selected, window, cx);
        self.update_personal_credentials(cx);
        self.cloud.restoring = true;
        let replicas = self
            .cloud
            .libraries()
            .filter_map(|library| Some((library, self.cloud.replica(library)?.clone())))
            .collect::<Vec<_>>();
        let load = self.runtime.spawn(async move {
            let mut views = Vec::new();
            for (library, replica) in replicas {
                match read_replica(&replica).await {
                    Ok(view) => views.push((library, replica, view)),
                    Err(error) => {
                        tracing::warn!(%error, "Could not restore the local cloud replica")
                    }
                }
            }
            views
        });
        cx.spawn(async move |this, cx| {
            let result = load.await;
            let _ = this.update(cx, |this, cx| {
                this.cloud.restoring = false;
                if let Ok(views) = result
                    && !this.pending
                    && !this.autosave.busy()
                {
                    for (library, replica, view) in views {
                        if this.cloud.is_current(library, &replica) {
                            this.publish_library(library, view);
                        }
                    }
                }
                this.sync_now(cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn cancel_login(&mut self, cx: &mut Context<Self>) {
        if let Some(task) = self.cloud.login_task.take() {
            task.abort();
            self.cloud.login_attempt = None;
            self.sync_now(cx);
            cx.notify();
        }
    }

    pub(super) fn confirm_sign_out(&self, id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        let mut description = self.text(tr!("sign_out_confirmation"));
        if self.sftp.cloud_has_open_copies(id, cx) {
            description.push_str("\n\n");
            description.push_str(&self.text(tr!("sftp_disconnect_copies")));
        }
        use crate::ui::confirmation_dialog::{Confirmation, confirm_action};

        confirm_action(
            window,
            cx,
            self.messages.clone(),
            Confirmation {
                title: self.text(tr!("sign_out")),
                description,
                action_id: "confirm-cloud-sign-out",
                action_label: self.text(tr!("sign_out")),
                enabled: true,
                destructive: true,
            },
            move |hosts, window, cx| hosts.sign_out(id, window, cx),
        );
    }

    pub(super) fn sign_out(&mut self, id: Uuid, window: &Window, cx: &mut Context<Self>) {
        if self.storage_busy() || self.keychain.read(cx).busy() {
            return;
        }
        if self.sftp_uses_cloud(id) && self.sftp.transfer_active(cx) {
            self.error = Some(self.text(tr!("sftp_sign_out_transfer")));
            cx.notify();
            return;
        }
        let (Some(store), Some(connection)) = (
            self.library_store.database.clone(),
            self.cloud.connection_mut(id),
        ) else {
            return;
        };
        connection.cancel_sync();
        let authorization = connection.authorization.clone();
        self.pending = true;
        self.error = None;
        cx.notify();
        let save = self.runtime.spawn(async move {
            let mut authorization = authorization.lock().await;
            if !authorization.forget().await {
                return Err(StoreError::Credentials);
            }
            store.remove_cloud_connection(id).await
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = save.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.pending = false;
                match result {
                    Ok(Ok(())) => {
                        this.cloud
                            .connections
                            .retain(|connection| connection.id != id);
                        if this.cloud.default_connection == Some(id) {
                            this.cloud.default_connection = None;
                        }
                        this.update_personal_credentials(cx);
                        this.discard_cloud_snippet_state(id, cx);
                        this.discard_cloud_key_export(id, cx);
                        crate::library_usage::forget_connection(id, cx);
                        this.library_store
                            .stars
                            .retain(|star| star.connection != Some(id));
                        this.shell
                            .recent_hosts
                            .retain(|host| host.library.connection() != Some(id));
                        let closed_tabs = this
                            .shell
                            .tabs
                            .iter()
                            .filter_map(|tab| {
                                (tab.session()?.read(cx).cloud_connection() == Some(id))
                                    .then_some(tab.id)
                            })
                            .collect::<Vec<_>>();
                        for tab in closed_tabs {
                            this.close_tab(tab, window, cx);
                        }
                        this.disconnect_cloud_agents(id, cx);
                        this.disconnect_cloud_sftp(id, cx);
                        this.disconnect_cloud_forwarding(id, cx);
                        if this
                            .editor
                            .as_ref()
                            .is_some_and(|editor| editor.library.connection() == Some(id))
                        {
                            this.close_editor(cx);
                        }
                        if this
                            .selection
                            .as_ref()
                            .is_some_and(|selection| selection.connection() == Some(id))
                        {
                            this.selection = None;
                        }
                        this.validate_scope();
                        let next = this
                            .cloud
                            .connections
                            .first()
                            .map(|connection| connection.id);
                        this.select_cloud(next, window, cx);
                    }
                    Ok(Err(StoreError::Credentials)) => {
                        this.error = Some(this.text(tr!("sign_out_credentials_failed")));
                    }
                    _ => {
                        this.error = Some(this.text(tr!("sync_settings_failed")));
                    }
                }
                this.finish_library_write(true, cx);
            });
        })
        .detach();
    }

    pub(in crate::hosts) fn sync_now(&mut self, cx: &mut Context<Self>) {
        self.sync_cloud(None, cx);
    }

    pub(super) fn sync_cloud(&mut self, selected: Option<Uuid>, cx: &mut Context<Self>) {
        self.sync_interface_theme(selected, cx);
        self.sync_connections(selected, cx);
        self.keychain
            .update(cx, |keychain, cx| keychain.sync_private(selected, cx));
    }

    pub(crate) fn theme_sync_accounts(&self) -> Vec<(Uuid, String)> {
        self.cloud
            .connections
            .iter()
            .map(|account| {
                let server = account.server_label();
                let subject = account.subject();
                let label = if subject.is_empty() {
                    server.to_owned()
                } else {
                    format!("{subject} · {server}")
                };
                (account.id, label)
            })
            .collect()
    }

    pub(crate) fn sync_interface_theme(&mut self, selected: Option<Uuid>, cx: &mut Context<Self>) {
        let Some(id) = self.appearance.read(cx).theme_sync_connection() else {
            return;
        };
        if selected.is_some_and(|selected| selected != id) {
            return;
        }
        if let Some(connection) = self.cloud.connection(id) {
            let authorization = connection.authorization.clone();
            let replica = connection.replica.clone();
            self.appearance.update(cx, |appearance, cx| {
                appearance.sync_interface_theme(authorization, replica, cx);
            });
        }
    }

    pub(super) fn unlock_personal_hosts(
        &mut self,
        id: Uuid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.switch_workspace_then(Workspace::Keychain, window, cx, move |hosts, window, cx| {
            hosts.keychain.update(cx, |keychain, cx| {
                keychain.open_personal_unlock(id, window, cx)
            });
        });
    }

    pub(super) fn sync_connections(&mut self, selected: Option<Uuid>, cx: &mut Context<Self>) {
        if self.pending
            || self.autosave.busy()
            || self.cloud.restoring
            || (self.cloud.signing_in() && self.cloud.login_task.is_none())
        {
            return;
        }
        let Some(store) = self.library_store.database.clone() else {
            return;
        };
        let mut jobs = Vec::new();
        for connection in &mut self.cloud.connections {
            if connection.sync_task.is_some() || selected.is_some_and(|id| id != connection.id) {
                continue;
            }
            let store = store.clone();
            let connection_id = connection.id;
            let replica = connection.replica.clone();
            let authorization = connection.authorization.clone();
            let known_teams = connection.settings.teams.clone();
            let teams = connection.teams.clone();
            let cancel = CancellationToken::new();
            let worker_cancel = cancel.clone();
            let work = self.runtime.spawn(async move {
                let mut authorization = authorization.lock().await;
                let status = authorization.sync(&replica, &worker_cancel).await;
                let vaults = vaults::sync_teams(
                    &mut authorization,
                    &store,
                    connection_id,
                    &replica,
                    vaults::CachedTeams {
                        known: known_teams,
                        replicas: teams,
                    },
                    status,
                    &worker_cancel,
                )
                .await;
                (read_replica(&replica).await, vaults)
            });
            let id = work.id();
            connection.sync_task = Some((id, cancel));
            jobs.push((connection_id, id, work));
        }
        if !jobs.is_empty() {
            cx.notify();
        }
        for (connection_id, id, work) in jobs {
            cx.spawn(async move |this, cx| {
                let result = work.await;
                let _ = this.update(cx, |this, cx| {
                    let Some(connection) = this.cloud.connection_mut(connection_id) else {
                        return;
                    };
                    if connection
                        .sync_task
                        .as_ref()
                        .is_none_or(|(task, _)| *task != id)
                    {
                        return;
                    }
                    connection.sync_task = None;
                    match result {
                        Ok((Ok(view), update)) => {
                            connection.status = update.status;
                            connection.settings.teams = update.known_teams;
                            if !this.pending && !this.autosave.busy() {
                                connection.teams = update.teams;
                                connection.view = view;
                                this.validate_scope();
                                this.refresh_synced_editors = true;
                            }
                            if update.cache_failed {
                                tracing::warn!("Could not save cloud sync settings");
                                this.error = Some(this.text(tr!("sync_settings_failed")));
                            }
                            this.reconcile_forwarding_connections(cx);
                        }
                        Ok((Err(replica::Error::Locked), update)) => {
                            connection.status = update.status;
                            connection.teams = update.teams;
                            connection.settings.teams = update.known_teams;
                            connection.view = ReplicaView::default();
                            this.validate_scope();
                            this.refresh_synced_editors = true;
                        }
                        Ok((Err(error), _)) => {
                            tracing::warn!(%error, "Could not read the local cloud replica");
                            connection.status = Status::Offline;
                        }
                        Err(error) => {
                            tracing::warn!(%error, "Cloud sync task failed");
                            connection.status = Status::Offline;
                        }
                    }
                    cx.notify();
                });
            })
            .detach();
        }
    }

    pub(super) fn resolve(
        &mut self,
        library: Library,
        key: EntityKey,
        resolution: Resolution,
        cx: &mut Context<Self>,
    ) {
        if self.pending || self.autosave.busy() || !self.cloud.can_write(library) {
            return;
        }
        let Some(replica) = self.cloud.replica(library).cloned() else {
            return;
        };
        let work = self.runtime.spawn(async move {
            replica.resolve(key, resolution).await?;
            Ok((read_replica(&replica).await?, true))
        });
        self.wait_cloud(library, work, self.text(tr!("resolve_failed")), cx);
    }

    pub(super) fn import(&mut self, cx: &mut Context<Self>) {
        if self.pending || self.autosave.busy() || self.keychain.read(cx).busy() {
            return;
        }
        let Some(connection) = self.cloud.selected() else {
            return;
        };
        let id = connection.id;
        let replica = connection.replica.clone();
        let library = Library::Cloud(id);
        let Some(selected) = self
            .cloud
            .import
            .clone()
            .filter(|selected| !selected.is_empty())
        else {
            return;
        };
        if !self.cloud.can_write(library) {
            return;
        }
        self.cloud.cancel_library_sync(library);
        self.pending = true;
        self.error = None;
        cx.notify();
        let destination = replica.clone();
        let work = self.runtime.spawn(async move {
            destination.copy_local_to_personal(selected).await?;
            // A committed copy must never be retried just because its view failed to reload.
            Ok::<_, replica::CopyError>(read_replica(&destination).await)
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.pending = false;
                if this.cloud.is_current(library, &replica) {
                    match result {
                        Ok(Ok(view)) => {
                            this.cloud.import = None;
                            if let Ok(view) = view {
                                this.publish_library(library, view);
                            }
                        }
                        Ok(Err(error)) => {
                            tracing::warn!(%error, "Could not copy local records to Personal Vault");
                            this.error = Some(this.text(tr!("import_failed")));
                        }
                        Err(error) => {
                            tracing::warn!(%error, "Personal Vault copy task failed");
                            this.error = Some(this.text(tr!("import_failed")));
                        }
                    }
                }
                this.finish_library_write(true, cx);
            });
        })
        .detach();
    }

    pub(super) fn wait_cloud(
        &mut self,
        library: Library,
        work: JoinHandle<Result<(ReplicaView, bool), replica::Error>>,
        failure: String,
        cx: &mut Context<Self>,
    ) {
        let replica = self.cloud.replica(library).cloned();
        self.cloud.cancel_library_sync(library);
        self.pending = true;
        self.error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.pending = false;
                if !replica
                    .as_ref()
                    .is_some_and(|previous| this.cloud.is_current(library, previous))
                {
                    this.sync_now(cx);
                    cx.notify();
                    return;
                }
                this.error = match result {
                    Ok(Ok((view, cleaned))) => {
                        this.publish_library(library, view);
                        this.editor = None;
                        this.sync_now(cx);
                        (!cleaned).then(|| this.text(tr!("host_credentials_remove_failed")))
                    }
                    Ok(Err(replica::Error::MissingGroup)) => Some(this.text(tr!("group_missing"))),
                    Ok(Err(replica::Error::Conflict)) => Some(this.text(tr!("conflicts"))),
                    _ => Some(failure),
                };
                this.start_autosave(cx);
                cx.notify();
            });
        })
        .detach();
    }
}

#[derive(Clone, Default)]
pub(in crate::hosts) struct ReplicaView {
    pub(in crate::hosts) documents: Vec<Document>,
    pub(in crate::hosts) issues: Vec<SyncIssue>,
}

impl ReplicaView {
    pub(in crate::hosts) fn local(documents: Vec<Document>) -> Self {
        Self {
            documents,
            issues: Vec::new(),
        }
    }

    pub(in crate::hosts) fn cloud(mut documents: Vec<Document>, issues: Vec<SyncIssue>) -> Self {
        documents.retain(|document| {
            !matches!(
                document,
                Document::Credential { .. } | Document::Encrypted { .. }
            )
        });
        documents.sort_by_cached_key(|document| match document {
            Document::Profile { name, .. }
            | Document::Group { name, .. }
            | Document::Snippet { name, .. }
            | Document::SnippetPackage { name, .. }
            | Document::ForwardingRule { name, .. } => name.to_lowercase(),
            Document::Credential { .. } | Document::Encrypted { .. } => String::new(),
        });
        Self { documents, issues }
    }
}

pub(in crate::hosts) async fn read_replica(
    replica: &Replica,
) -> Result<ReplicaView, replica::Error> {
    let (documents, issues) = replica.view().await?;
    Ok(ReplicaView::cloud(documents, issues))
}
