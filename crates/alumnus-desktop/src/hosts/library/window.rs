use gpui::{Window, WindowControlArea, div, prelude::*, px};
use gpui_component::{
    Disableable as _, TitleBar,
    button::{Button, ButtonVariants as _},
    menu::{DropdownMenu as _, PopupMenuItem},
};
use gpui_kit_assets::IconName;

use crate::device_data::AppProfile;
use crate::hosts::{
    Hosts, Workspace,
    tabs::{self, TabPane},
};
use crate::{
    shortcuts::{
        ClearScrollback, MinimizeWindow, NextTab, OpenLocalTerminal, OpenSftp, OpenSnippets,
        PreviousTab, ResetTerminal, SelectAllTerminal, SwitchToTab, ToggleTerminalPanel,
        ZoomWindow,
    },
    tr,
    ui::{self, CANVAS, CHROME, CONTROL, DIVIDER, ERROR, MUTED, SELECTED, SURFACE, TEXT},
};

// Windows reserves the outer edge for resizing, even with a custom title bar.
const WINDOWS_TOP_INSET: f32 = 6.;
const WINDOWS_DRAG_WIDTH: f32 = 40.;

fn title_control(control: impl IntoElement) -> gpui::AnyElement {
    if cfg!(target_os = "windows") {
        // Keep the caption hitbox behind the gaps, never behind an interactive control.
        div()
            .occlude()
            .flex_shrink_0()
            .child(control)
            .into_any_element()
    } else {
        control.into_any_element()
    }
}

impl Hosts {
    fn title_bar(&self, window: &Window, cx: &Context<Self>) -> impl IntoElement {
        let active = self.active_tab();
        let library = Button::new("connection-library")
            .label(self.text(tr!("hosts")))
            .icon(ui::icon(IconName::Server, 14.))
            .h(px(crate::ui::BUTTON_HEIGHT))
            .border_1()
            .on_click(cx.listener(|this, _, window, cx| this.go_to_hosts(window, cx)));
        let sftp = Button::new("sftp-workspace")
            .label(self.text(tr!("sftp")))
            .icon(ui::icon(IconName::FolderOpen, 14.))
            .h(px(ui::BUTTON_HEIGHT))
            .border_1()
            .when(
                active.is_none() && self.shell.workspace == Workspace::Sftp,
                |button| button.secondary(),
            )
            .on_click(cx.listener(|this, _, window, cx| this.open_sftp(window, cx)));

        let content = div()
            .flex()
            .items_center()
            .w_full()
            .h_full()
            .min_w_0()
            .gap_1()
            .pr_2()
            .when(!cfg!(target_os = "macos"), |bar| {
                bar.child(title_control(self.app_menu()))
            })
            .when(*cx.global::<AppProfile>() == AppProfile::Dev, |bar| {
                bar.child(
                    div()
                        .flex_shrink_0()
                        .px_1()
                        .rounded(px(4.))
                        .bg(CONTROL.rgb())
                        .text_color(ui::WARNING.rgb())
                        .text_size(px(ui::TEXT_XS))
                        .child(self.text(tr!("dev_badge"))),
                )
            })
            .child(title_control(if active.is_none() && self.library_ready() {
                library.secondary()
            } else {
                library
            }))
            .child(title_control(sftp))
            .when(self.returning_to_proxy(), |bar| {
                bar.child(title_control(
                    ui::library_toolbar_button("return-to-proxy")
                        .icon(ui::icon(IconName::ArrowLeft, 14.))
                        .label(self.text(tr!("back_to_proxy")))
                        .on_click(cx.listener(|hosts, _, window, cx| {
                            hosts.go_to_hosts(window, cx);
                        })),
                ))
            })
            .child(
                self.shell.tab_strip.measure(
                    div()
                        .flex()
                        .flex_1()
                        .items_center()
                        .min_w_0()
                        .h_full()
                        .when(cfg!(target_os = "windows"), |row| {
                            row.pr(px(WINDOWS_DRAG_WIDTH))
                        })
                        .gap(tabs::TAB_GAP)
                        .child(
                            div()
                                .id("session-tabs")
                                .when(cfg!(target_os = "windows"), |strip| strip.occlude())
                                .flex()
                                .items_center()
                                .min_w_0()
                                .gap(tabs::TAB_GAP)
                                .overflow_x_scroll()
                                .track_scroll(self.shell.tab_strip.scroll())
                                .children(
                                    self.shell.tabs.iter().map(|tab| self.strip_tab(tab, cx)),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_shrink_0()
                                .items_center()
                                .gap(tabs::TAB_GAP)
                                .child(title_control(
                                    ui::icon_button(
                                        "add-tab",
                                        IconName::Plus,
                                        self.text(tr!("new_tab")),
                                    )
                                    .ghost()
                                    .on_click(cx.listener(
                                        |this, _, window, cx| this.new_launcher(window, cx),
                                    )),
                                ))
                                .when(self.shell.tab_strip.is_overflowing(), |controls| {
                                    controls.child(title_control(self.tab_switcher_button(cx)))
                                }),
                        )
                        .child(div().flex_1().h_full()),
                ),
            )
            .when(
                active.is_none() && self.library_ready() && self.editor.is_some(),
                |bar| {
                    bar.child(title_control(
                        ui::icon_button(
                            "toggle-host-details",
                            IconName::PanelRight,
                            self.text(tr!("toggle_host_details")),
                        )
                        .ghost()
                        .disabled(self.moving_storage || self.compatibility_saving(cx))
                        .on_click(cx.listener(|this, _, window, cx| {
                            if this.show_details {
                                this.hide_editor(cx);
                                this.focus.focus(window, cx);
                            } else {
                                this.show_details = true;
                            }
                            cx.notify();
                        })),
                    ))
                },
            )
            .when_some(
                active.and_then(|tab| tab.panel_terminal(cx)),
                |bar, terminal| {
                    let focus = terminal.read(cx).focus.clone();
                    let select = self.text(tr!("terminal_select_all"));
                    let clear = self.text(tr!("terminal_clear_scrollback"));
                    let reset = self.text(tr!("terminal_reset"));
                    let mut label = self.text(tr!("terminal_find"));
                    if let Some(hint) = crate::shortcuts::Shortcut::Find.hint(cx) {
                        label.push_str(&format!(" ({hint})"));
                    }
                    bar.child(title_control(
                        ui::icon_button("find-in-terminal", IconName::Search, label)
                            .ghost()
                            .accessibility_label(self.text(tr!("terminal_find")))
                            .on_click(move |_, window, cx| {
                                terminal
                                    .update(cx, |terminal, cx| terminal.open_search(window, cx));
                            }),
                    ))
                    .child(title_control(
                        ui::icon_button(
                            "terminal-actions",
                            IconName::Ellipsis,
                            self.text(tr!("terminal_actions")),
                        )
                        .ghost()
                        .dropdown_menu(move |menu, _, _| {
                            menu.action_context(focus.clone())
                                .item(
                                    PopupMenuItem::new(select.clone())
                                        .action(Box::new(SelectAllTerminal)),
                                )
                                .separator()
                                .item(
                                    PopupMenuItem::new(clear.clone())
                                        .action(Box::new(ClearScrollback)),
                                )
                                .item(
                                    PopupMenuItem::new(reset.clone())
                                        .action(Box::new(ResetTerminal)),
                                )
                        }),
                    ))
                    .child(title_control(self.terminal_panel_toggle_button(cx)))
                },
            );
        if cfg!(target_os = "windows") {
            use WindowControlArea::{Close, Max, Min};
            div()
                .flex()
                .items_center()
                .flex_shrink_0()
                .h(px(ui::TAB_BAR_HEIGHT + WINDOWS_TOP_INSET))
                .bg(CHROME.rgb())
                .border_b_1()
                .border_color(DIVIDER.rgb())
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .window_control_area(WindowControlArea::Drag)
                        .pl(px(9.))
                        .pt(px(WINDOWS_TOP_INSET))
                        .child(content),
                )
                .children(
                    [
                        ("windows-minimize", Min, IconName::WindowMinimize),
                        (
                            "windows-maximize",
                            Max,
                            if window.is_maximized() {
                                IconName::WindowRestore
                            } else {
                                IconName::WindowMaximize
                            },
                        ),
                        ("windows-close", Close, IconName::WindowClose),
                    ]
                    .map(|(id, area, icon)| {
                        div()
                            .id(id)
                            .window_control_area(area)
                            .flex()
                            .flex_shrink_0()
                            .items_center()
                            .justify_center()
                            .w(px(35.))
                            .h_full()
                            .text_color(MUTED.rgb())
                            .hover(move |style| {
                                style
                                    .bg((if area == Close {
                                        ui::CLOSE_HOVER
                                    } else {
                                        SELECTED
                                    })
                                    .rgb())
                                    .text_color(
                                        (if area == Close { ui::ACCENT_TEXT } else { TEXT }).rgb(),
                                    )
                            })
                            .child(ui::icon(icon, 14.))
                    }),
                )
                .into_any_element()
        } else {
            let weak = cx.entity().downgrade();
            TitleBar::new()
                .h(px(ui::TAB_BAR_HEIGHT))
                .bg(CHROME.rgb())
                .pl(px(if cfg!(target_os = "macos") { 80. } else { 9. }))
                .on_close_window(move |_, window, cx| {
                    if weak
                        .update(cx, |this, cx| this.finish_before_close(window, cx))
                        .unwrap_or(true)
                    {
                        window.remove_window();
                    }
                })
                .child(content)
                .into_any_element()
        }
    }

    fn sidebar(&self, compact: bool, cx: &Context<Self>) -> impl IntoElement {
        let workspaces = [
            (
                "local-library",
                Workspace::Hosts,
                IconName::Server,
                self.text(tr!("hosts")),
            ),
            (
                "keychain-nav",
                Workspace::Keychain,
                IconName::Key,
                self.text(tr!("keychain")),
            ),
            (
                "forwarding-nav",
                Workspace::PortForwarding,
                IconName::ArrowLeftRight,
                self.text(tr!("port_forwarding")),
            ),
            (
                "snippets-nav",
                Workspace::Snippets,
                IconName::Braces,
                self.text(tr!("snippets")),
            ),
            (
                "import-export-nav",
                Workspace::ImportExport,
                IconName::Download,
                self.text(tr!("import_export")),
            ),
            (
                "known-hosts-nav",
                Workspace::KnownHosts,
                IconName::FingerprintPattern,
                self.text(tr!("known_hosts")),
            ),
            (
                "ai-agents-nav",
                Workspace::AiAgents,
                IconName::Bot,
                self.agents_label(),
            ),
            (
                "session-logs-nav",
                Workspace::SessionLogs,
                IconName::SquareTerminal,
                self.text(tr!("session_logs")),
            ),
            (
                "logs-nav",
                Workspace::Logs,
                IconName::Clock,
                self.text(tr!("app_logs")),
            ),
            (
                "cloud-settings",
                Workspace::CloudSync,
                IconName::Cloud,
                self.text(tr!("cloud_sync")),
            ),
            (
                "settings",
                Workspace::Settings,
                IconName::Settings,
                self.text(tr!("settings")),
            ),
        ];
        div()
            .id("host-navigation")
            .overflow_y_scroll()
            .track_scroll(&self.shell.navigation_scroll)
            .flex()
            .flex_col()
            .flex_shrink_0()
            .min_h_0()
            .w(px(if compact { 54. } else { 184. }))
            .bg(SURFACE.rgb())
            .border_r_1()
            .border_color(DIVIDER.rgb())
            .p_2()
            .pt(px(11.))
            .gap_2()
            .children(workspaces.into_iter().map(|(id, workspace, icon, label)| {
                nav_button(id, icon, label, self.shell.workspace == workspace, compact)
                    .flex_shrink_0()
                    .disabled(self.pending)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.switch_workspace(workspace, window, cx)
                    }))
            }))
    }
}

fn nav_button(
    id: impl Into<gpui::ElementId>,
    icon: IconName,
    label: String,
    selected: bool,
    compact: bool,
) -> Button {
    let button = if compact {
        ui::icon_button(id, icon, label)
    } else {
        Button::new(id)
            .accessibility_label(label.clone())
            .h(px(crate::ui::FIELD_HEIGHT))
            .px(px(10.))
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(ui::icon(icon, 15.))
                    .child(div().min_w_0().truncate().child(label)),
            )
    }
    .w_full();
    if selected {
        button.secondary()
    } else {
        button.ghost()
    }
}

impl Render for Hosts {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.refresh_synced_editors) {
            self.refresh_synced_host_editor(window, cx);
            if self.show_details {
                self.refresh_team_credential_storage(cx);
            }
            self.refresh_synced_snippet_editor(window, cx);
            self.refresh_synced_forwarding_editor(window, cx);
        }
        self.shell.tab_strip.update(
            &mut self.shell.tabs,
            self.shell.active_tab,
            window,
            cx.reduce_motion(),
        );
        let width = window.viewport_size().width;
        let compact = width < px(950.);
        let narrow = width < px(760.);
        let details_open = self.show_details && self.editor.is_some();
        if details_open
            && self.shell.active_tab.is_none()
            && self.shell.workspace == Workspace::Hosts
        {
            self.refresh_storage_picker(window, cx);
            self.refresh_agent_forwarding(cx);
            self.refresh_startup_snippet(window, cx);
            self.refresh_terminal_encoding(window, cx);
            self.refresh_inherited_username(window, cx);
            self.refresh_group_identity_picker(window, cx);
        }
        let details_offset =
            if self.shell.active_tab.is_none() && self.library_ready() && self.editor.is_some() {
                self.details_motion.offset(details_open, window, cx)
            } else {
                self.details_motion = Default::default();
                None
            };
        let terminal_tools = self.terminal_tools_panel(window, cx);
        let snippet_tools_open = terminal_tools.is_some()
            && self.active_tab().is_some_and(|tab| {
                tab.terminal_panel
                    .auxiliary_open(self.terminal_panel_open(window))
            });
        let tab = self.active_tab();
        let no_tab = tab.is_none();
        let has_active_tab = self.shell.active_tab.is_some();
        let body = match (tab.map(|tab| &tab.pane), self.shell.workspace) {
            (Some(TabPane::Protocol(choice)), _) => {
                self.protocol_view(choice, cx).into_any_element()
            }
            (Some(TabPane::Session { session, .. }), _) => session.clone().into_any_element(),
            (Some(TabPane::Local { terminal, .. }), _) => terminal.clone().into_any_element(),
            (Some(TabPane::SerialSetup { setup, .. }), _) => setup.clone().into_any_element(),
            (Some(TabPane::Launcher(launcher)), _) => {
                self.launcher_view(launcher, cx).into_any_element()
            }
            (None, Workspace::Keychain) => self
                .keychain_workspace(narrow, window, cx)
                .into_any_element(),
            (None, Workspace::Sftp) => self.sftp_workspace(cx).into_any_element(),
            (None, Workspace::PortForwarding) => self
                .forwarding_workspace(narrow, window, cx)
                .into_any_element(),
            (None, Workspace::KnownHosts) => self.known_hosts.clone().into_any_element(),
            (None, Workspace::ImportExport) => self.import.clone().into_any_element(),
            (None, Workspace::AiAgents) => self.agents_workspace(cx).into_any_element(),
            (None, Workspace::SessionLogs) => self.session_logs.clone().into_any_element(),
            (None, Workspace::Logs) => self.logs.clone().into_any_element(),
            (None, Workspace::Snippets) => self
                .snippets_workspace(narrow, window, cx)
                .into_any_element(),
            (None, Workspace::Settings) => self.appearance.clone().into_any_element(),
            (None, Workspace::CloudSync) => {
                ui::vertical_scroll(div().id("cloud-settings-page"), &self.shell.cloud_scroll)
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .p_6()
                    .child(self.cloud_settings_panel(cx))
                    .into_any_element()
            }
            (None, _) => div()
                .relative()
                .flex()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .when(!narrow || !details_open, |body| {
                    body.child(self.connections(narrow, cx))
                })
                .children(
                    self.editor
                        .as_ref()
                        .zip(details_offset)
                        .map(|(editor, offset)| {
                            let closing = !details_open;
                            let panel = self.edit_panel(editor, narrow, window, cx).when(
                                closing,
                                |panel| {
                                    panel
                                        .absolute()
                                        .right_0()
                                        .top_0()
                                        .bottom_0()
                                        .when(narrow, |panel| panel.w_full())
                                },
                            );
                            ui::slide_panel(panel, offset, closing)
                        }),
                )
                .into_any_element(),
        };
        div()
            .id("alumnus-window")
            .track_focus(&self.focus)
            .key_context("Alumnus")
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" && this.exit_host_selection(cx) {
                    cx.stop_propagation();
                }
            }))
            .on_action(
                cx.listener(|this, _: &tabs::OpenHosts, window, cx| this.go_to_hosts(window, cx)),
            )
            .on_action(cx.listener(|this, _: &tabs::OpenKeychain, window, cx| {
                this.switch_workspace(Workspace::Keychain, window, cx)
            }))
            .on_action(cx.listener(|this, _: &tabs::OpenSettings, window, cx| {
                this.switch_workspace(Workspace::Settings, window, cx)
            }))
            .on_action(cx.listener(|this, _: &tabs::OpenCloudSync, window, cx| {
                this.switch_workspace(Workspace::CloudSync, window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &tabs::NewTab, window, cx| this.new_launcher(window, cx)),
            )
            .on_action(cx.listener(|this, _: &tabs::FocusLauncher, window, cx| {
                this.focus_launcher(window, cx)
            }))
            .on_action(cx.listener(|this, _: &tabs::JumpToTab, window, cx| {
                this.toggle_tab_switcher(window, cx)
            }))
            .on_action(cx.listener(|this, _: &OpenLocalTerminal, window, cx| {
                this.open_local_terminal(window, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenSnippets, window, cx| {
                this.switch_workspace(Workspace::Snippets, window, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenSftp, window, cx| this.open_sftp(window, cx)))
            .on_action(cx.listener(|this, action: &SwitchToTab, window, cx| {
                this.switch_numbered_tab(action.0, window, cx);
            }))
            .on_action(cx.listener(|this, _: &NextTab, window, cx| {
                this.switch_adjacent_tab(true, window, cx);
            }))
            .on_action(cx.listener(|this, _: &PreviousTab, window, cx| {
                this.switch_adjacent_tab(false, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleTerminalPanel, window, cx| {
                this.toggle_terminal_panel(window, cx);
            }))
            .on_action(cx.listener(|_, _: &MinimizeWindow, window, _| {
                window.minimize_window();
            }))
            .on_action(cx.listener(|_, _: &ZoomWindow, window, _| {
                window.zoom_window();
            }))
            .when(has_active_tab, |root| {
                root.on_action(cx.listener(|this, _: &tabs::CloseTab, window, cx| {
                    if let Some(id) = this.shell.active_tab {
                        this.close_tab(id, window, cx);
                    }
                }))
            })
            .on_action(cx.listener(|this, _: &tabs::ToggleSidebar, window, cx| {
                if this.shell.active_tab.is_some() {
                    this.shell.show_sidebar = true;
                    this.go_to_hosts(window, cx);
                } else {
                    this.shell.show_sidebar = !this.shell.show_sidebar;
                    #[cfg(target_os = "macos")]
                    this.refresh_macos_menu(cx);
                }
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &tabs::Exit, window, cx| {
                if this.finish_before_close(window, cx) {
                    window.remove_window();
                }
            }))
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(CANVAS.rgb())
            .text_color(TEXT.rgb())
            .text_size(px(crate::ui::TEXT_BASE))
            .child(self.title_bar(window, cx))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .when(
                        no_tab
                            && self.shell.show_sidebar
                            && self.shell.workspace != Workspace::Sftp,
                        |body| body.child(self.sidebar(compact, cx)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_h_0()
                            .min_w_0()
                            .children(
                                self.error
                                    .as_ref()
                                    .filter(|_| {
                                        no_tab
                                            || self.shell.workspace == Workspace::Snippets
                                                && !snippet_tools_open
                                    })
                                    .map(|error| {
                                        div()
                                            .flex_shrink_0()
                                            .px_4()
                                            .py_2()
                                            .bg(CONTROL.rgb())
                                            .text_color(ERROR.rgb())
                                            .child(error.clone())
                                    }),
                            )
                            .child(
                                div()
                                    .relative()
                                    .flex()
                                    .flex_1()
                                    .min_h_0()
                                    .min_w_0()
                                    .child(body)
                                    .children(terminal_tools),
                            ),
                    ),
            )
            .children(
                self.shell
                    .tab_switcher
                    .as_ref()
                    .map(|switcher| self.tab_switcher_panel(switcher, window, cx)),
            )
            .children(self.membership_move_notice(window, cx))
    }
}
