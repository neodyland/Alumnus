use gpui_component::Selectable as _;

use super::*;

pub(in crate::hosts) struct Launcher {
    pub(super) input: Entity<InputState>,
    pub(super) selected: usize,
    pub(super) scroll: ScrollHandle,
    pub(super) _input: Subscription,
}

#[derive(Clone)]
pub(super) enum Launch {
    Host(RecentHost),
    Tab(Uuid),
    Direct(Target),
}

pub(super) struct SearchResult {
    pub(super) name: String,
    pub(super) detail: String,
    pub(super) icon: IconName,
    pub(super) launch: Launch,
}

impl Hosts {
    pub(in crate::hosts) fn new_launcher(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_launcher(String::new(), window, cx);
    }

    pub(super) fn open_launcher(
        &mut self,
        query: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = Uuid::new_v4();
        let placeholder = self.text(tr!("launcher_search"));
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(placeholder)
                .default_value(query)
        });
        let updates = cx.subscribe_in(&input, window, move |this, _, event, window, cx| {
            if this.shell.active_tab != Some(id) {
                return;
            }
            match event {
                InputEvent::Change => {
                    if let Some(Tab {
                        pane: TabPane::Launcher(launcher),
                        ..
                    }) = this.shell.tabs.iter_mut().find(|tab| tab.id == id)
                    {
                        launcher.selected = 0;
                        launcher.scroll.set_offset(point(px(0.), px(0.)));
                        cx.notify();
                    }
                }
                InputEvent::PressEnter { .. } => this.launch_selected(window, cx),
                _ => {}
            }
        });
        self.shell.tabs.push(Tab {
            id,
            name: self.text(tr!("new_tab")),
            title: Default::default(),
            width: Default::default(),
            terminal_panel: TerminalPanel::default(),
            pane: TabPane::Launcher(Launcher {
                input,
                selected: 0,
                scroll: ScrollHandle::new(),
                _input: updates,
            }),
        });
        self.switch_tab(Some(id), window, cx);
    }

    pub(in crate::hosts) fn focus_launcher(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(Tab {
            pane: TabPane::Launcher(launcher),
            ..
        }) = self.active_tab()
        {
            cx.focus_view(&launcher.input, window);
        } else {
            self.new_launcher(window, cx);
        }
    }

    pub(super) fn host_result(
        &self,
        library: Library,
        document: &Document,
    ) -> Option<SearchResult> {
        let Document::Profile {
            id,
            name,
            host,
            username,
            port,
            terminal,
            ..
        } = document
        else {
            return None;
        };
        let port = crate::hosts::group_settings::profile_port(
            *port,
            &self.profile_group_defaults(library, document),
        );
        let endpoint = if terminal.ssh_disabled {
            terminal
                .telnet
                .map(|t| format!("Telnet {}", alumnus_sync_protocol::host_port(host, t.port)))?
        } else {
            self.endpoint_summary(host, port, username)
        };
        let detail = self.vault_summary(library, endpoint);
        Some(SearchResult {
            name: name.clone(),
            detail,
            icon: IconName::Server,
            launch: Launch::Host(RecentHost { library, id: *id }),
        })
    }

    pub(super) fn search_results(&self, query: &str, cx: &App) -> Vec<SearchResult> {
        let query = query.trim();
        if query.is_empty() {
            return self
                .shell
                .recent_hosts
                .iter()
                .copied()
                .filter_map(|host| self.host_result(host.library, self.saved_host(host)?))
                .collect();
        }
        let lower = query.to_lowercase();
        let mut results = Vec::new();
        if self.library_store.database.is_some()
            && let Some(target) = quick_connect::parse(query)
        {
            results.push(SearchResult {
                name: self.text(tr!("connect")),
                detail: self.text(tr!(
                    "ssh_endpoint",
                    host = target.host.as_str(),
                    port = target.port.to_string()
                )),
                icon: IconName::Plug,
                launch: Launch::Direct(target),
            });
        }
        results.extend(self.shell.tabs.iter().filter_map(|tab| {
            let name = tab.label(cx);
            let detail = match &tab.pane {
                TabPane::Protocol(_) => self.text(tr!("choose_protocol")),
                TabPane::Local { terminal, .. } if terminal.read(cx).telnet.is_some() => {
                    self.text(tr!("telnet"))
                }
                TabPane::Session { .. } => self.text(tr!("open_ssh_tab")),
                TabPane::Local { .. } | TabPane::SerialSetup { .. } => {
                    if tab.is_serial(cx) {
                        self.text(tr!("serial"))
                    } else {
                        self.text(tr!("local_terminal"))
                    }
                }
                TabPane::Launcher(_) => return None,
            };
            tab.matches_query(&name, &lower, cx).then(|| SearchResult {
                name,
                detail,
                icon: if tab.is_serial(cx) {
                    SERIAL_ICON
                } else {
                    IconName::SquareTerminal
                },
                launch: Launch::Tab(tab.id),
            })
        }));
        for library in self.cloud.libraries() {
            results.extend(
                self.library_documents(library)
                    .iter()
                    .filter_map(|document| {
                        super::super::profile_search::matches(document, &lower)
                            .then(|| self.host_result(library, document))
                            .flatten()
                    }),
            );
        }
        results
    }

    pub(super) fn launch_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Tab {
            pane: TabPane::Launcher(launcher),
            ..
        }) = self.active_tab()
        else {
            return;
        };
        let query = launcher.input.read(cx).value();
        let results = self.search_results(query.as_str(), cx);
        let selected = launcher.selected.min(results.len().saturating_sub(1));
        if let Some(result) = results.into_iter().nth(selected) {
            self.launch(result.launch, window, cx);
        }
    }

    pub(super) fn launch(&mut self, launch: Launch, window: &mut Window, cx: &mut Context<Self>) {
        match launch {
            Launch::Host(host) => {
                if let Some(document) = self.saved_host(host).cloned() {
                    self.open_session(host.library, &document, window, cx);
                }
            }
            Launch::Tab(id) => self.switch_tab(Some(id), window, cx),
            Launch::Direct(target) => self.open_target(target, window, cx),
        }
    }

    pub(in crate::hosts) fn launcher_view(
        &self,
        launcher: &Launcher,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let query = launcher.input.read(cx).value();
        let results = self.search_results(query.as_str(), cx);
        let count = results.len();
        let selected = launcher.selected.min(count.saturating_sub(1));
        let empty = query.trim().is_empty();
        let direct = results
            .iter()
            .any(|result| matches!(result.launch, Launch::Direct(_)));
        let shortcut = Shortcut::FocusLauncher.hint(cx);
        div()
            .id("connection-launcher")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .items_center()
            .px_4()
            .capture_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                if count == 0 || event.keystroke.modifiers.modified() {
                    return;
                }
                let direction = match event.keystroke.key.as_str() {
                    "up" => -1,
                    "down" => 1,
                    _ => return,
                };
                if let Some(Tab {
                    pane: TabPane::Launcher(launcher),
                    ..
                }) = this
                    .shell
                    .tabs
                    .iter_mut()
                    .find(|tab| Some(tab.id) == this.shell.active_tab)
                {
                    launcher.selected = launcher
                        .selected
                        .min(count - 1)
                        .saturating_add_signed(direction)
                        .min(count - 1);
                    launcher
                        .scroll
                        .scroll_to_item(launcher.selected + usize::from(empty));
                    cx.notify();
                    cx.stop_propagation();
                }
            }))
            .child(
                div().w_full().max_w(px(718.)).pt(px(42.)).child(
                    Input::new(&launcher.input)
                        .aria_label(self.text(tr!("launcher_search")))
                        .h(px(crate::ui::FIELD_HEIGHT))
                        .bg(CHROME.rgb())
                        .when_some(shortcut.clone(), |input, shortcut| {
                            input.suffix(div().text_color(MUTED.rgb()).child(shortcut))
                        }),
                ),
            )
            .when(direct, |body| {
                body.child(div().w_full().max_w(px(718.)).pt_3().px_3().child(
                    crate::appearance::Appearance::save_connected_hosts_switch(
                        &self.appearance,
                        cx,
                    ),
                ))
            })
            .when(count == 0, |body| {
                body.child(
                    div().flex().flex_1().items_center().justify_center().child(
                        div()
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap_3()
                            .text_center()
                            .when(empty, |panel| {
                                panel.child(
                                    div()
                                        .size(px(60.))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .rounded(px(crate::ui::SECTION_RADIUS))
                                        .bg(ui::CONTROL.rgb())
                                        .child(ui::icon(IconName::Plug, 21.)),
                                )
                            })
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_size(px(17.))
                                    .child(if empty {
                                        self.text(tr!("recent_sessions"))
                                    } else {
                                        self.text(tr!("launcher_no_matches"))
                                    }),
                            )
                            .when(empty, |panel| {
                                panel.child(div().text_color(MUTED.rgb()).child(
                                    shortcut.as_ref().map_or_else(
                                        || self.text(tr!("launcher_empty_without_shortcut")),
                                        |key| {
                                            self.text(tr!(
                                                "launcher_empty",
                                                shortcut = key.as_str()
                                            ))
                                        },
                                    ),
                                ))
                            }),
                    ),
                )
            })
            .when(count != 0, |body| {
                body.child(
                    ui::vertical_scroll(div().id("launcher-results"), &launcher.scroll)
                        .flex()
                        .flex_col()
                        .w_full()
                        .max_w(px(718.))
                        .min_h_0()
                        .mt_4()
                        .mb_4()
                        .gap_1()
                        .when(empty, |list| {
                            list.child(
                                div()
                                    .px_3()
                                    .pb_2()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(self.text(tr!("recent_sessions"))),
                            )
                        })
                        .children(results.into_iter().enumerate().map(|(index, result)| {
                            let launch = result.launch;
                            Button::new(("launcher-result", index))
                                .ghost()
                                .h(px(50.))
                                .w_full()
                                .selected(index == selected)
                                .when(index == selected, |button| button.secondary())
                                .accessibility_label(result.name.clone())
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .w_full()
                                        .min_w_0()
                                        .gap_3()
                                        .child(ui::icon(result.icon, 16.))
                                        .child(
                                            div()
                                                .flex()
                                                .flex_col()
                                                .items_start()
                                                .flex_1()
                                                .min_w_0()
                                                .child(div().w_full().truncate().child(result.name))
                                                .child(
                                                    div()
                                                        .w_full()
                                                        .truncate()
                                                        .text_size(px(crate::ui::TEXT_SM))
                                                        .text_color(MUTED.rgb())
                                                        .child(result.detail),
                                                ),
                                        ),
                                )
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.launch(launch.clone(), window, cx)
                                }))
                        })),
                )
            })
    }
}
