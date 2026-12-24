use super::*;

pub(in crate::hosts) struct Tab {
    pub id: Uuid,
    pub(super) name: String,
    pub(super) title: actions::TabTitle,
    pub pane: TabPane,
    pub(super) width: strip::TabWidth,
    pub(in crate::hosts) terminal_panel: TerminalPanel,
}

pub(in crate::hosts) enum TabPane {
    Protocol(Box<protocol::Choice>),
    Launcher(Launcher),
    SerialSetup {
        setup: Entity<SerialSetup>,
        _status_updates: Subscription,
    },
    Local {
        terminal: Entity<LocalTerminal>,
        _status_updates: Subscription,
    },
    Session {
        session: Entity<Session>,
        profile: Option<RecentHost>,
        _events: Subscription,
        _status_updates: Subscription,
    },
}

impl Tab {
    pub(super) fn label(&self, cx: &App) -> String {
        if let Some(title) = &self.title.custom {
            return title.clone();
        }
        self.default_label(cx)
    }

    pub(in crate::hosts) fn target_label(&self) -> String {
        match &self.title.custom {
            Some(title) => format!("{title} · {}", self.name),
            None => self.name.clone(),
        }
    }

    pub(super) fn matches_query(&self, label: &str, query: &str, cx: &App) -> bool {
        let matches = |value: &str| value.to_lowercase().contains(query);
        matches(label)
            || (self.title.custom.is_some() && matches(&self.name))
            || self
                .session()
                .is_some_and(|session| matches(&session.read(cx).target().host))
    }

    pub(super) fn default_label(&self, cx: &App) -> String {
        if let Some(terminal) = self.panel_terminal(cx)
            && let Some(title) = terminal.read(cx).shell_title()
            && title != self.name
        {
            return format!("{} · {title}", self.name);
        }
        self.name.clone()
    }

    pub(super) fn can_close(&self, cx: &App) -> bool {
        !self
            .session()
            .is_some_and(|session| session.read(cx).compatibility_saving(cx))
    }

    pub(super) fn is_serial(&self, cx: &App) -> bool {
        match &self.pane {
            TabPane::SerialSetup { .. } => true,
            TabPane::Local { terminal, .. } => terminal.read(cx).is_serial(),
            _ => false,
        }
    }

    pub(in crate::hosts) fn matches_endpoint(&self, target: &Target, cx: &App) -> bool {
        self.session().is_some_and(|session| {
            session
                .read(cx)
                .target()
                .matches_endpoint(&target.host, target.port)
        })
    }

    pub(in crate::hosts) fn matches_host(&self, host: RecentHost) -> bool {
        matches!(&self.pane, TabPane::Session { profile: Some(profile), .. } if *profile == host)
    }

    pub(in crate::hosts) fn snippet_terminal(
        &self,
        cx: &App,
    ) -> Option<Entity<crate::terminal::Terminal>> {
        match &self.pane {
            TabPane::Protocol(_) | TabPane::Launcher(_) | TabPane::SerialSetup { .. } => None,
            TabPane::Local { terminal, .. } => Some(terminal.read(cx).snippet_terminal().clone()),
            TabPane::Session { session, .. } => session.read(cx).snippet_terminal().cloned(),
        }
    }

    pub fn session(&self) -> Option<&Entity<Session>> {
        match &self.pane {
            TabPane::Session { session, .. } => Some(session),
            TabPane::Protocol(_)
            | TabPane::Launcher(_)
            | TabPane::Local { .. }
            | TabPane::SerialSetup { .. } => None,
        }
    }

    pub(in crate::hosts) fn panel_terminal(
        &self,
        cx: &App,
    ) -> Option<Entity<crate::terminal::Terminal>> {
        match &self.pane {
            TabPane::Protocol(_) | TabPane::Launcher(_) | TabPane::SerialSetup { .. } => None,
            TabPane::Local { terminal, .. } => Some(terminal.read(cx).snippet_terminal().clone()),
            TabPane::Session { session, .. } => session.read(cx).display_terminal().cloned(),
        }
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(in crate::hosts) struct RecentHost {
    pub library: Library,
    pub id: Uuid,
}

impl Hosts {
    pub(in crate::hosts) fn active_tab(&self) -> Option<&Tab> {
        self.shell
            .tabs
            .iter()
            .find(|tab| Some(tab.id) == self.shell.active_tab)
    }

    pub(in crate::hosts) fn open_local_terminal(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let preferences = self.appearance.read(cx);
        if !preferences.local_terminal_ready() {
            return;
        }
        let path = preferences.local_terminal_path();
        let terminal = cx.new(|cx| {
            LocalTerminal::new(
                Source::Shell(path),
                &self.runtime,
                Rc::clone(&self.messages),
                self.appearance.clone(),
                window,
                cx,
            )
        });
        let id = Uuid::new_v4();
        self.shell.tabs.push(Tab {
            id,
            name: self.text(tr!("local_terminal")),
            title: Default::default(),
            width: Default::default(),
            terminal_panel: TerminalPanel::default(),
            pane: TabPane::Local {
                _status_updates: cx.observe(&terminal, |_, _, cx| cx.notify()),
                terminal,
            },
        });
        self.switch_tab(Some(id), window, cx);
    }

    pub(in crate::hosts) fn open_serial_setup(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = Uuid::new_v4();
        let owner = cx.weak_entity();
        let setup = cx.new(|cx| {
            SerialSetup::new(
                owner,
                id,
                Rc::clone(&self.messages),
                self.runtime.clone(),
                window,
                cx,
            )
        });
        setup.update(cx, |setup, cx| setup.refresh_ports(window, cx));
        self.shell.tabs.push(Tab {
            id,
            name: self.text(tr!("serial")),
            title: Default::default(),
            width: Default::default(),
            terminal_panel: TerminalPanel::default(),
            pane: TabPane::SerialSetup {
                _status_updates: cx.observe(&setup, |_, _, cx| cx.notify()),
                setup,
            },
        });
        self.switch_tab(Some(id), window, cx);
    }

    pub(in crate::hosts) fn finish_serial_open(
        &mut self,
        id: Uuid,
        port_name: &str,
        source: Source,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self
            .shell
            .tabs
            .iter()
            .position(|tab| tab.id == id && matches!(tab.pane, TabPane::SerialSetup { .. }))
        else {
            return;
        };
        let terminal = cx.new(|cx| {
            LocalTerminal::new(
                source,
                &self.runtime,
                Rc::clone(&self.messages),
                self.appearance.clone(),
                window,
                cx,
            )
        });
        let name = self.text(tr!("serial_tab", port = port_name));
        let tab = &mut self.shell.tabs[index];
        tab.name = name;
        tab.pane = TabPane::Local {
            _status_updates: cx.observe(&terminal, |_, _, cx| cx.notify()),
            terminal: terminal.clone(),
        };
        if self.shell.active_tab == Some(id) {
            terminal.update(cx, |terminal, cx| terminal.focus(window, cx));
        }
        cx.notify();
    }

    pub(in crate::hosts) fn switch_tab(
        &mut self,
        id: Option<Uuid>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.shell.tab_switcher = None;
        if id.is_some() {
            if self.shell.active_tab.is_none() && self.shell.workspace == Workspace::ImportExport {
                self.leave_export(window, cx);
            }
            self.selection = None;
            self.flush_editor(cx);
        }
        if self.shell.active_tab != id
            && let Some(terminal) = self.active_tab().and_then(|tab| tab.panel_terminal(cx))
        {
            terminal.update(cx, |terminal, _| terminal.deactivate());
        }
        #[cfg(target_os = "macos")]
        let sidebar_was_visible = self.shell.active_tab.is_none() && self.shell.show_sidebar;
        self.shell.active_tab = id;
        #[cfg(target_os = "macos")]
        if sidebar_was_visible != (self.shell.active_tab.is_none() && self.shell.show_sidebar) {
            self.refresh_macos_menu(cx);
        }
        let visible = id.is_none() && self.shell.workspace == Workspace::SessionLogs;
        self.session_logs.update(cx, |logs, cx| {
            logs.set_visible(visible, self.library_store.database.clone(), cx)
        });
        let logs_visible = id.is_none() && self.shell.workspace == Workspace::Logs;
        self.logs
            .update(cx, |logs, cx| logs.set_visible(logs_visible, cx));
        self.focus.focus(window, cx);
        for tab in &self.shell.tabs {
            match &tab.pane {
                TabPane::Launcher(launcher) if Some(tab.id) == id => {
                    cx.focus_view(&launcher.input, window)
                }
                TabPane::Local { terminal, .. } if Some(tab.id) == id => {
                    terminal.update(cx, |terminal, cx| terminal.focus(window, cx));
                }
                TabPane::Session { session, .. } => session.update(cx, |session, cx| {
                    session.activate(Some(tab.id) == id, window, cx);
                }),
                _ => {}
            }
        }
        self.sftp.activate(
            id.is_none() && self.shell.workspace == Workspace::Sftp,
            window,
            cx,
        );
        cx.notify();
    }

    pub(in crate::hosts) fn close_tab(
        &mut self,
        id: Uuid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.shell.tabs.iter().position(|tab| tab.id == id) else {
            return;
        };
        if !self.shell.tabs[index].can_close(cx) {
            return;
        }
        self.snippets.remove_pending_run(id);
        self.unshare_agent_tab(id, cx);
        if let Some(session) = self.shell.tabs.remove(index).session() {
            session.update(cx, |session, cx| {
                session.cancel_startup_prompt(window, cx);
                session.disconnect(cx);
            });
        }
        if self.shell.active_tab == Some(id) {
            let next = self
                .shell
                .tabs
                .get(index)
                .or_else(|| self.shell.tabs.last())
                .map(|tab| tab.id);
            self.switch_tab(next, window, cx);
        } else {
            cx.notify();
        }
    }

    pub(in crate::hosts) fn switch_numbered_tab(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(tab) = self.shell.tabs.get(index) {
            self.switch_tab(Some(tab.id), window, cx);
        }
    }

    pub(in crate::hosts) fn switch_adjacent_tab(
        &mut self,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let count = self.shell.tabs.len();
        if count == 0 {
            return;
        }
        let index = self
            .shell
            .tabs
            .iter()
            .position(|tab| Some(tab.id) == self.shell.active_tab);
        let next = match (index, forward) {
            (Some(index), true) => (index + 1) % count,
            (Some(index), false) => (index + count - 1) % count,
            (None, true) => 0,
            (None, false) => count - 1,
        };
        self.switch_numbered_tab(next, window, cx);
    }

    pub(in crate::hosts) fn app_menu(&self) -> impl IntoElement {
        let focus = self.focus.clone();
        let hosts = self.text(tr!("hosts"));
        let keychain = self.text(tr!("keychain"));
        let settings = self.text(tr!("app_settings"));
        let cloud = self.text(tr!("cloud_sync"));
        let new_tab = self.text(tr!("new_tab"));
        let view = self.text(tr!("menu_view"));
        let sidebar = self.text(tr!("toggle_navigation"));
        let close = self.text(tr!("close_tab"));
        let exit = self.text(tr!("menu_exit"));
        let visible_sidebar = self.shell.active_tab.is_none() && self.shell.show_sidebar;
        let has_active_tab = self.shell.active_tab.is_some();
        ui::icon_button("app-menu", IconName::Menu, self.text(tr!("app_menu")))
            .ghost()
            .dropdown_menu(move |menu, window, cx| {
                menu.min_w(px(210.))
                    .action_context(focus.clone())
                    .item(PopupMenuItem::new(hosts.clone()).action(Box::new(OpenHosts)))
                    .item(PopupMenuItem::new(keychain.clone()).action(Box::new(OpenKeychain)))
                    .item(PopupMenuItem::new(settings.clone()).action(Box::new(OpenSettings)))
                    .item(PopupMenuItem::new(cloud.clone()).action(Box::new(OpenCloudSync)))
                    .separator()
                    .item(PopupMenuItem::new(new_tab.clone()).action(Box::new(NewTab)))
                    .when(has_active_tab, |menu| {
                        menu.item(PopupMenuItem::new(close.clone()).action(Box::new(CloseTab)))
                    })
                    .submenu(view.clone(), window, cx, {
                        let focus = focus.clone();
                        let sidebar = sidebar.clone();
                        move |menu, _, _| {
                            menu.action_context(focus.clone()).item(
                                PopupMenuItem::new(sidebar.clone())
                                    .checked(visible_sidebar)
                                    .action(Box::new(ToggleSidebar)),
                            )
                        }
                    })
                    .separator()
                    .item(PopupMenuItem::new(exit.clone()).action(Box::new(Exit)))
            })
    }
}
