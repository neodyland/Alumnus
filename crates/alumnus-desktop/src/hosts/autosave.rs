use std::{collections::VecDeque, sync::Arc};

use alumnus_client_core::{
    credentials::{MoveFailure, ProfilePortMove},
    private_vault::{Identity, IdentityLinkEdit},
    replica,
    ssh::proxy::ProxyLogin,
    store::StoreError,
};
use gpui::{AnyWindowHandle, Context, Task, Window};

use super::{
    Document, Editor, Hosts, Library, Mutation, Replica, Store, Uuid, cloud_panel,
    membership_move::MembershipMove,
};
use crate::{
    device_data::{DataReset, ResetOnExit},
    keychain::{MovingIdentityLink, RelinkedIdentity},
    tr,
    ui::debounce_save,
};

#[derive(Default)]
pub(super) struct Autosave {
    timer: Option<Task<()>>,
    queue: VecDeque<SaveRequest>,
    running: Option<SaveRequest>,
    close_after: Option<AnyWindowHandle>,
    reset: Option<DataReset>,
    sync_needed: bool,
}

impl Autosave {
    pub(super) fn busy(&self) -> bool {
        self.running.is_some() || !self.queue.is_empty()
    }

    pub(super) fn discard_draft(&mut self, draft: Uuid) {
        self.timer = None;
        self.queue.retain(|save| save.draft != draft);
    }

    fn active_document(&self, editor: &Editor) -> Option<&Document> {
        self.running
            .as_ref()
            .filter(|save| save.draft == editor.draft)
            .map(|save| &save.document)
    }

    pub(super) fn saving(&self, editor: &Editor, can_save: bool) -> bool {
        self.active_document(editor).is_some()
            || (can_save
                && (self.timer.is_some()
                    || self.queue.iter().any(|save| save.draft == editor.draft)))
    }

    pub(super) fn saving_draft(&self, draft: Uuid) -> bool {
        self.running
            .as_ref()
            .is_some_and(|save| save.draft == draft)
            || self.queue.iter().any(|save| save.draft == draft)
    }
}

#[derive(Clone)]
enum SaveTarget {
    Local(Store),
    Cloud(Library, Arc<Replica>),
}

impl SaveTarget {
    fn same_library(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Local(_), Self::Local(_)) => true,
            (Self::Cloud(_, a), Self::Cloud(_, b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
}

#[derive(Clone)]
struct SaveRequest {
    draft: Uuid,
    target: SaveTarget,
    original: Option<Document>,
    document: Document,
    kind: SaveKind,
    personal_credentials_edited: bool,
}

#[derive(Clone, Copy)]
enum SaveKind {
    Editor,
    Forwarding,
    Membership { undo: bool },
}

enum SaveView {
    Local(Vec<Document>),
    Cloud(cloud_panel::ReplicaView),
}

struct SaveOutcome {
    view: SaveView,
    cleaned: bool,
    identity_links: Vec<(IdentityLinkEdit, Identity)>,
}

enum Failure {
    MissingGroup,
    MissingPackage,
    Conflict,
    Credentials(MoveFailure),
    Write,
}

impl SaveRequest {
    async fn write(&self, links: &[IdentityLinkEdit]) -> Result<(), Failure> {
        match &self.target {
            SaveTarget::Local(store) => {
                let result = match (self.kind, self.original.as_ref()) {
                    (SaveKind::Membership { .. } | SaveKind::Forwarding, Some(original)) => {
                        store
                            .save_local_with_links(&self.document, Some(original), links)
                            .await
                    }
                    _ => store.save_local(&self.document).await,
                };
                result.map_err(|error| match error {
                    StoreError::MissingGroup => Failure::MissingGroup,
                    StoreError::MissingPackage => Failure::MissingPackage,
                    StoreError::HostsChanged => Failure::Conflict,
                    _ => Failure::Write,
                })
            }
            SaveTarget::Cloud(_, replica) => {
                let result = match (self.kind, self.original.clone()) {
                    (SaveKind::Membership { .. }, Some(original)) => {
                        replica
                            .edit_membership_with_links(self.document.clone(), original, links)
                            .await
                    }
                    (_, original) => {
                        replica
                            .edit_from(Mutation::put(self.document.clone()), original)
                            .await
                    }
                };
                result.map_err(|error| match error {
                    replica::Error::MissingGroup => Failure::MissingGroup,
                    replica::Error::MissingPackage => Failure::MissingPackage,
                    replica::Error::Conflict => Failure::Conflict,
                    _ => Failure::Write,
                })
            }
        }
    }

    async fn view(&self) -> Result<SaveView, Failure> {
        match &self.target {
            SaveTarget::Local(store) => store
                .local_documents()
                .await
                .map(SaveView::Local)
                .map_err(|_| Failure::Write),
            SaveTarget::Cloud(_, replica) => cloud_panel::read_replica(replica)
                .await
                .map(SaveView::Cloud)
                .map_err(|_| Failure::Write),
        }
    }
}

impl Hosts {
    pub(super) fn finish_library_write(&mut self, sync: bool, cx: &mut Context<Self>) {
        self.autosave.sync_needed |= sync;
        self.start_autosave(cx);
        if !self.autosave.busy() && std::mem::take(&mut self.autosave.sync_needed) {
            self.sync_now(cx);
        }
        self.finish_deferred_close(cx);
        cx.notify();
    }

    pub(super) fn schedule_editor_save(&mut self, cx: &mut Context<Self>) {
        let credentials_dirty = self.credentials_dirty(cx);
        let Some(editor) = &mut self.editor else {
            return;
        };
        if credentials_dirty && let Some(profile) = &mut editor.profile {
            profile.credentials.clear_identity_suggestion();
        }
        editor.save_error = None;
        self.error = None;
        self.autosave.timer = None;
        self.autosave
            .queue
            .retain(|save| save.draft != editor.draft);
        let base = self
            .autosave
            .active_document(editor)
            .or(editor.original.as_ref());
        if let Ok(document) = editor.document(cx)
            && ((credentials_dirty && !editor.has_invalid_personal_username())
                || (self.cloud.can_write(editor.library) && base != Some(&document)))
        {
            self.autosave.timer = Some(debounce_save(cx, Self::flush_editor));
        }
        cx.notify();
    }

    pub(super) fn flush_editor(&mut self, cx: &mut Context<Self>) {
        if self.moving_storage {
            return;
        }
        self.autosave.timer = None;
        if self.delete.is_none() {
            self.flush_profile_credentials(cx);
        }
        let Some(editor) = &self.editor else {
            return;
        };
        if self.delete.is_some() {
            return;
        }
        let Ok(document) = editor.document(cx) else {
            return;
        };
        self.queue_library_save(
            editor.library,
            editor.draft,
            editor.original.clone(),
            document,
            cx,
        );
    }

    pub(super) fn queue_library_save(
        &mut self,
        library: Library,
        draft: Uuid,
        original: Option<Document>,
        document: Document,
        cx: &mut Context<Self>,
    ) {
        self.queue_save(library, draft, original, document, SaveKind::Editor, cx);
    }

    pub(super) fn queue_forwarding_save(
        &mut self,
        library: Library,
        draft: Uuid,
        original: Option<Document>,
        document: Document,
        cx: &mut Context<Self>,
    ) {
        self.queue_save(library, draft, original, document, SaveKind::Forwarding, cx);
    }

    pub(super) fn queue_membership_save(
        &mut self,
        library: Library,
        original: Document,
        document: Document,
        undo: bool,
        cx: &mut Context<Self>,
    ) {
        self.queue_save(
            library,
            Uuid::new_v4(),
            Some(original),
            document,
            SaveKind::Membership { undo },
            cx,
        );
    }

    fn queue_save(
        &mut self,
        library: Library,
        draft: Uuid,
        original: Option<Document>,
        document: Document,
        kind: SaveKind,
        cx: &mut Context<Self>,
    ) {
        let target = match library {
            Library::Local => self.library_store.database.clone().map(SaveTarget::Local),
            library if self.cloud.can_write(library) => self
                .cloud
                .replica(library)
                .cloned()
                .map(|replica| SaveTarget::Cloud(library, replica)),
            _ => None,
        };
        let Some(target) = target else {
            return;
        };
        self.autosave.queue.retain(|save| save.draft != draft);
        let base = self
            .autosave
            .running
            .as_ref()
            .filter(|save| save.draft == draft)
            .map(|save| &save.document)
            .or(original.as_ref());
        if base != Some(&document) {
            let personal_credentials_edited = matches!(kind, SaveKind::Editor)
                && matches!(library, Library::Team(..))
                && self
                    .editor
                    .as_ref()
                    .is_some_and(|editor| editor.draft == draft)
                && self
                    .effective_profile_target(library, &document)
                    .and_then(|(id, target)| self.association(library, id, &target))
                    .is_some_and(|id| self.credentials_for_move(&id, false, cx).is_some());
            self.autosave.queue.push_back(SaveRequest {
                draft,
                target,
                original,
                document,
                kind,
                personal_credentials_edited,
            });
        }
        self.start_autosave(cx);
        cx.notify();
    }

    fn profile_port_move(
        &self,
        request: &SaveRequest,
        cx: &Context<Self>,
    ) -> Option<(Library, ProfilePortMove)> {
        let library = match request.target {
            SaveTarget::Local(_) => Library::Local,
            SaveTarget::Cloud(library, _) => library,
        };
        let team = matches!(library, Library::Team(..));
        match request.kind {
            SaveKind::Membership { .. } => {}
            SaveKind::Editor if team && !request.personal_credentials_edited => {}
            _ => return None,
        }
        let (id, source) = self.effective_profile_target(library, request.original.as_ref()?)?;
        let (_, destination) = self.effective_profile_target(library, &request.document)?;
        let scope = self.credential_scope(library)?;
        let linked_username = if team && matches!(request.kind, SaveKind::Membership { .. }) {
            let association = self.association(library, id, &source)?;
            self.keychain
                .read(cx)
                .linked_username(&association)
                .map(str::to_owned)
        } else {
            None
        };
        let movement = ProfilePortMove::new(
            &scope,
            id,
            source,
            &destination,
            library.connection(),
            team,
            linked_username,
        )?;
        Some((library, movement))
    }

    fn membership_identity_links(
        &self,
        library: Library,
        movement: &ProfilePortMove,
        document: &Document,
        cx: &Context<Self>,
    ) -> Result<Vec<RelinkedIdentity>, Failure> {
        let keychain = self.keychain.read(cx);
        if keychain.has_identity_link(&movement.from) && keychain.has_identity_link(&movement.to) {
            return Err(Failure::Conflict);
        }
        let (links, detached) = keychain.plan_identity_relinks(
            &[MovingIdentityLink {
                from: movement.from.clone(),
                to: Some(movement.to.clone()),
                label: self.document_summary(document),
                requires_pin: false,
            }],
            &[],
            library.connection(),
        );
        if !detached.is_empty() {
            return Err(Failure::Conflict);
        }
        Ok(links)
    }

    pub(super) fn start_autosave(&mut self, cx: &mut Context<Self>) {
        if self.pending || self.autosave.running.is_some() {
            return;
        }
        let Some(request) = self.autosave.queue.pop_front() else {
            return;
        };
        if let SaveTarget::Cloud(library, replica) = &request.target {
            if !self.cloud.can_write(*library) || !self.cloud.is_current(*library, replica) {
                self.start_autosave(cx);
                return;
            }
            self.cloud.cancel_library_sync(*library);
            self.autosave.sync_needed = true;
        }
        if let Some(editor) = &mut self.editor
            && editor.draft == request.draft
        {
            editor.save_error = None;
        }
        let write = request.clone();
        let old_telnet = (|| {
            let library = match write.target {
                SaveTarget::Local(_) => Library::Local,
                SaveTarget::Cloud(library, _) => library,
            };
            let scope = self.credential_scope(library)?;
            let old = crate::credentials::telnet_profile_id(&scope, write.original.as_ref()?)?;
            (crate::credentials::telnet_profile_id(&scope, &write.document).as_ref() != Some(&old))
                .then(|| {
                    (
                        self.keychain.read(cx).login_vault(library.connection()),
                        old,
                    )
                })
        })();
        let old_proxy = (|| {
            let previous = write
                .original
                .as_ref()?
                .proxy()
                .filter(|proxy| proxy.requires_authentication)?;
            let library = match write.target {
                SaveTarget::Local(_) => Library::Local,
                SaveTarget::Cloud(library, _) => library,
            };
            let id = write.document.key().id;
            let scope = self.credential_scope(library)?;
            let old = ProxyLogin::lookup_id(&scope, id, previous);
            if let Some(proxy) = write
                .document
                .proxy()
                .filter(|proxy| proxy.requires_authentication)
                && ProxyLogin::lookup_id(&scope, id, proxy) == old
            {
                return None;
            }
            Some(old)
        })();
        let port_change = self.profile_port_move(&write, cx);
        let links = match &port_change {
            Some((library, movement)) if matches!(write.kind, SaveKind::Membership { .. }) => {
                self.membership_identity_links(*library, movement, &write.document, cx)
            }
            _ => Ok(Vec::new()),
        };
        let pending_credentials = port_change
            .as_ref()
            .and_then(|(_, movement)| self.credential_writes.latest(&movement.from));
        let store = self.library_store.database.clone();
        let key = write.document.key();
        let work = self.runtime.spawn(async move {
            let mut cleaned = true;
            let mut identity_links = Vec::new();
            let edits = links?;
            match port_change {
                Some((_, movement)) if matches!(write.kind, SaveKind::Editor) => {
                    let store = store.ok_or(Failure::Write)?;
                    let (result, removed) = movement
                        .transfer_username(&store, pending_credentials, write.write(&[]))
                        .await
                        .map_err(Failure::Credentials)?;
                    result?;
                    cleaned = removed;
                }
                Some((_, movement)) => {
                    let store = store.ok_or(Failure::Write)?;
                    let fingerprint = store
                        .saved_host_key(&movement.source.host, movement.source.port)
                        .await
                        .map_err(|_| Failure::Write)?
                        .map(|key| key.fingerprint);
                    let mut links = Vec::with_capacity(edits.len());
                    let mut identities = Vec::with_capacity(edits.len());
                    for mut edit in edits {
                        for link in &mut edit.identity.links {
                            if link.association == movement.to && link.fingerprint.is_none() {
                                link.fingerprint =
                                    Some(fingerprint.clone().ok_or(Failure::Credentials(
                                        MoveFailure::UnverifiedSource,
                                    ))?);
                            }
                        }
                        links.push(
                            edit.vault
                                .prepare_identity_link_edit(edit.previous, edit.identity.clone())
                                .await
                                .map_err(|_| Failure::Credentials(MoveFailure::Credentials))?,
                        );
                        identities.push(edit.identity);
                    }
                    let (result, removed) = movement
                        .transfer(&store, fingerprint, write.write(&links))
                        .await
                        .map_err(Failure::Credentials)?;
                    result?;
                    cleaned = removed;
                    identity_links = links.into_iter().zip(identities).collect();
                }
                None => write.write(&[]).await?,
            }
            let view = write.view().await?;
            let accepted = match &view {
                SaveView::Local(_) => true,
                SaveView::Cloud(view) => !view.issues.iter().any(|issue| issue.local.key() == key),
            };
            if accepted && let Some(old) = old_proxy {
                cleaned &=
                    tokio::task::spawn_blocking(move || ProxyLogin::save(&old, None).is_ok())
                        .await
                        .unwrap_or(false);
            }
            if accepted && let Some((vault, old)) = old_telnet {
                cleaned &= match vault {
                    Some(vault) => vault.forget_telnet_login(&old).await.is_ok(),
                    None => false,
                };
            }
            Ok(SaveOutcome {
                view,
                cleaned,
                identity_links,
            })
        });
        self.autosave.running = Some(request);
        cx.spawn(async move |this, cx| {
            let result = work.await.unwrap_or(Err(Failure::Write));
            let _ = this.update(cx, |this, cx| this.finish_autosave(result, cx));
        })
        .detach();
    }

    fn finish_autosave(&mut self, result: Result<SaveOutcome, Failure>, cx: &mut Context<Self>) {
        let Some(request) = self.autosave.running.take() else {
            return;
        };
        match result {
            Ok(SaveOutcome {
                view,
                cleaned,
                identity_links,
            }) => {
                if !identity_links.is_empty() {
                    self.keychain.update(cx, |keychain, cx| {
                        keychain.apply_identity_relinks(identity_links, cx)
                    });
                }
                if !cleaned {
                    self.error = Some(self.text(tr!("host_credentials_remove_failed")));
                }
                let updated_library = match view {
                    SaveView::Local(records) => {
                        self.publish_library(
                            Library::Local,
                            cloud_panel::ReplicaView::local(records),
                        );
                        Some(Library::Local)
                    }
                    SaveView::Cloud(view) => {
                        if let SaveTarget::Cloud(library, saved_replica) = &request.target
                            && self.cloud.is_current(*library, saved_replica)
                        {
                            let conflicted = view
                                .issues
                                .iter()
                                .any(|issue| issue.local.key() == request.document.key());
                            self.publish_library(*library, view);
                            self.autosave.sync_needed = true;
                            (!conflicted).then_some(*library)
                        } else {
                            None
                        }
                    }
                };
                if let (SaveKind::Membership { undo: false }, Some(library), Some(original)) =
                    (request.kind, updated_library, request.original.as_ref())
                    && let Some(movement) =
                        MembershipMove::between(library, original, &request.document)
                {
                    self.show_membership_move(movement, cx);
                }
                if matches!(request.kind, SaveKind::Forwarding) {
                    if let Some(library) = updated_library {
                        self.finish_forwarding_save(
                            library,
                            request.original.as_ref(),
                            &request.document,
                            cx,
                        );
                    } else {
                        self.forwarding_save_error(request.draft, self.text(tr!("conflicts")));
                    }
                }
                if updated_library.is_none() {
                    self.autosave.close_after = None;
                    if let Some(editor) = &mut self.editor
                        && editor.draft == request.draft
                    {
                        editor.save_error = Some(self.messages.format(&tr!("conflicts")));
                        self.show_details = true;
                    } else if matches!(
                        request.document,
                        Document::Snippet { .. } | Document::SnippetPackage { .. }
                    ) {
                        self.error = Some(self.text(tr!("conflicts")));
                    }
                    self.finish_library_write(false, cx);
                    return;
                }
                for next in &mut self.autosave.queue {
                    if next.document.key() == request.document.key()
                        && next.target.same_library(&request.target)
                        && (next.draft == request.draft || next.original == request.original)
                    {
                        next.original = Some(request.document.clone());
                    }
                }
                if let Some(editor) = &mut self.editor
                    && editor.draft == request.draft
                {
                    editor.original = Some(request.document.clone());
                }
                self.finish_snippet_save(request.draft, request.document);
            }
            Err(failure) => {
                let message = match failure {
                    Failure::MissingGroup => self.text(tr!("group_missing")),
                    Failure::MissingPackage => self.text(tr!("snippet_package_missing")),
                    Failure::Conflict | Failure::Credentials(MoveFailure::Changed) => {
                        self.text(tr!("conflicts"))
                    }
                    Failure::Credentials(MoveFailure::UnverifiedSource) => {
                        self.text(tr!("storage_move_unverified_source"))
                    }
                    Failure::Credentials(_) => self.text(tr!("host_credentials_save_failed")),
                    Failure::Write => self.text(tr!("save_failed")),
                };
                if matches!(request.kind, SaveKind::Forwarding) {
                    self.forwarding_save_error(request.draft, message);
                } else if let Some(editor) = &mut self.editor
                    && editor.draft == request.draft
                {
                    editor.save_error = Some(message);
                    self.show_details = true;
                } else {
                    self.error = Some(message);
                }
                self.autosave.close_after = None;
            }
        }
        self.finish_library_write(false, cx);
    }

    pub(super) fn cancel_deferred_close(&mut self) {
        self.autosave.close_after = None;
        self.autosave.reset = None;
    }

    pub(crate) fn cache_reset_targets(&self) -> Vec<(Uuid, String)> {
        self.cloud
            .libraries()
            .filter_map(|library| match library {
                Library::Cloud(id) => Some((id, library.label(self))),
                _ => None,
            })
            .collect()
    }

    pub(crate) fn confirm_data_reset(
        &self,
        action: DataReset,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (title, description) = match action {
            DataReset::SyncCache(id) => {
                if !self
                    .cloud
                    .libraries()
                    .any(|library| library == Library::Cloud(id))
                {
                    return;
                }
                let name = Library::Cloud(id).label(self);
                (
                    self.text(tr!("reset_sync_cache")),
                    self.text(tr!("confirm_reset_sync_cache", account = name.as_str())),
                )
            }
            DataReset::Device => (
                self.text(tr!("reset_device_data")),
                self.text(tr!("confirm_reset_device_data")),
            ),
        };
        use crate::ui::confirmation_dialog::{Confirmation, confirm_action};
        confirm_action(
            window,
            cx,
            self.messages.clone(),
            Confirmation {
                action_label: title.clone(),
                title,
                description,
                action_id: "confirm-data-reset",
                destructive: true,
                enabled: true,
            },
            move |hosts, window, cx| {
                hosts.autosave.reset = Some(action);
                hosts.resume_close(window, cx);
            },
        );
    }

    fn data_reset_blocked(&self, cx: &Context<Self>) -> bool {
        self.cloud.signing_in()
            || self.incomplete_inspector(cx).is_some()
            || self.keychain.read(cx).incomplete_draft(cx).is_some()
            || self.appearance.read(cx).invalid_terminal_numbers(cx)
            || self.sftp_reset_blocked(cx)
            || matches!(self.autosave.reset, Some(DataReset::SyncCache(id)) if self.library_store.database.is_none() || !self.cloud.libraries().any(|library| library == Library::Cloud(id)))
    }

    fn writes_pending(&self, cx: &Context<Self>) -> bool {
        self.moving_storage
            || self.library_store.saving_stars
            || self.proxy_saving()
            || self.removing_records
            || self.known_hosts.read(cx).writing()
            || self.cloud.saving_default_storage
            || self.cloud.saving_vault_archive()
            || self.autosave.busy()
            || self.credential_writes.busy()
            || self.keychain.read(cx).writes_pending()
            || self.appearance.read(cx).saving()
    }

    pub(super) fn finish_deferred_close(&mut self, cx: &mut Context<Self>) {
        if !self.writes_pending(cx)
            && let Some(window) = self.autosave.close_after.take()
        {
            let hosts = cx.weak_entity();
            cx.defer(move |cx| {
                let _ = window.update(cx, |_, window, cx| {
                    let _ = hosts.update(cx, |hosts, cx| hosts.resume_close(window, cx));
                });
            });
        }
    }

    fn resume_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.finish_before_close(window, cx) {
            window.remove_window();
        }
    }

    pub(super) fn finish_before_close(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.autosave.reset.is_some() && self.data_reset_blocked(cx) {
            self.cancel_deferred_close();
            self.appearance.update(cx, |appearance, cx| {
                appearance.report_data_reset_blocked(cx)
            });
            return false;
        }
        if self.sftp.transfer_active(cx) {
            self.open_sftp(window, cx);
            return false;
        }
        if self.incomplete_inspector(cx).is_some() {
            self.open_new_inspector(window, cx, Self::resume_close);
            return false;
        }
        let incomplete_keychain = self.keychain.read(cx).incomplete_draft(cx);
        if let Some(draft) = incomplete_keychain {
            crate::ui::confirmation_dialog::confirm_discard(
                window,
                cx,
                self.messages.clone(),
                move |hosts, window, cx| {
                    hosts.keychain.update(cx, |keychain, cx| {
                        if keychain.incomplete_draft(cx) == Some(draft) && !keychain.busy() {
                            keychain.dismiss_editor(window, cx);
                        }
                    });
                    hosts.resume_close(window, cx);
                },
            );
            return false;
        }
        if self.appearance.read(cx).invalid_terminal_numbers(cx) {
            crate::ui::confirmation_dialog::confirm_discard(
                window,
                cx,
                self.messages.clone(),
                |hosts, window, cx| {
                    hosts.appearance.update(cx, |appearance, cx| {
                        appearance.discard_invalid_terminal_numbers(window, cx)
                    });
                    hosts.resume_close(window, cx);
                },
            );
            return false;
        }
        if self
            .editor
            .as_ref()
            .is_none_or(|editor| editor.save_error.is_none())
        {
            self.flush_editor(cx);
        }
        self.flush_snippet(cx);
        self.flush_forwarding(cx);
        self.keychain
            .update(cx, |keychain, cx| keychain.flush(window, cx));
        if self.writes_pending(cx) {
            self.autosave.close_after = Some(window.window_handle());
            false
        } else {
            let ready = self.sftp_ready_to_exit(window, cx);
            if ready && let Some(reset) = self.autosave.reset.take() {
                cx.global::<ResetOnExit>().0.set(Some(reset));
            }
            ready
        }
    }
}
