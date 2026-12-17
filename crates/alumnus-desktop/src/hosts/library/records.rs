use crate::{
    appearance::Appearance,
    library_usage::{Page, Sort},
};
use gpui::{Anchor, App, Div, FontWeight, Pixels, SharedString, Window, div, prelude::*, px};
use gpui_component::{
    Disableable as _, Side,
    button::{Button, ButtonVariants as _},
    input::Input,
    menu::{ContextMenuExt as _, DropdownMenu as _},
};
use gpui_kit_assets::IconName;

use crate::hosts::{
    Hosts, Library, Scope, Workspace, context_menu::RecordMenuTarget, quick_connect,
};
use crate::{
    tr,
    ui::{self, DIVIDER, MUTED, SELECTED, SURFACE},
};
use alumnus_sync_protocol::{Document, EntityKind};

impl Hosts {
    pub(in crate::hosts) fn library_ready(&self) -> bool {
        self.shell.workspace == Workspace::Hosts
    }

    pub(in crate::hosts) fn begin_first_host(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.pending
            || self.library_store.database.is_none()
            || !self.library_ready()
            || self.editor.is_some()
        {
            return;
        }
        let value = self.first_host.read(cx).value();
        let host = value.trim();
        if host.is_empty() {
            cx.focus_view(&self.first_host, window);
            return;
        }
        self.new_profile(host.to_owned(), window, cx);
        if self.editor.is_some() {
            self.first_host
                .update(cx, |input, cx| input.set_value("", window, cx));
        }
    }

    pub(in crate::hosts) fn matching_profiles(&self, cx: &App) -> Vec<(Library, &Document)> {
        let query = self.search.read(cx).value().trim().to_lowercase();
        let mut profiles: Vec<_> = self
            .filtered_documents()
            .filter(|(library, record)| {
                let Document::Profile { group_id, tags, .. } = record else {
                    return false;
                };
                let within_scope = match self.scope {
                    Scope::All => true,
                    Scope::Group(group_library, id) => {
                        *library == group_library && *group_id == Some(id)
                    }
                };
                within_scope
                    && self.tag_filter.read(cx).matches(tags)
                    && crate::hosts::profile_search::matches_profile_or_group(
                        record,
                        self.library_documents(*library),
                        &query,
                    )
            })
            .collect();
        Sort::new(&self.appearance, Page::Hosts, cx).by(
            &mut profiles,
            |(_, record)| match record {
                Document::Profile { name, .. } | Document::Group { name, .. } => {
                    name.to_lowercase()
                }
                _ => String::new(),
            },
            |(library, record)| library.usage_item(record.key()),
        );
        profiles
    }

    pub(in crate::hosts) fn submit_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.library_ready() || self.library_store.database.is_none() || self.pending {
            return;
        }
        let search = self.search.read(cx).value();
        let query = search.trim();
        if query.is_empty() {
            return;
        }
        if let [(library, profile)] = self.matching_profiles(cx).as_slice() {
            let profile = (*profile).clone();
            self.open_session(*library, &profile, window, cx);
        } else if let Some(target) = quick_connect::parse(query) {
            self.open_target(target, window, cx);
        }
    }

    pub(super) fn toolbar(
        &self,
        has_single_match: bool,
        can_probe: bool,
        can_select: bool,
        narrow: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let search = self.search.read(cx).value();
        let query = search.trim();
        let ready = !self.pending && self.library_store.database.is_some();
        let can_create = ready
            && match self.scope {
                Scope::All => true,
                Scope::Group(library, _) => self.cloud.can_write(library),
            };
        let can_connect = ready
            && self.selection.is_none()
            && !query.is_empty()
            && (has_single_match || quick_connect::parse(query).is_some());
        let group = self.documents().find(|(library, document)| {
            matches!(document, Document::Group { id, .. } if self.scope == Scope::Group(*library, *id))
        });
        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .bg(SURFACE.rgb())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .mx_2()
                    .mt_2()
                    .h(px(crate::ui::FIELD_HEIGHT))
                    .rounded(px(crate::ui::CONTROL_RADIUS))
                    .bg(SELECTED.rgb())
                    .child(
                        Input::new(&self.search)
                            .aria_label(self.text(tr!("search_connections")))
                            .appearance(false)
                            .h(px(crate::ui::FIELD_HEIGHT))
                            .min_w_0()
                            .flex_1(),
                    )
                    .child(
                        Button::new("quick-connect")
                            .label(self.text(tr!("connect")))
                            .primary()
                            .h(px(26.))
                            .mr_2()
                            .disabled(!can_connect)
                            .when(!can_connect, |button| {
                                button
                                    .bg(ui::QUICK_CONNECT_DISABLED_BG.rgb())
                                    .text_color(ui::QUICK_CONNECT_DISABLED_TEXT.rgb())
                            })
                            .on_click(
                                cx.listener(|this, _, window, cx| this.submit_search(window, cx)),
                            ),
                    ),
            )
            .children(
                self.selection
                    .as_ref()
                    .map(|selection| self.selection_toolbar(selection, cx)),
            )
            .when(self.selection.is_none(), |toolbar| {
                toolbar.child(
                    ui::library_toolbar()
                        .h_auto()
                        .min_h(px(ui::TOOLBAR_HEIGHT))
                        .flex_wrap()
                        .content_center()
                        .gap_2()
                        .py_2()
                        .child(self.new_host_actions(can_create, ready, cx))
                        .child(
                            Button::new("open-local-terminal")
                                .label(self.text(tr!("open_local_terminal")))
                                .icon(ui::icon(IconName::SquareTerminal, 15.))
                                .ghost()
                                .h(px(ui::BUTTON_HEIGHT))
                                .disabled(!self.appearance.read(cx).local_terminal_ready())
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_local_terminal(window, cx);
                                })),
                        )
                        .child(
                            Button::new("open-serial")
                                .label(self.text(tr!("serial")))
                                .icon(ui::icon(crate::hosts::serial::SERIAL_ICON, 15.))
                                .ghost()
                                .h(px(ui::BUTTON_HEIGHT))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_serial_setup(window, cx);
                                })),
                        )
                        .child(
                            Button::new("probe-hosts")
                                .label(self.text(tr!("probe_hosts")))
                                .icon(ui::icon(IconName::Network, 15.))
                                .ghost()
                                .h(px(ui::BUTTON_HEIGHT))
                                .disabled(!ready || !can_probe)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_probe(window, cx);
                                })),
                        )
                        .when(group.is_some(), |toolbar| {
                            toolbar.child(
                                ui::icon_button(
                                    "all-groups",
                                    IconName::ArrowLeft,
                                    self.text(tr!("host_chain_back")),
                                )
                                .ghost()
                                .on_click(cx.listener(
                                    |this, _, window, cx| {
                                        if let Scope::Group(library, id) = this.scope
                                            && let Some(parent) = this
                                                .library_documents(library)
                                                .iter()
                                                .find(|record| {
                                                    record.key().id == id
                                                        && record.key().kind == EntityKind::Group
                                                })
                                                .and_then(Document::parent_group)
                                            && this
                                                .groups(library)
                                                .any(|(group, _)| group == parent)
                                        {
                                            this.open_group(library, parent, window, cx);
                                            return;
                                        }
                                        this.open_new_inspector(window, cx, |this, _, cx| {
                                            this.close_editor(cx);
                                            this.scope = Scope::All;
                                            cx.notify();
                                        });
                                    },
                                )),
                            )
                        })
                        .children(group.map(|(library, group)| {
                            let group = group.clone();
                            ui::icon_button(
                                "edit-group",
                                if self.cloud.can_write(library) {
                                    IconName::Pencil
                                } else {
                                    IconName::Eye
                                },
                                if self.cloud.can_write(library) {
                                    self.text(tr!("edit_group"))
                                } else {
                                    self.text(tr!("view_details"))
                                },
                            )
                            .ghost()
                            .disabled(!ready)
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    this.begin_edit(group.clone(), library, true, window, cx)
                                },
                            ))
                        }))
                        .child(div().flex_1())
                        .when(can_select, |toolbar| {
                            let label = self.text(tr!("select_hosts"));
                            toolbar.child(
                                (if narrow {
                                    ui::icon_button("select-hosts", IconName::ListChecks, label)
                                } else {
                                    Button::new("select-hosts")
                                        .icon(ui::icon(IconName::ListChecks, 15.))
                                        .label(label)
                                })
                                .ghost()
                                .h(px(crate::ui::BUTTON_HEIGHT))
                                .disabled(!ready)
                                .on_click(cx.listener(
                                    |this, _, window, cx| {
                                        this.begin_host_selection(window, cx);
                                    },
                                )),
                            )
                        })
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .flex_shrink_0()
                                .ml_auto()
                                .gap_2()
                                .child(self.layout_menu(cx))
                                .child(crate::hosts::tag_filter::TagFilter::menu(
                                    &self.tag_filter,
                                    "filter-host-tags",
                                    crate::hosts::profile_search::tags(
                                        self.filtered_documents().map(|(_, doc)| doc),
                                    ),
                                    ready,
                                    cx,
                                ))
                                .child(Appearance::sort_button(&self.appearance, Page::Hosts, cx))
                                .child(self.vault_filter_menu(ready, cx)),
                        ),
                )
            })
            .when(self.cloud.connected(), |toolbar| {
                toolbar.child(
                    div()
                        .mx_3()
                        .pb_2()
                        .border_t_1()
                        .border_color(DIVIDER.rgb())
                        .pt_2()
                        .child(self.cloud_toolbar(cx)),
                )
            })
    }

    fn layout_menu(&self, cx: &Context<Self>) -> impl IntoElement {
        let list_view = self.list_view;
        let hosts = cx.entity().downgrade();
        let layouts = [
            (
                false,
                IconName::LayoutGrid,
                self.text(tr!("hosts_layout_grid")),
            ),
            (true, IconName::List, self.text(tr!("hosts_layout_list"))),
        ];
        ui::icon_button(
            "host-layout",
            if list_view {
                IconName::List
            } else {
                IconName::LayoutGrid
            },
            self.text(tr!("hosts_layout")),
        )
        .ghost()
        .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
            layouts.iter().fold(
                menu.min_w(px(160.)).check_side(Side::Right),
                |menu, (list, icon, label)| {
                    let list = *list;
                    let hosts = hosts.clone();
                    menu.item(
                        ui::popup_menu_item(label.clone(), *icon)
                            .checked(list == list_view)
                            .on_click(move |_, _, cx| {
                                let _ = hosts.update(cx, |hosts, cx| {
                                    hosts.list_view = list;
                                    cx.notify();
                                });
                            }),
                    )
                },
            )
        })
    }

    pub(super) fn connections(&self, narrow: bool, cx: &Context<Self>) -> impl IntoElement {
        let inset = ui::record_list_inset(narrow);
        let profiles = self.matching_profiles(cx);
        let starred = self.library_store.starred_profiles(self.scope, &profiles);
        let query = self.search.read(cx).value();
        let needle = query.trim().to_lowercase();
        let mut groups: Vec<_> = self
            .filtered_documents()
            .filter_map(|(library, document)| match document {
                Document::Group {
                    name, parent_id, ..
                } if name.to_lowercase().contains(&needle)
                    && match self.scope {
                        Scope::All => parent_id.is_none() || !needle.is_empty(),
                        Scope::Group(scope, parent) => {
                            library == scope && *parent_id == Some(parent)
                        }
                    } =>
                {
                    Some((library, document, name.as_str()))
                }
                _ => None,
            })
            .collect();
        Sort::new(&self.appearance, Page::Hosts, cx)
            .with_members(self.filtered_documents())
            .by(
                &mut groups,
                |(_, _, name)| name.to_lowercase(),
                |(library, record, _)| library.usage_item(record.key()),
            );
        let title = match self.scope {
            Scope::Group(library, id) => self
                .groups(library)
                .find(|(group, _)| *group == id)
                .map(|(_, name)| name.to_owned())
                .unwrap_or_default(),
            Scope::All => self.text(tr!("hosts")),
        };
        let empty = if self.pending && self.library_store.database.is_none() {
            div()
                .px(inset)
                .py_2()
                .child(ui::loading(self.text(tr!("loading_connections")), cx))
                .into_any_element()
        } else if profiles.is_empty()
            && groups.is_empty()
            && self.scope == Scope::All
            && query.trim().is_empty()
            && !self.tag_filter.read(cx).is_active()
            && self.vault_filter.is_none()
            && self.editor.is_none()
            && self.library_store.database.is_some()
        {
            self.empty_library(cx).into_any_element()
        } else {
            let heading = |label: String| {
                div()
                    .when(self.list_view, |heading| heading.px(inset))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(label)
            };
            let host_rows =
                |profiles: &[(Library, &Document)]| {
                    ui::record_rows(self.list_view).children(profiles.iter().filter_map(
                        |(library, record)| self.host_card(*library, record, inset, cx),
                    ))
                };
            div()
                .flex()
                .flex_col()
                .gap_4()
                .when(!self.list_view, |list| list.px(inset))
                .pt(px(18.))
                .pb_4()
                .when(!starred.is_empty(), |list| {
                    list.child(heading(self.text(tr!("starred_hosts"))))
                        .child(host_rows(&starred).id("starred-hosts"))
                })
                .when(!groups.is_empty(), |list| {
                    list.child(heading(self.text(tr!("groups")))).child(
                        ui::record_rows(self.list_view)
                            .when(!self.list_view, |rows| rows.mb_3())
                            .children(groups.into_iter().map(|(library, record, name)| {
                                self.group_card(library, record, name, inset, cx)
                            })),
                    )
                })
                .child(heading(title))
                .when(
                    profiles.is_empty()
                        && (!needle.is_empty()
                            || self.tag_filter.read(cx).is_active()
                            || self.vault_filter.is_some()),
                    |list| {
                        list.child(
                            div()
                                .when(self.list_view, |message| message.px(inset))
                                .text_color(MUTED.rgb())
                                .child(if self.vault_filter.is_some() {
                                    self.text(tr!("no_connections_in_vault_filter"))
                                } else {
                                    self.text(tr!("no_matching_connections"))
                                }),
                        )
                    },
                )
                .child(host_rows(&profiles))
                .into_any_element()
        };
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .child(
                self.toolbar(
                    profiles.len() == 1,
                    profiles.iter().any(|(_, doc)| doc.ssh_enabled()),
                    profiles
                        .iter()
                        .any(|(library, _)| self.can_select_hosts(*library)),
                    narrow,
                    cx,
                ),
            )
            .child(
                ui::vertical_scroll(div().id("host-cards"), &self.shell.library_scroll)
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .child(empty),
            )
    }

    fn empty_library(&self, cx: &Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_1()
            .items_center()
            .justify_center()
            .p_4()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .w(px(386.))
                    .max_w_full()
                    .gap_3()
                    .child(
                        ui::host_icon(60., true)
                            .border_1()
                            .border_color(DIVIDER.rgb())
                            .mb_4(),
                    )
                    .child(
                        div()
                            .text_size(px(crate::ui::TEXT_LG))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(self.text(tr!("create_host"))),
                    )
                    .child(
                        div()
                            .text_center()
                            .text_color(MUTED.rgb())
                            .mb_2()
                            .child(self.text(tr!("create_host_description"))),
                    )
                    .child(
                        Input::new(&self.first_host)
                            .aria_label(self.text(tr!("first_host_placeholder")))
                            .h(px(crate::ui::FIELD_HEIGHT))
                            .disabled(self.pending),
                    )
                    .child(
                        Button::new("continue-create-host")
                            .label(self.text(tr!("submit_authentication")))
                            .primary()
                            .w_full()
                            .h(px(crate::ui::FIELD_HEIGHT))
                            .mt_2()
                            .disabled(self.pending)
                            .on_click(
                                cx.listener(|this, _, window, cx| {
                                    this.begin_first_host(window, cx)
                                }),
                            ),
                    ),
            )
    }

    fn group_card(
        &self,
        library: Library,
        record: &Document,
        name: &str,
        inset: Pixels,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let id = record.key().id;
        let button = self.group_card_button(
            Button::new(SharedString::from(format!("group-card-{library:?}-{id}"))),
            library,
            id,
            name,
        );
        self.editable_card_frame(
            library,
            button.on_click(
                cx.listener(move |this, _, window, cx| this.open_group(library, id, window, cx)),
            ),
            record.clone(),
            self.text(tr!("edit_group")),
            inset,
            cx,
        )
    }

    pub(in crate::hosts) fn group_card_button(
        &self,
        button: Button,
        library: Library,
        id: uuid::Uuid,
        name: &str,
    ) -> Button {
        let count = self
            .group_members(library, id)
            .filter(|record| matches!(record, Document::Profile { .. }))
            .count();
        let summary = self.text(tr!("group_host_count", count = count as u64));
        button
            .accessibility_label(name.to_owned())
            .child(ui::record_card_content(
                record_icon_name(library, EntityKind::Group),
                name.to_owned(),
                Some(self.vault_summary(library, summary)),
            ))
    }

    pub(in crate::hosts) fn open_group(
        &mut self,
        library: Library,
        id: uuid::Uuid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.pending || !self.groups(library).any(|(group, _)| group == id) {
            return;
        }
        self.open_new_inspector(window, cx, move |hosts, window, cx| {
            hosts.close_editor(cx);
            hosts.selection = None;
            hosts.scope = Scope::Group(library, id);
            hosts
                .search
                .update(cx, |input, cx| input.set_value("", window, cx));
            hosts.focus.focus(window, cx);
            cx.notify();
        });
    }

    fn host_card(
        &self,
        library: Library,
        record: &Document,
        inset: Pixels,
        cx: &Context<Self>,
    ) -> Option<impl IntoElement> {
        let key = record.key();
        let id = key.id;
        let selected = self
            .selection
            .as_ref()
            .map(|_| self.is_host_selected(library, id));
        let button = self.host_card_button(
            Button::new(SharedString::from(format!("host-card-{library:?}-{id}"))),
            library,
            record,
            selected,
            cx,
        )?;
        let profile = record.clone();
        Some(self.editable_card_frame(
            library,
            button.on_click(
                cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                    let modifiers = event.modifiers();
                    if this.selection.is_some()
                        || (modifiers.control || modifiers.platform)
                            && this.can_select_hosts(library)
                    {
                        this.toggle_host_selection(library, id, window, cx);
                    } else if event.click_count() >= 2 {
                        this.open_session(library, &profile, window, cx);
                    } else {
                        this.selected_host = Some((library, key));
                        cx.notify();
                    }
                }),
            ),
            record.clone(),
            self.text(tr!("edit_connection")),
            inset,
            cx,
        ))
    }

    pub(in crate::hosts) fn host_card_button(
        &self,
        button: Button,
        library: Library,
        record: &Document,
        selected: Option<bool>,
        cx: &App,
    ) -> Option<Button> {
        let Document::Profile {
            name,
            host,
            port,
            username,
            tags,
            terminal,
            ..
        } = record
        else {
            return None;
        };
        let defaults = self.profile_group_defaults(library, record);
        let port = super::super::group_settings::profile_port(*port, &defaults);
        let username = if username.is_empty() || record.prefers_group_credentials() {
            self.inherited_identity(library, defaults.identity, "", cx)
                .map_or(username.as_str(), |identity| identity.username.as_str())
        } else {
            username.as_str()
        };
        let platform = self
            .library_store
            .database
            .as_ref()
            .and_then(|store| store.remote_platform(host, port))
            .map(super::super::platform::PlatformBadge::from);
        let storage = match library {
            Library::Local => self.text(tr!("host_card_local")),
            Library::Cloud(_) => {
                library.with_account_label(self, self.text(tr!("host_card_personal")))
            }
            Library::Team(_, _) => library.label(self),
        };
        let summary = if terminal.ssh_disabled {
            if terminal.telnet.is_some() {
                format!("Telnet · {storage}")
            } else {
                self.text(tr!("no_protocol"))
            }
        } else if username.is_empty() {
            self.text(tr!("host_card_storage", storage = storage.as_str()))
        } else {
            self.text(tr!(
                "host_card_user_storage",
                username = username,
                storage = storage.as_str()
            ))
        };
        let endpoint = self.text(tr!(
            "ssh_endpoint",
            host = host.as_str(),
            port = port.to_string()
        ));
        let (summary, endpoint) = match terminal.telnet {
            Some(settings) => {
                let telnet = format!(
                    "Telnet {}",
                    alumnus_sync_protocol::host_port(host, settings.port)
                );
                if terminal.ssh_disabled {
                    (summary, telnet)
                } else {
                    (
                        format!("Telnet · {summary}"),
                        format!("{endpoint} · {telnet}"),
                    )
                }
            }
            None if terminal.ssh_disabled => (summary, host.clone()),
            None => (summary, endpoint),
        };
        let tooltip = self.text(tr!(
            "vault_record_summary",
            summary = endpoint.as_str(),
            vault = storage.as_str()
        ));
        let (summary, tooltip) = if tags.is_empty() {
            (summary, tooltip)
        } else {
            let labels = tags.join(", ");
            let with_tags = |summary: &str| {
                self.text(tr!(
                    "host_summary_tags",
                    summary = summary,
                    tags = labels.as_str()
                ))
            };
            (with_tags(&summary), with_tags(&tooltip))
        };
        let tooltip = if let Some(badge) = &platform {
            self.text(tr!(
                "host_platform_details",
                platform = badge.label,
                details = tooltip.as_str()
            ))
        } else {
            tooltip
        };
        Some(
            button
                .accessibility_label(name.clone())
                .tooltip(tooltip)
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap_3()
                        .when_some(selected, |row, selected| {
                            row.child(self.selection_mark(selected))
                        })
                        .child(platform.map_or_else(
                            || record_icon(library, EntityKind::Profile),
                            super::super::platform::PlatformBadge::icon,
                        ))
                        .child(ui::record_labels(name.clone(), summary)),
                ),
        )
    }

    pub(in crate::hosts) fn vault_summary(&self, library: Library, summary: String) -> String {
        match library {
            Library::Local => summary,
            library => self.text(tr!(
                "vault_record_summary",
                summary = summary.as_str(),
                vault = library.label(self)
            )),
        }
    }

    fn editable_card_frame(
        &self,
        library: Library,
        card: Button,
        record: Document,
        label: String,
        inset: Pixels,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let id = record.key().id;
        let menu = RecordMenuTarget::new(cx.entity().downgrade(), library, record.key());
        let target = self
            .delete
            .and_then(|request| request.highlighted)
            .or_else(|| {
                self.open_record_menu
                    .as_ref()
                    .and_then(|menu| menu.target())
            })
            .or(self.selected_host);
        let is_host = matches!(record, Document::Profile { .. });
        let selected = (is_host && self.is_host_selected(library, id))
            || match target {
                Some(target) => target == (library, record.key()),
                None => {
                    self.show_details
                        && self.editor.as_ref().is_some_and(|editor| {
                            editor.library == library && editor.key == record.key()
                        })
                }
            };
        let kind = if matches!(record, Document::Group { .. }) {
            "group"
        } else {
            "host"
        };
        let frame = ui::editable_record_frame(
            SharedString::from(format!("editable-card-frame-{kind}-{library:?}-{id}")),
            self.list_view,
            inset,
            selected,
            !self.pending,
        );
        let frame = self
            .membership_card(frame, library, &record, cx)
            .child(
                ui::record_card_button(card, self.list_view, selected, cx)
                    .disabled(self.pending || (is_host && !self.selection_allows(library))),
            )
            .when(self.selection.is_none(), |frame| {
                frame
                    .when(is_host, |frame| {
                        frame.child(self.star_action(library, id, cx))
                    })
                    .child(ui::record_edit_action(
                        self.list_view,
                        label,
                        !self.pending,
                        cx.listener(move |this, _, window, cx| {
                            this.edit_record_card(library, &record, window, cx)
                        }),
                    ))
            })
            .font_weight(FontWeight::SEMIBOLD);
        if self.selection.is_some() {
            frame.into_any_element()
        } else {
            frame
                .context_menu(move |popup, window, cx| menu.build(popup, window, cx))
                .into_any_element()
        }
    }

    pub(in crate::hosts) fn edit_record_card(
        &mut self,
        library: Library,
        record: &Document,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .editor
            .as_ref()
            .is_none_or(|editor| editor.library != library || editor.key != record.key())
        {
            self.begin_edit(record.clone(), library, true, window, cx);
        } else {
            self.selected_host = None;
            self.show_details = true;
            cx.notify();
        }
    }
}

fn record_icon(library: Library, kind: EntityKind) -> Div {
    ui::record_icon(
        record_icon_name(library, kind),
        ui::RECORD_ICON_SIZE,
        ui::ICON_ACCENT_BG,
    )
}

pub(in crate::hosts) fn record_icon_name(library: Library, kind: EntityKind) -> IconName {
    match (library, kind) {
        (Library::Cloud(_) | Library::Team(_, _), _) => IconName::Cloud,
        (Library::Local, EntityKind::Group) => IconName::LayoutGrid,
        (Library::Local, EntityKind::Profile | EntityKind::Credential) => IconName::Server,
        (Library::Local, EntityKind::Snippet) => IconName::Braces,
        (Library::Local, EntityKind::SnippetPackage) => IconName::Package,
        (Library::Local, EntityKind::ForwardingRule) => IconName::ArrowLeftRight,
    }
}
