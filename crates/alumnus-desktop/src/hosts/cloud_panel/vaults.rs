use std::sync::Arc;

use alumnus_client_core::{cloud::TeamCredentialAccess, replica::SyncIssueKind};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

use gpui::{Div, SharedString, px};
use gpui_component::{ActiveTheme as _, Disableable as _, button::ButtonVariants as _};
use gpui_kit_assets::IconName;

use crate::{
    cloud::{Authorization, Status},
    ui::{self, BORDER, SUCCESS},
};

use crate::hosts::*;

use alumnus_sync_protocol::{TeamVault, VaultRole};
use gpui::ClipboardItem;

use super::*;
use crate::cloud::{VaultAction, VaultError, VaultResult};

#[derive(Clone)]
pub(super) struct Team {
    vault: TeamVault,
    replica: Arc<Replica>,
    view: ReplicaView,
}

impl Team {
    pub(super) fn new(vault: TeamVault, personal: &Replica) -> Self {
        Self {
            replica: Arc::new(personal.team(vault.id)),
            vault,
            view: ReplicaView::default(),
        }
    }
}

#[derive(Default)]
pub(super) struct VaultControls {
    name: Option<Entity<InputState>>,
    invitation: Option<Entity<InputState>>,
    feedback: Option<String>,
    archive: Option<ArchiveView>,
    saving_archive: bool,
}

struct ArchiveView {
    team: Uuid,
    documents: Vec<Document>,
    selected: Option<alumnus_sync_protocol::EntityKey>,
    scroll: gpui::ScrollHandle,
}

impl VaultControls {
    pub(super) fn clear_feedback(&mut self) {
        self.feedback = None;
    }

    pub(super) fn prepare(&mut self, window: &mut Window, cx: &mut Context<Hosts>) {
        self.name
            .get_or_insert_with(|| cx.new(|cx| InputState::new(window, cx)));
        self.invitation
            .get_or_insert_with(|| cx.new(|cx| InputState::new(window, cx)));
    }

    pub(super) fn reset(&mut self, window: &mut Window, cx: &mut Context<Hosts>) {
        self.feedback = None;
        self.archive = None;
        for input in [&self.name, &self.invitation].into_iter().flatten() {
            input.update(cx, |input, cx| input.set_value("", window, cx));
        }
    }
}

impl CloudAccount {
    pub(super) fn has_issue(&self, kind: SyncIssueKind) -> bool {
        self.view
            .issues
            .iter()
            .chain(
                self.teams
                    .iter()
                    .filter(|team| !team.vault.archived)
                    .flat_map(|team| &team.view.issues),
            )
            .any(|issue| issue.kind == kind)
    }

    fn team(&self, id: Uuid) -> Option<&Team> {
        self.teams.iter().find(|team| team.vault.id == id)
    }

    fn active_team(&self, id: Uuid) -> Option<&Team> {
        self.team(id).filter(|team| !team.vault.archived)
    }

    fn team_mut(&mut self, id: Uuid) -> Option<&mut Team> {
        self.teams.iter_mut().find(|team| team.vault.id == id)
    }
}

impl Cloud {
    pub(in crate::hosts) fn saving_vault_archive(&self) -> bool {
        self.vault_controls.saving_archive
    }

    pub(in crate::hosts) fn team_credential_access(
        &self,
        library: Library,
        host: Uuid,
    ) -> Option<TeamCredentialAccess> {
        let Library::Team(connection, vault) = library else {
            return None;
        };
        let account = self.connection(connection)?;
        let team = account.active_team(vault)?;
        Some(TeamCredentialAccess::new(
            account.authorization.clone(),
            team.replica.clone(),
            vault,
            host,
        ))
    }

    pub(in crate::hosts) fn libraries(&self) -> impl Iterator<Item = Library> + '_ {
        std::iter::once(Library::Local).chain(self.connections.iter().flat_map(|connection| {
            std::iter::once(Library::Cloud(connection.id)).chain(
                connection
                    .teams
                    .iter()
                    .filter(|team| !team.vault.archived)
                    .map(|team| Library::Team(connection.id, team.vault.id)),
            )
        }))
    }

    pub(in crate::hosts) fn team_label(&self, connection: Uuid, id: Uuid) -> Option<&str> {
        Some(
            self.connection(connection)?
                .active_team(id)?
                .vault
                .name
                .as_str(),
        )
    }

    pub(in crate::hosts) fn library_account_label(&self, library: Library) -> Option<String> {
        if self.connections.len() < 2 {
            return None;
        }
        let connection = self.connection(library.connection()?)?;
        let same_server = self
            .connections
            .iter()
            .filter(|other| other.settings.server == connection.settings.server);
        if same_server.clone().count() < 2 {
            return Some(connection.server_label().to_owned());
        }
        let subject = connection.subject();
        let name = if same_server
            .filter(|other| other.subject() == subject)
            .count()
            > 1
        {
            connection.settings.account.as_ref()?.subject.as_str()
        } else {
            subject
        };
        Some(format!("{} ({name})", connection.server_label()))
    }

    pub(in crate::hosts) fn documents(&self, library: Library) -> &[Document] {
        match library {
            Library::Local => &[],
            Library::Cloud(id) => self
                .connection(id)
                .map_or(&[], |connection| &connection.view.documents),
            Library::Team(id, team) => self
                .connection(id)
                .and_then(|connection| connection.active_team(team))
                .map_or(&[], |team| &team.view.documents),
        }
    }

    pub(in crate::hosts) fn replica(&self, library: Library) -> Option<&Arc<Replica>> {
        match library {
            Library::Local => None,
            Library::Cloud(id) => Some(&self.connection(id)?.replica),
            Library::Team(id, team) => Some(&self.connection(id)?.active_team(team)?.replica),
        }
    }

    pub(in crate::hosts) fn is_current(&self, library: Library, replica: &Arc<Replica>) -> bool {
        self.replica(library)
            .is_some_and(|current| Arc::ptr_eq(current, replica))
    }

    pub(in crate::hosts) fn can_read(&self, library: Library) -> bool {
        match library {
            Library::Local => true,
            Library::Cloud(_) => self.can_write(library),
            Library::Team(id, team) => self
                .connection(id)
                .filter(|connection| {
                    !matches!(connection.status, Status::SignIn)
                        && !connection.status.requires_upgrade()
                })
                .and_then(|connection| connection.active_team(team))
                .is_some(),
        }
    }

    pub(in crate::hosts) fn can_write(&self, library: Library) -> bool {
        match library {
            Library::Local => true,
            Library::Cloud(id) => self.connection(id).is_some_and(|connection| {
                !matches!(connection.status, Status::Locked | Status::SignIn)
                    && !connection.status.requires_upgrade()
            }),
            Library::Team(id, team) => self
                .connection(id)
                .filter(|connection| !connection.status.requires_upgrade())
                .and_then(|connection| connection.active_team(team))
                .is_some_and(|team| team.vault.role.can_edit()),
        }
    }

    pub(in crate::hosts) fn same_vault(&self, source: Library, destination: Library) -> bool {
        source == destination
            || matches!((source, destination),
                (Library::Team(a, source), Library::Team(b, destination))
                    if source == destination
                        && self.connection(a).zip(self.connection(b)).is_some_and(|(a, b)| {
                            a.settings.server == b.settings.server
                        })
            )
    }

    pub(in crate::hosts) fn move_authorization(
        &self,
        destination: Library,
    ) -> Option<Arc<Mutex<Authorization>>> {
        Some(
            self.connection(destination.connection()?)?
                .authorization
                .clone(),
        )
    }
}

pub(super) struct TeamUpdate {
    pub(super) teams: Vec<Team>,
    pub(super) status: Status,
    pub(super) known_teams: Vec<TeamVault>,
    pub(super) cache_failed: bool,
}

pub(super) struct CachedTeams {
    pub known: Vec<TeamVault>,
    pub replicas: Vec<Team>,
}

pub(super) async fn sync_teams(
    authorization: &mut Authorization,
    store: &Store,
    connection: Uuid,
    personal: &Replica,
    cached: CachedTeams,
    mut status: Status,
    cancel: &CancellationToken,
) -> TeamUpdate {
    let CachedTeams {
        known: mut known_teams,
        replicas: mut teams,
    } = cached;
    let mut cache_failed = false;
    let personal_locked = matches!(status, Status::Locked);
    let online = matches!(
        status,
        Status::Synced
            | Status::Syncing
            | Status::CreationLimit
            | Status::CredentialStorage
            | Status::Locked
    );
    if online && !cancel.is_cancelled() {
        let response = authorization.vault(personal, VaultAction::List).await;
        match response {
            Ok(VaultResult::Teams(vaults)) if !cancel.is_cancelled() => {
                let previous = std::mem::take(&mut teams);
                teams = vaults
                    .iter()
                    .map(|vault| {
                        if let Some(team) = previous.iter().find(|team| team.vault.id == vault.id) {
                            Team {
                                vault: vault.clone(),
                                ..team.clone()
                            }
                        } else {
                            Team::new(vault.clone(), personal)
                        }
                    })
                    .collect();
                if known_teams != vaults {
                    if store
                        .set_cloud_teams(connection, vaults.clone())
                        .await
                        .is_ok()
                    {
                        known_teams = vaults;
                    } else {
                        cache_failed = true;
                    }
                }
            }
            Err(VaultError::Status(error)) => status = error,
            _ => status = Status::Offline,
        }
    }
    for team in teams.iter_mut().filter(|team| !team.vault.archived) {
        if cancel.is_cancelled() {
            break;
        }
        if online
            && matches!(
                status,
                Status::Synced
                    | Status::Syncing
                    | Status::CredentialStorage
                    | Status::Offline
                    | Status::CreationLimit
                    | Status::Locked
            )
        {
            let team_status = authorization
                .sync_replica(&team.replica, team.vault.role.can_edit(), cancel)
                .await;
            if !matches!(team_status, Status::Synced) {
                status = team_status;
            }
        }
        match read_replica(&team.replica).await {
            Ok(view) => team.view = view,
            Err(_) if !status.requires_upgrade() => status = Status::Offline,
            Err(_) => {}
        }
    }
    TeamUpdate {
        teams,
        status: if personal_locked && !status.requires_upgrade() {
            Status::Locked
        } else {
            status
        },
        known_teams,
        cache_failed,
    }
}

impl Hosts {
    pub(in crate::hosts) fn publish_library(&mut self, library: Library, view: ReplicaView) {
        match library {
            Library::Local => self.library_store.local = view.documents,
            Library::Cloud(id) => {
                if let Some(connection) = self.cloud.connection_mut(id) {
                    connection.view = view;
                }
            }
            Library::Team(id, team) => {
                if let Some(team) = self
                    .cloud
                    .connection_mut(id)
                    .and_then(|connection| connection.team_mut(team))
                {
                    team.view = view;
                }
            }
        }
        self.validate_scope();
    }

    pub(super) fn vault_settings(
        &self,
        connection: &CloudAccount,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let disabled = self.pending
            || self.autosave.busy()
            || self.cloud.signing_in()
            || matches!(connection.status, Status::SignIn);
        let controls = &self.cloud.vault_controls;
        div()
            .flex()
            .flex_col()
            .gap_3()
            .pt_4()
            .border_t_1()
            .border_color(BORDER.rgb())
            .child(
                div()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(self.text(tr!("team_vaults"))),
            )
            .children(
                connection
                    .teams
                    .iter()
                    .filter(|team| !team.vault.archived)
                    .map(|team| {
                        let library = Library::Team(connection.id, team.vault.id);
                        let role = match team.vault.role {
                            VaultRole::Owner => self.text(tr!("vault_owner")),
                            VaultRole::Editor => self.text(tr!("vault_editor")),
                            VaultRole::Viewer => self.text(tr!("vault_viewer")),
                        };
                        div()
                            .flex()
                            .flex_col()
                            .gap_3()
                            .p_3()
                            .rounded(px(crate::ui::SECTION_RADIUS))
                            .border_1()
                            .border_color(BORDER.rgb())
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(ui::icon(IconName::Cloud, 16.))
                                    .child(
                                        div()
                                            .flex_1()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .child(team.vault.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(crate::ui::TEXT_SM))
                                            .text_color(MUTED.rgb())
                                            .child(role),
                                    ),
                            )
                            .when(team.vault.role == VaultRole::Owner, |card| {
                                let id = team.vault.id;
                                card.child(
                                    div()
                                        .flex()
                                        .flex_wrap()
                                        .gap_2()
                                        .children(
                                            [
                                                (
                                                    VaultRole::Editor,
                                                    self.text(tr!("vault_invite_editor")),
                                                ),
                                                (
                                                    VaultRole::Viewer,
                                                    self.text(tr!("vault_invite_viewer")),
                                                ),
                                            ]
                                            .into_iter()
                                            .map(
                                                |(role, label)| {
                                                    let id = team.vault.id;
                                                    wrapping_button(
                                                        SharedString::from(format!(
                                                            "invite-{id}-{role:?}"
                                                        )),
                                                        label,
                                                    )
                                                    .outline()
                                                    .disabled(disabled)
                                                    .on_click(cx.listener(
                                                        move |this, _, window, cx| {
                                                            this.vault_action(
                                                                VaultAction::Invite(id, role),
                                                                window,
                                                                cx,
                                                            );
                                                        },
                                                    ))
                                                },
                                            ),
                                        )
                                        .child(
                                            wrapping_button(
                                                SharedString::from(format!("archive-{id}")),
                                                self.text(tr!("vault_archive")),
                                            )
                                            .outline()
                                            .disabled(disabled)
                                            .on_click(
                                                cx.listener(move |hosts, _, window, cx| {
                                                    hosts.confirm_vault_archive(
                                                        id, true, window, cx,
                                                    );
                                                }),
                                            ),
                                        ),
                                )
                            })
                            .when(!team.view.issues.is_empty(), |card| {
                                card.child(
                                    div()
                                        .id(SharedString::from(team.vault.id.to_string()))
                                        .child(self.sync_issues_panel(
                                            library,
                                            &team.view.issues,
                                            cx,
                                        )),
                                )
                            })
                    }),
            )
            .children(self.archived_team_settings(connection, disabled, cx))
            .children(controls.feedback.as_ref().map(|feedback| {
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_size(px(crate::ui::TEXT_SM))
                    .text_color(SUCCESS.rgb())
                    .child(ui::icon(IconName::Check, 14.))
                    .child(feedback.clone())
            }))
            .children(controls.name.as_ref().map(|input| {
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(field(self.text(tr!("vault_name")), input))
                    .child(
                        div().child(
                            wrapping_button("create-vault", self.text(tr!("vault_create")))
                                .outline()
                                .disabled(disabled)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    if let Some(input) = &this.cloud.vault_controls.name {
                                        let name = input.read(cx).value().trim().to_owned();
                                        this.vault_action(VaultAction::Create(name), window, cx);
                                    }
                                })),
                        ),
                    )
            }))
            .children(controls.invitation.as_ref().map(|input| {
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(field(self.text(tr!("vault_invitation_link")), input))
                    .child(
                        div().child(
                            wrapping_button("join-vault", self.text(tr!("vault_join")))
                                .outline()
                                .disabled(disabled)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    if let Some(input) = &this.cloud.vault_controls.invitation {
                                        let link = input.read(cx).value().trim().to_owned();
                                        this.vault_action(VaultAction::Join(link), window, cx);
                                    }
                                })),
                        ),
                    )
            }))
    }

    fn archived_team_settings(
        &self,
        connection: &CloudAccount,
        disabled: bool,
        cx: &Context<Self>,
    ) -> Option<Div> {
        let archived = connection.teams.iter().filter(|team| team.vault.archived);
        archived.clone().next()?;
        Some(
            ui::section(self.text(tr!("vault_archives"))).children(archived.map(|team| {
                let id = team.vault.id;
                let archive = self
                    .cloud
                    .vault_controls
                    .archive
                    .as_ref()
                    .filter(|view| view.team == id);
                div()
                    .id(SharedString::from(format!("archived-vault-{id}")))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .child(team.vault.name.clone()),
                            )
                            .child(
                                wrapping_button(
                                    "view-vault-archive",
                                    self.text(if archive.is_some() {
                                        tr!("vault_hide_archive")
                                    } else {
                                        tr!("vault_view_archive")
                                    }),
                                )
                                .outline()
                                .disabled(disabled)
                                .on_click(cx.listener(
                                    move |hosts, _, window, cx| {
                                        if hosts
                                            .cloud
                                            .vault_controls
                                            .archive
                                            .as_ref()
                                            .is_some_and(|view| view.team == id)
                                        {
                                            hosts.cloud.vault_controls.archive = None;
                                            cx.notify();
                                        } else {
                                            hosts.vault_action(
                                                VaultAction::ViewArchive(id),
                                                window,
                                                cx,
                                            );
                                        }
                                    },
                                )),
                            )
                            .child(
                                wrapping_button(
                                    "restore-vault-archive",
                                    self.text(tr!("vault_restore")),
                                )
                                .outline()
                                .disabled(disabled)
                                .on_click(cx.listener(
                                    move |hosts, _, window, cx| {
                                        hosts.confirm_vault_archive(id, false, window, cx);
                                    },
                                )),
                            ),
                    )
                    .children(archive.map(|view| self.archive_contents(view, cx)))
            })),
        )
    }

    fn archive_contents(&self, archive: &ArchiveView, cx: &Context<Self>) -> Div {
        let id = archive.team;
        div()
            .flex()
            .flex_col()
            .gap_1()
            .when(archive.documents.is_empty(), |body| {
                body.child(
                    div()
                        .text_color(MUTED.rgb())
                        .child(self.text(tr!("vault_archive_empty"))),
                )
            })
            .children(archive.documents.iter().map(|document| {
                let key = document.key();
                let selected = archive.selected == Some(key);
                let name = ui::visible_text(archive_document_name(document), false);
                div()
                    .id(SharedString::from(format!(
                        "archived-record-{:?}-{}",
                        key.kind, key.id
                    )))
                    .child(
                        wrapping_button("archive-record-details", name)
                            .ghost()
                            .when(selected, |button| button.secondary())
                            .on_click(cx.listener(move |hosts, _, _, cx| {
                                if let Some(archive) = &mut hosts.cloud.vault_controls.archive
                                    && archive.team == id
                                {
                                    archive.selected =
                                        (archive.selected != Some(key)).then_some(key);
                                    archive.scroll = gpui::ScrollHandle::new();
                                    cx.notify();
                                }
                            })),
                    )
                    .when(selected, |row| {
                        row.children(serde_json::to_string_pretty(document).ok().map(|details| {
                            ui::vertical_scroll(div().id("archive-record-body"), &archive.scroll)
                                .max_h(px(208.))
                                .p_3()
                                .bg(ui::CONTROL.rgb())
                                .rounded(px(ui::CONTROL_RADIUS))
                                .text_size(px(ui::TEXT_SM))
                                .font_family(cx.theme().mono_font_family.clone())
                                .child(ui::visible_text(&details, true))
                        }))
                    })
            }))
    }

    fn confirm_vault_archive(
        &self,
        id: Uuid,
        archived: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(team) = self
            .cloud
            .selected()
            .and_then(|connection| connection.team(id))
        else {
            return;
        };
        if team.vault.role != VaultRole::Owner || team.vault.archived == archived {
            return;
        }
        let name = team.vault.name.as_str();
        let (label, description) = if archived {
            (
                self.text(tr!("vault_archive")),
                self.text(tr!("vault_archive_confirm", name = name)),
            )
        } else {
            (
                self.text(tr!("vault_restore")),
                self.text(tr!("vault_restore_confirm", name = name)),
            )
        };
        use crate::ui::confirmation_dialog::{Confirmation, confirm_action};
        confirm_action(
            window,
            cx,
            self.messages.clone(),
            Confirmation {
                title: label.clone(),
                description,
                action_id: "confirm-vault-archive",
                action_label: label,
                enabled: true,
                destructive: archived,
            },
            move |hosts, window, cx| {
                hosts.vault_action(VaultAction::SetArchive(id, archived), window, cx)
            },
        );
    }

    fn vault_action(&mut self, action: VaultAction, window: &mut Window, cx: &mut Context<Self>) {
        if self.pending || self.autosave.busy() || self.cloud.signing_in() {
            return;
        }
        let Some(connection) = self.cloud.selected() else {
            return;
        };
        let id = connection.id;
        let personal = connection.replica.clone();
        let authorization = connection.authorization.clone();
        let joining = matches!(&action, VaultAction::Join(_));
        let archive_change = match &action {
            VaultAction::SetArchive(_, archived) => Some(*archived),
            _ => None,
        };
        let store = self.library_store.database.clone();
        let refresh = !matches!(&action, VaultAction::ViewArchive(_));
        let input = match &action {
            VaultAction::Create(_) => self.cloud.vault_controls.name.clone(),
            VaultAction::Join(_) => self.cloud.vault_controls.invitation.clone(),
            _ => None,
        };
        self.cloud.cancel_library_sync(Library::Cloud(id));
        self.cloud.vault_controls.feedback = None;
        self.cloud.vault_controls.saving_archive = archive_change.is_some();
        self.pending = true;
        self.error = None;
        cx.notify();
        let work = self.runtime.spawn(async move {
            let mut authorization = authorization.lock().await;
            let result = authorization.vault(&personal, action).await;
            let mut cached_archive = false;
            if archive_change.is_some()
                && let Ok(VaultResult::Team(vault)) = &result
                && let Some(store) = store
            {
                cached_archive = store.save_cloud_team(id, vault.clone()).await.is_ok();
            }
            (result, cached_archive)
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.cloud.vault_controls.saving_archive = false;
                this.pending = false;
                match result {
                    Ok((Ok(VaultResult::Invitation(link)), _)) => {
                        cx.write_to_clipboard(ClipboardItem::new_string(link));
                        this.cloud.vault_controls.feedback =
                            Some(this.text(tr!("vault_invitation_copied")));
                    }
                    Ok((Ok(VaultResult::Team(vault)), cached_archive)) => {
                        if let Some(archived) = archive_change {
                            this.cloud.vault_controls.archive = None;
                            this.cloud.vault_controls.feedback = Some(this.text(if archived {
                                tr!("vault_archived_feedback")
                            } else {
                                tr!("vault_restored_feedback")
                            }));
                        }
                        if let Some(connection) = this.cloud.connection_mut(id) {
                            if cached_archive {
                                connection.settings.upsert_team(vault.clone());
                            }
                            if let Some(team) = connection.team_mut(vault.id) {
                                team.vault = vault;
                            } else {
                                connection.teams.push(Team::new(vault, &connection.replica));
                            }
                        }
                        if archive_change.is_some() && !cached_archive {
                            this.error = Some(this.text(tr!("sync_settings_failed")));
                        }
                        this.validate_scope();
                        if let Some(input) = input {
                            input.update(cx, |input, cx| input.set_value("", window, cx));
                        }
                    }
                    Ok((Ok(VaultResult::Archive(team, mut documents)), _)) => {
                        documents.sort_by_cached_key(|document| {
                            archive_document_name(document).to_lowercase()
                        });
                        this.cloud.vault_controls.archive = Some(ArchiveView {
                            team,
                            documents,
                            selected: None,
                            scroll: gpui::ScrollHandle::new(),
                        });
                    }
                    Ok((Err(VaultError::Request(error)), _)) => {
                        this.error = Some(match error {
                            alumnus_client_core::sync_api::Error::InvalidInvitation => {
                                this.text(tr!("vault_link_invalid"))
                            }
                            _ => match error.code() {
                                Some(alumnus_sync_protocol::ErrorCode::Forbidden) => {
                                    this.text(tr!("vault_forbidden"))
                                }
                                Some(alumnus_sync_protocol::ErrorCode::InvalidInvitation) => {
                                    this.text(tr!("vault_link_invalid"))
                                }
                                Some(alumnus_sync_protocol::ErrorCode::VaultLimit) => {
                                    this.text(tr!("vault_limit_reached"))
                                }
                                Some(alumnus_sync_protocol::ErrorCode::InvalidRequest)
                                    if joining =>
                                {
                                    this.text(tr!("vault_link_invalid"))
                                }
                                Some(alumnus_sync_protocol::ErrorCode::InvalidRequest) => {
                                    this.text(tr!("vault_name_invalid"))
                                }
                                _ => this.text(tr!("vault_request_failed")),
                            },
                        });
                    }
                    Ok((Err(VaultError::Status(status)), _)) => {
                        if let Some(connection) = this.cloud.connection_mut(id) {
                            connection.status = status;
                        }
                        this.error = Some(this.text(tr!("vault_request_failed")));
                    }
                    _ => this.error = Some(this.text(tr!("vault_request_failed"))),
                }
                this.finish_library_write(refresh, cx);
            });
        })
        .detach();
    }
}

fn archive_document_name(document: &Document) -> &str {
    match document {
        Document::Snippet { .. } => crate::hosts::snippets::snippet_name(document),
        Document::Profile { name, .. }
        | Document::Group { name, .. }
        | Document::SnippetPackage { name, .. }
        | Document::ForwardingRule { name, .. } => name,
        _ => "",
    }
}
