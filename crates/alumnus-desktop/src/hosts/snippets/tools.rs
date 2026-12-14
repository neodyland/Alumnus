use std::collections::{HashMap, HashSet};

use gpui::{
    AnyElement, Div, Entity, FontWeight, ScrollHandle, SharedString, Subscription, Task, Window,
    div, point, prelude::*, px,
};
use gpui_component::{
    ActiveTheme as _, Disableable as _,
    button::{Button, ButtonVariants as _},
    input::{Input, InputEvent, InputState},
    menu::{DropdownMenu as _, PopupMenuItem},
};
use gpui_kit_assets::IconName;

use super::{
    Document, Hosts, Library, SnippetAction, TerminalTools, Uuid, snippet_matches, snippet_name,
};
use crate::{
    hosts::tabs::TabPane,
    sessions::Session,
    terminal::appearance::appearance_rail,
    tr,
    ui::{self, DIVIDER, FIELD_HEIGHT, MUTED, PanelMotion, SELECTED},
};

#[derive(Default)]
pub(in crate::hosts) struct TerminalPanel {
    tool: Option<TerminalTools>,
    motion: PanelMotion,
    copy_feedback: Option<Task<()>>,
}

impl TerminalPanel {
    pub(in crate::hosts) fn auxiliary_open(&self, open: bool) -> bool {
        self.tool.is_some() && open
    }
}

pub(super) struct SnippetRail {
    search: Entity<InputState>,
    search_open: bool,
    scroll: ScrollHandle,
    /// Whether the terminal panel is open, shared by every tab. Until the user toggles it, it
    /// follows the window width.
    panel_visible: Option<bool>,
    expanded: HashSet<(Library, Uuid)>,
    collapsed_in_search: HashSet<(Library, Uuid)>,
    _search_updates: Subscription,
}

impl SnippetRail {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Hosts>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx));
        let _search_updates = cx.subscribe(&search, |hosts, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                let rail = &mut hosts.snippets.rail;
                rail.collapsed_in_search.clear();
                rail.scroll.set_offset(point(px(0.), px(0.)));
                cx.notify();
            }
        });
        Self {
            search,
            search_open: false,
            scroll: ScrollHandle::new(),
            panel_visible: None,
            expanded: HashSet::new(),
            collapsed_in_search: HashSet::new(),
            _search_updates,
        }
    }

    fn panel_open(&self, window: &Window) -> bool {
        self.panel_visible
            .unwrap_or(window.viewport_size().width >= px(960.))
    }

    pub(super) fn forget_package(&mut self, key: (Library, Uuid)) {
        self.expanded.remove(&key);
        self.collapsed_in_search.remove(&key);
    }

    fn package_expanded(&self, key: (Library, Uuid), searching: bool) -> bool {
        if searching {
            !self.collapsed_in_search.contains(&key)
        } else {
            self.expanded.contains(&key)
        }
    }

    fn toggle_package(&mut self, key: (Library, Uuid), searching: bool) {
        let toggles = if searching {
            &mut self.collapsed_in_search
        } else {
            &mut self.expanded
        };
        if !toggles.remove(&key) {
            toggles.insert(key);
        }
    }
}

impl Hosts {
    pub(in crate::hosts) fn terminal_panel_open(&self, window: &Window) -> bool {
        self.snippets.rail.panel_open(window)
    }

    pub(in crate::hosts) fn terminal_panel_toggle_button(&self, cx: &Context<Self>) -> Button {
        ui::icon_button(
            "toggle-terminal-panel",
            IconName::PanelRight,
            self.text(tr!("toggle_terminal_panel")),
        )
        .ghost()
        .on_click(cx.listener(|hosts, _, window, cx| hosts.toggle_terminal_panel(window, cx)))
    }

    pub(in crate::hosts) fn toggle_terminal_panel(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .active_tab()
            .is_some_and(|tab| tab.panel_terminal(cx).is_some())
        {
            self.set_terminal_panel_open(!self.snippets.rail.panel_open(window), window, cx);
        }
    }

    fn terminal_tools_button(
        &self,
        tool: TerminalTools,
        selected: Option<TerminalTools>,
        cx: &Context<Self>,
    ) -> Button {
        let (id, icon, label) = match tool {
            TerminalTools::Snippets => (
                "terminal-snippets",
                IconName::Braces,
                self.text(tr!("snippets")),
            ),
            TerminalTools::History => (
                "terminal-shell-history",
                IconName::ScrollText,
                self.text(tr!("shell_history")),
            ),
        };
        ui::icon_button(id, icon, label)
            .when(selected != Some(tool), |button| button.ghost())
            .on_click(cx.listener(move |hosts, _, _, cx| {
                if let Some(panel) = hosts.active_terminal_panel() {
                    panel.tool = Some(tool);
                    cx.notify();
                }
            }))
    }

    pub(in crate::hosts) fn terminal_tools_panel(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let tab = self.active_tab()?;
        let terminal = tab.panel_terminal(cx)?;
        let tab_id = tab.id;
        let session = tab.session().cloned();
        let open = self.snippets.rail.panel_open(window);
        let panel = self.active_terminal_panel()?;
        let tool = panel.tool;
        let copied = panel.copy_feedback.is_some();
        let offset = panel.motion.offset(open, window, cx)?;
        let logs_active = tool.is_none()
            && session
                .as_ref()
                .is_some_and(|session| session.read(cx).shows_connection_log());
        let connected = terminal.read(cx).can_paste_snippet();
        let copy = terminal.clone();
        let body = match tool {
            Some(TerminalTools::Snippets) => self.snippet_rail(cx).into_any_element(),
            Some(TerminalTools::History) => self.history_rows(true, cx).into_any_element(),
            None => match &self.active_tab()?.pane {
                TabPane::Session { session, .. } => {
                    session.update(cx, |session, cx| session.panel_content(cx))
                }
                TabPane::Local { terminal, .. } => {
                    terminal.update(cx, |terminal, cx| terminal.panel_content(cx))
                }
                TabPane::Launcher(_) | TabPane::SerialSetup { .. } => return None,
            },
        };
        let rail = appearance_rail(window, !open)
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_shrink_0()
                    .gap_1()
                    .px_3()
                    .py_2()
                    .child(
                        ui::copy_button("copy", copied, self.text(tr!("copy")), &self.messages)
                            .ghost()
                            .on_click(cx.listener(move |hosts, _, _, cx| {
                                if copy.read(cx).copy(cx) {
                                    let feedback =
                                        ui::copy_feedback(cx, move |hosts: &mut Self| {
                                            if let Some(tab) = hosts
                                                .shell
                                                .tabs
                                                .iter_mut()
                                                .find(|tab| tab.id == tab_id)
                                            {
                                                tab.terminal_panel.copy_feedback = None;
                                            }
                                        });
                                    if let Some(panel) = hosts.active_terminal_panel() {
                                        panel.copy_feedback = Some(feedback);
                                    }
                                }
                            })),
                    )
                    .child(
                        ui::icon_button("paste", IconName::Clipboard, self.text(tr!("paste")))
                            .ghost()
                            .disabled(!connected)
                            .on_click(move |_, window, cx| {
                                terminal.update(cx, |terminal, cx| {
                                    terminal.focus.focus(window, cx);
                                    terminal.paste(window, cx);
                                });
                            }),
                    )
                    .child(self.terminal_tools_button(TerminalTools::Snippets, tool, cx))
                    .when(session.is_some(), |toolbar| {
                        toolbar.child(
                            ui::icon_button(
                                "terminal-connection-log",
                                IconName::Clock,
                                self.text(tr!("connection_log")),
                            )
                            .when(!logs_active, |button| button.ghost())
                            .on_click(cx.listener(
                                move |hosts, _, _, cx| {
                                    hosts.show_native_terminal_tools(!logs_active, cx);
                                },
                            )),
                        )
                    })
                    .child(
                        ui::icon_button(
                            "terminal-color-settings",
                            IconName::Palette,
                            self.text(tr!("terminal_appearance")),
                        )
                        .when(tool.is_some() || logs_active, |button| button.ghost())
                        .on_click(cx.listener(|hosts, _, _, cx| {
                            hosts.show_native_terminal_tools(false, cx);
                        })),
                    )
                    .child(self.terminal_tools_button(TerminalTools::History, tool, cx))
                    .child(div().flex_1())
                    .children(session.filter(|_| connected).map(|session| {
                        ui::icon_button(
                            "disconnect",
                            IconName::Unplug,
                            self.text(tr!("disconnect")),
                        )
                        .ghost()
                        .on_click(move |_, _, cx| session.update(cx, Session::disconnect))
                    }))
                    .child(
                        ui::inspector_close(
                            "close-terminal-tools",
                            self.text(tr!("close_details")),
                        )
                        .on_click(cx.listener(|hosts, _, window, cx| {
                            hosts.set_terminal_panel_open(false, window, cx);
                        })),
                    ),
            )
            .children(self.error.as_ref().filter(|_| tool.is_some()).map(|error| {
                div()
                    .px_3()
                    .pt_2()
                    .text_size(px(crate::ui::TEXT_XS))
                    .text_color(ui::ERROR.rgb())
                    .child(error.clone())
            }))
            .child(body);
        Some(ui::slide_panel(rail, offset, !open).into_any_element())
    }

    fn active_terminal_panel(&mut self) -> Option<&mut TerminalPanel> {
        self.shell
            .tabs
            .iter_mut()
            .find(|tab| Some(tab.id) == self.shell.active_tab)
            .map(|tab| &mut tab.terminal_panel)
    }

    fn show_native_terminal_tools(&mut self, logs: bool, cx: &mut Context<Self>) {
        if let Some(panel) = self.active_terminal_panel() {
            panel.tool = None;
        }
        if let Some(session) = self.active_tab().and_then(|tab| tab.session()) {
            session.update(cx, |session, cx| session.show_connection_log(logs, cx));
        }
        cx.notify();
    }

    fn set_terminal_panel_open(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.snippets.rail.panel_visible = Some(open);
        if !open && let Some(terminal) = self.active_tab().and_then(|tab| tab.panel_terminal(cx)) {
            terminal.read(cx).focus.clone().focus(window, cx);
        }
        cx.notify();
    }

    fn snippet_rail(&self, cx: &Context<Self>) -> impl IntoElement {
        let rail = &self.snippets.rail;
        let query = rail.search.read(cx).value().trim().to_lowercase();
        let searching = !query.is_empty();
        let (mut packages, snippets): (Vec<_>, Vec<_>) = self
            .snippet_documents()
            .partition(|(_, document)| matches!(document, Document::SnippetPackage { .. }));
        let mut members: HashMap<_, Vec<_>> = packages
            .iter()
            .map(|(library, document)| ((*library, document.key().id), Vec::new()))
            .collect();
        let mut ungrouped = Vec::new();
        for (library, record) in snippets {
            if let Document::Snippet {
                package_id: Some(id),
                ..
            } = record
                && let Some(group) = members.get_mut(&(library, *id))
            {
                group.push(record);
            } else if snippet_matches(record, &query) {
                ungrouped.push((library, record));
            }
        }
        packages.sort_by_cached_key(|(_, document)| snippet_name(document).to_lowercase());
        ungrouped.sort_by_cached_key(|(_, document)| snippet_name(document).to_lowercase());
        let groups: Vec<_> = packages
            .into_iter()
            .filter_map(|(library, package)| {
                let id = package.key().id;
                let mut records = members.remove(&(library, id)).unwrap_or_default();
                if !snippet_matches(package, &query) {
                    records.retain(|record| snippet_matches(record, &query));
                    if records.is_empty() {
                        return None;
                    }
                }
                records.sort_by_cached_key(|record| snippet_name(record).to_lowercase());
                Some((library, id, snippet_name(package), records))
            })
            .collect();
        let empty = groups.is_empty() && ungrouped.is_empty();
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .px_2p5()
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap_2()
                    .pb_2()
                    .child(
                        ui::library_toolbar_button("terminal-new-snippet")
                            .icon(ui::icon(IconName::Braces, 15.))
                            .label(self.text(tr!("new_snippet")))
                            .on_click(cx.listener(|hosts, _, window, cx| {
                                hosts.snippets.package = None;
                                hosts.open_new_snippet(false, None, window, cx)
                            })),
                    )
                    .child(div().flex_1())
                    .child(
                        ui::icon_button(
                            "search-terminal-snippets",
                            IconName::Search,
                            self.text(tr!("search_snippets")),
                        )
                        .when(!rail.search_open, |button| button.ghost())
                        .on_click(cx.listener(|hosts, _, window, cx| {
                            let rail = &mut hosts.snippets.rail;
                            rail.search_open = !rail.search_open;
                            if rail.search_open {
                                cx.focus_view(&rail.search, window);
                            } else {
                                rail.search.update(cx, |input, cx| {
                                    input.set_value("", window, cx);
                                });
                                if let Some(terminal) = hosts.active_snippet_terminal(cx) {
                                    terminal.read(cx).focus.clone().focus(window, cx);
                                }
                            }
                            cx.notify();
                        })),
                    ),
            )
            .when(rail.search_open, |panel| {
                panel.child(
                    Input::new(&rail.search)
                        .aria_label(self.text(tr!("search_snippets")))
                        .mb_2()
                        .h(px(FIELD_HEIGHT)),
                )
            })
            .child(div().border_t_1().border_color(DIVIDER.rgb()))
            .child(
                ui::vertical_scroll(div().id("terminal-snippet-rail"), &rail.scroll)
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .py_2()
                    .gap_1()
                    .when(empty, |panel| {
                        panel.child(div().p_2().text_color(MUTED.rgb()).child(self.text(
                            if searching {
                                tr!("no_matching_snippets")
                            } else {
                                tr!("empty_snippets")
                            },
                        )))
                    })
                    .children(groups.into_iter().map(|(library, id, name, records)| {
                        self.rail_package((library, id), name, &records, searching, cx)
                    }))
                    .children(
                        ungrouped
                            .into_iter()
                            .filter_map(|(library, record)| self.rail_snippet(library, record, cx)),
                    ),
            )
    }

    fn rail_package(
        &self,
        key: (Library, Uuid),
        name: &str,
        records: &[&Document],
        searching: bool,
        cx: &Context<Self>,
    ) -> Div {
        let expanded = self.snippets.rail.package_expanded(key, searching);
        let (library, id) = key;
        div()
            .flex()
            .flex_col()
            .child(
                Button::new(SharedString::from(format!(
                    "rail-snippet-package-{library:?}-{id}"
                )))
                .ghost()
                .w_full()
                .px_1()
                .h(px(36.))
                .aria_expanded(expanded)
                .accessibility_label(name.to_owned())
                .tooltip(self.text(if expanded {
                    tr!("collapse_snippet_package")
                } else {
                    tr!("expand_snippet_package")
                }))
                .child(
                    div()
                        .flex()
                        .w_full()
                        .items_center()
                        .gap_2()
                        .text_color(MUTED.rgb())
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(div().flex_1().truncate().child(name.to_owned()))
                        .child(
                            div().flex_shrink_0().text_size(px(ui::TEXT_SM)).child(
                                self.text(tr!("snippet_count", count = records.len() as u64)),
                            ),
                        )
                        .child(ui::icon(
                            if expanded {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronRight
                            },
                            13.,
                        )),
                )
                .on_click(cx.listener(move |hosts, _, _, cx| {
                    hosts.snippets.rail.toggle_package(key, searching);
                    cx.notify();
                })),
            )
            .when(expanded, |group| {
                group
                    .when(records.is_empty(), |group| {
                        group.child(
                            div()
                                .p_2()
                                .text_color(MUTED.rgb())
                                .child(self.text(tr!("empty_snippet_package"))),
                        )
                    })
                    .children(
                        records
                            .iter()
                            .filter_map(|record| self.rail_snippet(library, record, cx)),
                    )
            })
    }

    fn rail_snippet(
        &self,
        library: Library,
        record: &Document,
        cx: &Context<Self>,
    ) -> Option<impl IntoElement> {
        let Document::Snippet { id, script, .. } = record else {
            return None;
        };
        Some(self.command_row(
            *id,
            snippet_name(record).to_owned(),
            script.clone(),
            true,
            Some((library, record.clone())),
            cx,
        ))
    }

    pub(super) fn history_rows(&self, in_terminal: bool, cx: &Context<Self>) -> impl IntoElement {
        let history = self.snippets.history.read(cx);
        ui::vertical_scroll(
            div().id("shell-history-rows"),
            &self.snippets.history_scroll,
        )
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .p_3()
        .gap_1()
        .when(history.entries.is_empty(), |panel| {
            panel.child(
                div()
                    .p_2()
                    .text_color(MUTED.rgb())
                    .child(self.text(tr!("empty_shell_history"))),
            )
        })
        .children(history.entries.iter().enumerate().map(|(i, script)| {
            self.command_row(
                Uuid::from_u128(i as u128),
                script.lines().next().unwrap_or("").to_owned(),
                script.clone(),
                in_terminal,
                None,
                cx,
            )
        }))
    }

    fn command_row(
        &self,
        id: Uuid,
        label: String,
        script: String,
        in_terminal: bool,
        record: Option<(Library, Document)>,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let payload = script.clone();
        let paste = script.clone();
        let action = script.clone();
        let run_record = record.clone();
        let paste_record = record.clone();
        let copy_record = record.clone();
        let can_edit = record.is_some();
        let copied = self
            .snippets
            .history_copy
            .as_ref()
            .is_some_and(|(entry, _)| *entry == id);
        let first = script
            .lines()
            .find(|line| !line.trim().is_empty())
            .unwrap_or_default()
            .trim();
        let lines = script
            .trim_end_matches(['\r', '\n'])
            .replace("\r\n", "\n")
            .split(['\r', '\n'])
            .count();
        let preview = ui::visible_text(first, false);
        let show_preview = can_edit && in_terminal;
        let row_id = match &record {
            Some((library, _)) => format!("snippet-command-{library:?}-{id}"),
            None => format!("shell-history-command-{id}"),
        };
        div()
            .id(SharedString::from(row_id))
            .group("snippet-command")
            .flex()
            .flex_col()
            .px_2()
            .py_1()
            .rounded(px(ui::CONTROL_RADIUS))
            .hover(|row| row.bg(SELECTED.rgb()))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .h(px(33.))
                    .when(can_edit, |row| {
                        row.child(ui::icon(IconName::Braces, 14.).text_color(MUTED.rgb()))
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(ui::visible_text(&label, false)),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .opacity(if show_preview { 0.75 } else { 0. })
                            .group_hover("snippet-command", |style| style.opacity(1.))
                            .when(in_terminal, |actions| {
                                actions
                                    .child(
                                        Button::new("snippet-rail-run")
                                            .secondary()
                                            .h(px(22.))
                                            .px_1()
                                            .text_size(px(ui::TEXT_XS))
                                            .label(self.text(tr!("snippet_run")))
                                            .on_click(cx.listener(move |hosts, _, window, cx| {
                                                if let Some(tab) = hosts.shell.active_tab {
                                                    hosts.error = None;
                                                    if let Some((library, document)) = &run_record {
                                                        hosts.use_snippet(
                                                            *library,
                                                            document,
                                                            SnippetAction::Run(Some(tab)),
                                                            window,
                                                            cx,
                                                        );
                                                    } else {
                                                        hosts.run_history_command(
                                                            tab, &action, window, cx,
                                                        );
                                                    }
                                                }
                                            })),
                                    )
                                    .child(
                                        Button::new("snippet-rail-paste")
                                            .secondary()
                                            .h(px(22.))
                                            .px_1()
                                            .text_size(px(ui::TEXT_XS))
                                            .label(self.text(tr!("paste")))
                                            .on_click(cx.listener(move |hosts, _, window, cx| {
                                                if let Some(tab) = hosts.shell.active_tab {
                                                    if let Some((library, document)) = &paste_record
                                                    {
                                                        hosts.use_snippet(
                                                            *library,
                                                            document,
                                                            SnippetAction::Paste(tab),
                                                            window,
                                                            cx,
                                                        );
                                                    } else {
                                                        hosts.paste_in_snippet_tab(
                                                            tab, &paste, window, cx,
                                                        );
                                                    }
                                                }
                                            })),
                                    )
                                    .when_some(copy_record, |actions, (library, document)| {
                                        let copied =
                                            self.snippets.snippet_copy.as_ref().is_some_and(
                                                |(scope, entry, _)| {
                                                    *scope == library && *entry == id
                                                },
                                            );
                                        actions.child(
                                            ui::copy_button(
                                                "copy-rail-snippet",
                                                copied,
                                                self.text(tr!("copy")),
                                                &self.messages,
                                            )
                                            .on_click(
                                                cx.listener(move |hosts, _, window, cx| {
                                                    hosts.use_snippet(
                                                        library,
                                                        &document,
                                                        SnippetAction::Copy,
                                                        window,
                                                        cx,
                                                    );
                                                }),
                                            ),
                                        )
                                    })
                            })
                            .when(!in_terminal, |actions| {
                                actions.child(
                                    ui::icon_button(
                                        "copy-history-command",
                                        if copied {
                                            IconName::Check
                                        } else {
                                            IconName::Copy
                                        },
                                        self.text(if copied { tr!("copied") } else { tr!("copy") }),
                                    )
                                    .ghost()
                                    .on_click(cx.listener(
                                        move |hosts, _, _, cx| {
                                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                                payload.clone(),
                                            ));
                                            hosts.snippets.history_copy = Some((
                                                id,
                                                ui::copy_feedback(cx, |hosts| {
                                                    hosts.snippets.history_copy = None
                                                }),
                                            ));
                                        },
                                    )),
                                )
                            })
                            .child(
                                ui::icon_button(
                                    "edit-or-save-command",
                                    if can_edit {
                                        IconName::Pencil
                                    } else {
                                        IconName::Plus
                                    },
                                    self.text(if can_edit {
                                        tr!("edit")
                                    } else {
                                        tr!("snippet_save_command")
                                    }),
                                )
                                .ghost()
                                .on_click(cx.listener(
                                    move |hosts, _, window, cx| {
                                        if let Some((library, document)) = &record {
                                            hosts.open_snippet_editor(
                                                *library,
                                                document.clone(),
                                                window,
                                                cx,
                                            );
                                        } else {
                                            hosts.open_new_snippet(
                                                false,
                                                Some(script.clone()),
                                                window,
                                                cx,
                                            );
                                        }
                                    },
                                )),
                            ),
                    ),
            )
            .when(show_preview, |row| {
                row.child(
                    div()
                        .pb_2()
                        .truncate()
                        .font_family(cx.theme().mono_font_family.clone())
                        .text_size(px(ui::TEXT_SM))
                        .text_color(MUTED.rgb())
                        .child(if lines > 1 {
                            format!(
                                "{preview}  ·  {}",
                                self.text(tr!("snippet_preview_lines", count = lines as u64))
                            )
                        } else {
                            preview
                        }),
                )
            })
    }

    pub(super) fn run_button(
        &self,
        library: Library,
        document: Document,
        valid: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let targets = matches!(&document, Document::Snippet { targets, .. } if !targets.is_empty());
        let button = Button::new("run-snippet")
            .primary()
            .flex_1()
            .label(self.text(tr!("snippet_run")));
        if targets {
            return button
                .disabled(!valid)
                .on_click(cx.listener(move |hosts, _, window, cx| {
                    hosts.flush_snippet(cx);
                    hosts.use_snippet(library, &document, SnippetAction::Run(None), window, cx);
                }))
                .into_any_element();
        }
        let open: Vec<_> = self
            .shell
            .tabs
            .iter()
            .filter(|tab| {
                tab.snippet_terminal(cx)
                    .is_some_and(|terminal| terminal.read(cx).can_run_snippet())
            })
            .map(|tab| (tab.id, tab.name.clone()))
            .collect();
        let weak = cx.weak_entity();
        button
            .disabled(!valid || open.is_empty())
            .dropdown_menu(move |menu, _, _| {
                open.iter().fold(menu.min_w(px(190.)), |menu, (id, label)| {
                    let id = *id;
                    let weak = weak.clone();
                    let document = document.clone();
                    menu.item(
                        PopupMenuItem::new(label.clone()).on_click(move |_, window, cx| {
                            let _ = weak.update(cx, |hosts, cx| {
                                hosts.flush_snippet(cx);
                                hosts.use_snippet(
                                    library,
                                    &document,
                                    SnippetAction::Run(Some(id)),
                                    window,
                                    cx,
                                );
                            });
                        }),
                    )
                })
            })
            .into_any_element()
    }
}
