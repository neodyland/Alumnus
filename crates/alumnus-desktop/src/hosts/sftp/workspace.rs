use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::hosts) enum Side {
    Left,
    Right,
}

impl Side {
    pub(super) const ALL: [Self; 2] = [Self::Left, Self::Right];

    pub(super) fn other(self) -> Self {
        match self {
            Self::Left => Self::Right,
            Self::Right => Self::Left,
        }
    }
}

#[derive(Default)]
pub(in crate::hosts) struct SftpWorkspace {
    pub(super) panes: [Pane; 2],
    pub(super) transfer: Option<Entity<TransferBar>>,
    pub(super) active: Option<Side>,
    exit_check: Option<gpui::Task<()>>,
}

#[derive(Default)]
pub(in crate::hosts) struct Pane {
    pub(super) local: Option<Files>,
    pub(super) connection: Option<Connection>,
    pub(in crate::hosts) picker: Option<Picker>,
    checking_copies: Option<gpui::Task<()>>,
}

pub(super) struct Files {
    pub(super) view: Entity<FilePane>,
    pub(super) _events: Subscription,
}

pub(super) struct Connection {
    pub(super) session: Entity<Session>,
    pub(super) profile: (Library, EntityKey),
    pub(super) name: String,
    pub(super) endpoint: (String, u16),
    pub(super) files: Option<Files>,
    pub(super) transport: Option<(Arc<Remote>, String)>,
    pub(super) _observe: Subscription,
    pub(super) _events: Subscription,
}

#[derive(Clone, Copy)]
pub(in crate::hosts) enum Destination {
    Local,
    Host(Library, EntityKey),
    Disconnect,
}

impl Index<Side> for SftpWorkspace {
    type Output = Pane;

    fn index(&self, side: Side) -> &Pane {
        &self.panes[side as usize]
    }
}

impl IndexMut<Side> for SftpWorkspace {
    fn index_mut(&mut self, side: Side) -> &mut Pane {
        &mut self.panes[side as usize]
    }
}

impl Pane {
    pub(super) fn session(&self) -> Option<&Entity<Session>> {
        self.connection
            .as_ref()
            .map(|connection| &connection.session)
    }

    pub(super) fn files(&self) -> Option<&Files> {
        match &self.connection {
            Some(connection) => connection.files.as_ref(),
            None => self.local.as_ref(),
        }
    }

    pub(super) fn visible_files(&self, cx: &App) -> Option<&Files> {
        if self.picker.is_some()
            || self
                .session()
                .is_some_and(|session| session.read(cx).sftp_remote().is_none())
        {
            return None;
        }
        self.files()
    }

    fn has_modified_copies(&self, cx: &App) -> bool {
        self.files()
            .is_some_and(|files| files.view.read(cx).has_modified_copies())
    }

    fn copy_checks<'a>(&'a self, cx: &'a App) -> impl Iterator<Item = crate::sftp::CopyCheck> + 'a {
        self.files()
            .into_iter()
            .flat_map(|files| files.view.read(cx).copy_checks())
    }

    pub(super) fn uses_cloud(&self, id: Uuid) -> bool {
        self.connection
            .as_ref()
            .is_some_and(|connection| connection.profile.0.connection() == Some(id))
    }
}

impl SftpWorkspace {
    pub(in crate::hosts) fn activate(&self, visible: bool, window: &mut Window, cx: &mut App) {
        let active = self
            .active
            .filter(|side| self[*side].session().is_some())
            .or_else(|| {
                Side::ALL
                    .into_iter()
                    .find(|side| self[*side].session().is_some())
            });
        for side in Side::ALL {
            if let Some(session) = self[side].session() {
                session.update(cx, |session, cx| {
                    session.activate(
                        visible && active == Some(side) && self[side].picker.is_none(),
                        window,
                        cx,
                    );
                });
            }
        }
    }

    pub(in crate::hosts) fn cloud_has_open_copies(&self, id: Uuid, cx: &App) -> bool {
        self.panes
            .iter()
            .any(|pane| pane.uses_cloud(id) && pane.copy_checks(cx).next().is_some())
    }

    pub(in crate::hosts) fn transfer_active(&self, cx: &App) -> bool {
        self.transfer
            .as_ref()
            .is_some_and(|bar| bar.read(cx).is_active())
    }

    pub(super) fn can_change(&self, side: Side, cx: &App) -> bool {
        !self.transfer_active(cx)
            && self.exit_check.is_none()
            && self[side].checking_copies.is_none()
            && self[side]
                .files()
                .is_none_or(|files| files.view.read(cx).can_disconnect(cx))
    }
}

impl Hosts {
    pub(in crate::hosts) fn open_sftp(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.switch_workspace(Workspace::Sftp, window, cx);
    }

    pub(in crate::hosts) fn initialize_sftp(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.sftp.transfer.is_none() {
            self.sftp.transfer = Some(cx.new(|_| TransferBar::new(self.messages.clone())));
            self.prepare_sftp_local(Side::Left, window, cx);
            cx.notify();
        }
    }

    pub(super) fn prepare_sftp_local(
        &mut self,
        side: Side,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.sftp[side].local.is_some() {
            return;
        }
        let name = self.text(tr!("sftp_local"));
        self.sftp[side].local =
            self.create_sftp_files(side, name, FilePane::local_start(), None, window, cx);
    }

    pub(super) fn create_sftp_files(
        &self,
        side: Side,
        name: String,
        location: Location,
        badge: Option<PlatformBadge>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Files> {
        let transfer = self.sftp.transfer.clone()?;
        let view = cx.new(|cx| {
            FilePane::new(
                crate::sftp::FilePaneOptions {
                    name,
                    location,
                    platform: badge,
                },
                self.runtime.clone(),
                self.messages.clone(),
                transfer,
                window,
                cx,
            )
        });
        let events = cx.subscribe_in(
            &view,
            window,
            move |hosts, _, event: &PaneEvent, window, cx| match event {
                PaneEvent::CloseConnection => {
                    hosts.choose_sftp_destination(side, Destination::Disconnect, window, cx)
                }
                PaneEvent::ChangeHost => hosts.pick_sftp_host(side, window, cx),
            },
        );
        Some(Files {
            view,
            _events: events,
        })
    }

    pub(super) fn pick_sftp_host(
        &mut self,
        side: Side,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.sftp.can_change(side, cx) {
            return;
        }
        self.sftp[side].picker =
            Some(self.new_connection_picker(PickerTarget::Sftp(side), window, cx));
        self.update_sftp_peers(cx);
        cx.notify();
    }

    pub(in crate::hosts) fn choose_sftp_destination(
        &mut self,
        side: Side,
        destination: Destination,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.sftp.can_change(side, cx) {
            return;
        }
        if let Destination::Host(library, key) = destination
            && self.sftp[side]
                .connection
                .as_ref()
                .is_some_and(|connection| {
                    connection.profile == (library, key)
                        && connection.session.read(cx).sftp_remote().is_some()
                })
        {
            self.close_sftp_picker(side, window, cx);
            return;
        }
        let checks: Vec<_> = self.sftp[side].copy_checks(cx).collect();
        if checks.is_empty() || self.sftp[side].has_modified_copies(cx) {
            self.finish_destination_choice(side, destination, !checks.is_empty(), window, cx);
            return;
        }
        let files = self.sftp[side].files().map(|files| files.view.downgrade());
        self.sftp[side].checking_copies =
            Some(
                self.review_sftp_copies(checks, window, cx, move |hosts, dirty, window, cx| {
                    hosts.sftp[side].checking_copies = None;
                    if files == hosts.sftp[side].files().map(|files| files.view.downgrade()) {
                        let dirty = dirty || hosts.sftp[side].has_modified_copies(cx);
                        hosts.finish_destination_choice(side, destination, dirty, window, cx);
                    }
                    cx.notify();
                }),
            );
        cx.notify();
    }

    fn finish_destination_choice(
        &mut self,
        side: Side,
        destination: Destination,
        dirty: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if dirty {
            let label = match destination {
                Destination::Local => self.text(tr!("sftp_use_local")),
                Destination::Host(..) => self.text(tr!("sftp_change_host")),
                Destination::Disconnect => self.text(tr!("sftp_disconnect")),
            };
            confirm_action(
                window,
                cx,
                self.messages.clone(),
                Confirmation {
                    title: label.clone(),
                    description: self.text(tr!("sftp_disconnect_copies")),
                    action_id: "sftp-confirm-destination",
                    destructive: true,
                    action_label: label,
                    enabled: true,
                },
                move |hosts, window, cx| hosts.set_sftp_destination(side, destination, window, cx),
            );
        } else {
            self.set_sftp_destination(side, destination, window, cx);
        }
    }

    pub(super) fn set_sftp_destination(
        &mut self,
        side: Side,
        destination: Destination,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.sftp.can_change(side, cx) {
            return;
        }
        match destination {
            Destination::Host(library, key) => self.connect_sftp(side, library, key, window, cx),
            Destination::Local | Destination::Disconnect => {
                self.disconnect_sftp(side, cx);
                if matches!(destination, Destination::Local) {
                    self.prepare_sftp_local(side, window, cx);
                }
                self.close_sftp_picker(side, window, cx);
            }
        }
    }

    pub(super) fn connect_sftp(
        &mut self,
        side: Side,
        library: Library,
        key: EntityKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(document) = self
            .library_documents(library)
            .iter()
            .find(|record| record.key() == key)
            .cloned()
        else {
            return;
        };
        let Document::Profile {
            name, host, port, ..
        } = &document
        else {
            return;
        };
        let defaults = self.profile_group_defaults(library, &document);
        let endpoint = (host.clone(), group_settings::profile_port(*port, &defaults));
        let name = if name.is_empty() {
            host.clone()
        } else {
            name.clone()
        };
        let Some(session) = self.create_sftp_session(library, &document, window, cx) else {
            return;
        };
        self.disconnect_sftp(side, cx);
        let observe = cx.observe_in(&session, window, move |hosts, session, window, cx| {
            hosts.update_sftp(side, &session, window, cx);
        });
        let events = cx.subscribe_in(
            &session,
            window,
            move |hosts, session, event, window, cx| {
                if hosts.sftp[side].session() != Some(session) {
                    return;
                }
                match event {
                    SessionEvent::Close => {
                        hosts.choose_sftp_destination(side, Destination::Disconnect, window, cx)
                    }
                    SessionEvent::AddKey => {
                        hosts.open_keychain_new_key(window, cx);
                    }
                    SessionEvent::EditHost => {
                        let profile = hosts
                            .library_documents(library)
                            .iter()
                            .find(|record| record.key() == key)
                            .cloned();
                        hosts.switch_workspace_then(
                            Workspace::Hosts,
                            window,
                            cx,
                            move |hosts, window, cx| {
                                if let Some(profile) = profile {
                                    hosts.edit_record_card(library, &profile, window, cx);
                                }
                            },
                        );
                    }
                    _ => {}
                }
            },
        );
        self.sftp[side].connection = Some(Connection {
            session,
            profile: (library, key),
            name,
            endpoint,
            files: None,
            transport: None,
            _observe: observe,
            _events: events,
        });
        self.sftp.active = Some(side);
        self.close_sftp_picker(side, window, cx);
    }

    pub(in crate::hosts) fn close_sftp_picker(
        &mut self,
        side: Side,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sftp[side].picker = None;
        self.update_sftp_peers(cx);
        let visible = self.shell.workspace == Workspace::Sftp && self.active_tab().is_none();
        self.sftp.activate(visible, window, cx);
        cx.notify();
    }

    pub(super) fn update_sftp(
        &mut self,
        side: Side,
        session: &Entity<Session>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(connection) = self.sftp[side]
            .connection
            .as_mut()
            .filter(|connection| &connection.session == session)
        else {
            return;
        };
        let Some((remote, fingerprint)) = session.read(cx).sftp_remote().cloned() else {
            self.update_sftp_peers(cx);
            cx.notify();
            return;
        };
        let badge = self
            .library_store
            .database
            .as_ref()
            .and_then(|store| store.remote_platform(&connection.endpoint.0, connection.endpoint.1))
            .map(PlatformBadge::from);
        let previous = connection
            .transport
            .replace((remote.clone(), fingerprint.clone()));
        match (&connection.files, previous) {
            (Some(files), Some((old, _))) if Arc::ptr_eq(&old, &remote) => {
                files
                    .view
                    .update(cx, |pane, cx| pane.set_platform(badge, cx));
            }
            (Some(files), Some((_, old_fingerprint))) => {
                files.view.update(cx, |pane, cx| {
                    pane.reconnect(remote, fingerprint == old_fingerprint, window, cx)
                });
            }
            _ => {
                let name = connection.name.clone();
                let files = self.create_sftp_files(
                    side,
                    name,
                    Location::Remote(remote, ".".into()),
                    badge,
                    window,
                    cx,
                );
                if let Some(connection) = &mut self.sftp[side].connection {
                    connection.files = files;
                }
            }
        }
        self.update_sftp_peers(cx);
        cx.notify();
    }

    pub(super) fn update_sftp_peers(&self, cx: &mut App) {
        for side in Side::ALL {
            let Some(files) = self.sftp[side].files() else {
                continue;
            };
            let opposite = self.sftp[side]
                .visible_files(cx)
                .and_then(|_| self.sftp[side.other()].visible_files(cx))
                .map(|files| files.view.downgrade());
            files
                .view
                .update(cx, |pane, cx| pane.set_opposite(opposite, cx));
        }
    }

    pub(in crate::hosts) fn disconnect_cloud_sftp(&mut self, id: Uuid, cx: &mut Context<Self>) {
        for side in Side::ALL {
            if self.sftp[side].uses_cloud(id) {
                self.disconnect_sftp(side, cx);
            }
        }
        self.update_sftp_peers(cx);
    }

    pub(in crate::hosts) fn sftp_uses_cloud(&self, id: Uuid) -> bool {
        self.sftp.panes.iter().any(|pane| pane.uses_cloud(id))
    }

    fn review_sftp_copies(
        &self,
        checks: Vec<crate::sftp::CopyCheck>,
        window: &Window,
        cx: &mut Context<Self>,
        finish: impl FnOnce(&mut Self, bool, &mut Window, &mut Context<Self>) + 'static,
    ) -> gpui::Task<()> {
        let check = self
            .runtime
            .spawn(crate::sftp::CopyCheck::detects_changes(checks));
        cx.spawn_in(window, async move |hosts, cx| {
            let dirty = check.await.unwrap_or(true);
            let _ = hosts.update_in(cx, |hosts, window, cx| finish(hosts, dirty, window, cx));
        })
    }

    pub(in crate::hosts) fn sftp_ready_to_exit(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let checks: Vec<_> = self
            .sftp
            .panes
            .iter()
            .flat_map(|pane| pane.copy_checks(cx))
            .collect();
        if checks.is_empty() {
            return true;
        }
        if self.sftp.exit_check.is_some()
            || self
                .sftp
                .panes
                .iter()
                .any(|pane| pane.checking_copies.is_some())
        {
            return false;
        }
        if self
            .sftp
            .panes
            .iter()
            .any(|pane| pane.has_modified_copies(cx))
        {
            self.confirm_close_sftp_copies(window, cx);
            return false;
        }
        self.sftp.exit_check =
            Some(
                self.review_sftp_copies(checks, window, cx, |hosts, dirty, window, cx| {
                    hosts.sftp.exit_check = None;
                    if hosts.sftp.transfer_active(cx) {
                        hosts.open_sftp(window, cx);
                    } else if dirty
                        || hosts
                            .sftp
                            .panes
                            .iter()
                            .any(|pane| pane.has_modified_copies(cx))
                    {
                        hosts.confirm_close_sftp_copies(window, cx);
                    } else {
                        hosts.close_sftp_and_exit(window, cx);
                    }
                }),
            );
        false
    }

    pub(in crate::hosts) fn sftp_reset_blocked(&self, cx: &App) -> bool {
        self.sftp.transfer_active(cx)
            || self
                .sftp
                .panes
                .iter()
                .any(|pane| pane.copy_checks(cx).next().is_some())
    }

    fn close_sftp_and_exit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.sftp.transfer_active(cx) {
            self.open_sftp(window, cx);
            return;
        }
        for side in Side::ALL {
            self.disconnect_sftp(side, cx);
        }
        if self.finish_before_close(window, cx) {
            window.remove_window();
        }
    }

    fn confirm_close_sftp_copies(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        confirm_action(
            window,
            cx,
            self.messages.clone(),
            Confirmation {
                title: self.text(tr!("sftp_exit")),
                description: self.text(tr!("sftp_disconnect_copies")),
                action_id: "sftp-confirm-exit",
                destructive: true,
                action_label: self.text(tr!("sftp_exit")),
                enabled: true,
            },
            Self::close_sftp_and_exit,
        );
    }

    pub(super) fn disconnect_sftp(&mut self, side: Side, cx: &mut Context<Self>) {
        self.sftp[side].checking_copies = None;
        if let Some(connection) = self.sftp[side].connection.take() {
            connection
                .session
                .update(cx, |session, cx| session.disconnect(cx));
        }
    }

    pub(super) fn sftp_pane(&self, side: Side, cx: &Context<Self>) -> AnyElement {
        let pane = &self.sftp[side];
        if let Some(picker) = &pane.picker {
            return self
                .connection_picker_view(PickerTarget::Sftp(side), picker, cx)
                .into_any_element();
        }
        if let Some(files) = pane.visible_files(cx) {
            return files.view.clone().into_any_element();
        }
        if let Some(connection) = &pane.connection {
            if !connection.session.read(cx).sftp_disconnected() || connection.files.is_none() {
                return connection.session.clone().into_any_element();
            }
            return div()
                .flex()
                .size_full()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap_3()
                        .child(self.text(tr!("sftp_connection_closed")))
                        .child(
                            div()
                                .flex()
                                .gap_2()
                                .child(
                                    Button::new("sftp-close-disconnected")
                                        .ghost()
                                        .label(self.text(tr!("sftp_disconnect")))
                                        .on_click(cx.listener(move |hosts, _, window, cx| {
                                            hosts.choose_sftp_destination(
                                                side,
                                                Destination::Disconnect,
                                                window,
                                                cx,
                                            );
                                        })),
                                )
                                .child(
                                    Button::new("sftp-reconnect")
                                        .primary()
                                        .label(self.text(tr!("sftp_reconnect")))
                                        .disabled(!self.sftp.can_change(side, cx))
                                        .on_click(cx.listener(move |hosts, _, window, cx| {
                                            hosts.sftp.active = Some(side);
                                            hosts.sftp.activate(true, window, cx);
                                            if let Some(session) = hosts.sftp[side].session() {
                                                session.update(cx, |session, cx| {
                                                    session.retry_sftp(window, cx)
                                                });
                                            }
                                        })),
                                ),
                        ),
                )
                .into_any_element();
        }
        div()
            .flex()
            .size_full()
            .items_center()
            .justify_center()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_3()
                    .child(ui::record_icon(
                        IconName::Server,
                        ui::RECORD_ICON_SIZE,
                        ui::ICON_ACCENT_BG,
                    ))
                    .child(
                        Button::new("sftp-select-host")
                            .primary()
                            .label(self.text(tr!("sftp_select_host")))
                            .on_click(cx.listener(move |hosts, _, window, cx| {
                                hosts.pick_sftp_host(side, window, cx)
                            })),
                    ),
            )
            .into_any_element()
    }

    pub(in crate::hosts) fn sftp_workspace(&self, cx: &Context<Self>) -> Div {
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .children(Side::ALL.map(|side| {
                        div()
                            .id(("sftp-pane", side as usize))
                            .flex()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .child(self.sftp_pane(side, cx))
                    })),
            )
            .children(self.sftp.transfer.clone())
    }
}
