use std::collections::HashMap;

use alumnus_sync_protocol::group_ancestors;
use gpui::{
    Anchor, App, Div, Entity, FontWeight, ScrollStrategy, Subscription, UniformListScrollHandle,
    WeakEntity, Window, div, prelude::*, px, uniform_list,
};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    input::{Input, InputEvent, InputState},
    menu::{DropdownMenu as _, PopupMenu},
    scroll::ScrollableElement as _,
};
use gpui_kit_assets::IconName;

use super::{
    Document, EntityKey, Hosts, Library, Uuid, group_settings,
    platform::PlatformBadge,
    sftp::{Destination, Side},
};
use crate::{
    hosts::{profile_search, tag_filter::TagFilter},
    tr, ui,
};

pub(super) struct Picker {
    input: Entity<InputState>,
    vault: Option<Library>,
    group: Option<(Library, Uuid)>,
    tags: Entity<TagFilter>,
    scroll: UniformListScrollHandle,
    _search: Subscription,
    _tags: Subscription,
}

#[derive(Clone, Copy)]
pub(super) enum PickerTarget {
    Sftp(Side),
    KeyExport,
}

impl Picker {
    pub(super) fn focus(&self, window: &mut Window, cx: &mut Context<Hosts>) {
        cx.focus_view(&self.input, window);
    }

    fn query(&self, cx: &App) -> String {
        self.input.read(cx).value().trim().to_lowercase()
    }

    fn direct_children(&self, cx: &App) -> bool {
        self.query(cx).is_empty() && !self.tags.read(cx).is_active()
    }

    fn in_vault(&self, library: Library) -> bool {
        self.vault.is_none_or(|vault| vault == library)
    }

    fn in_group(&self, library: Library, record: &Document) -> bool {
        self.group.map(|(_, id)| id) == record.parent_group()
            && self.group.is_none_or(|(scope, _)| scope == library)
    }

    fn reset_scroll(&self) {
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
    }

    fn set_vault(&mut self, vault: Option<Library>, cx: &mut App) {
        self.vault = vault;
        self.group = None;
        self.tags.update(cx, TagFilter::clear);
        self.reset_scroll();
    }
}

enum Row {
    Heading(String),
    Group {
        library: Library,
        id: Uuid,
        name: String,
        count: String,
    },
    Host {
        library: Library,
        key: EntityKey,
        name: String,
        tags: String,
        badge: Option<PlatformBadge>,
    },
}

impl Row {
    fn render(&self, target: PickerTarget, index: usize, hosts: &WeakEntity<Hosts>) -> Div {
        let row = div().h(px(62.)).px_5().w_full().flex().items_center();
        let (name, detail, icon) = match self {
            Self::Heading(label) => {
                return row
                    .pl(px(30.))
                    .font_weight(FontWeight::BOLD)
                    .child(label.clone());
            }
            Self::Group { name, count, .. } => (
                name,
                count,
                ui::record_icon(
                    IconName::LayoutGrid,
                    ui::RECORD_ICON_SIZE,
                    ui::ICON_ACCENT_BG,
                ),
            ),
            Self::Host {
                name, tags, badge, ..
            } => (
                name,
                tags,
                badge.map_or_else(
                    || ui::record_icon(IconName::Server, ui::RECORD_ICON_SIZE, ui::ICON_ACCENT_BG),
                    PlatformBadge::icon,
                ),
            ),
        };
        let group = match self {
            Self::Group { library, id, .. } => Some((*library, *id)),
            _ => None,
        };
        let host = match self {
            Self::Host { library, key, .. } => Some((*library, *key)),
            _ => None,
        };
        let hosts = hosts.clone();
        row.child(
            Button::new(("sftp-picker-record", index))
                .ghost()
                .w_full()
                .h(px(58.))
                .px_2()
                .accessibility_label(name.clone())
                .child(
                    div()
                        .flex()
                        .w_full()
                        .min_w_0()
                        .items_center()
                        .gap_3()
                        .child(icon)
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .min_w_0()
                                .text_left()
                                .child(
                                    div()
                                        .truncate()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(name.clone()),
                                )
                                .when(!detail.is_empty(), |item| {
                                    item.child(
                                        div()
                                            .truncate()
                                            .text_size(px(ui::TEXT_SM))
                                            .text_color(ui::MUTED.rgb())
                                            .child(detail.clone()),
                                    )
                                }),
                        ),
                )
                .on_click(move |_, window, cx| {
                    let _ = hosts.update(cx, |hosts, cx| {
                        if let Some((library, key)) = host {
                            hosts.choose_picker_host(target, library, key, window, cx);
                        } else if let Some(picker) = hosts.connection_picker_mut(target) {
                            picker.group = group;
                            picker.reset_scroll();
                            cx.notify();
                        }
                    });
                }),
        )
    }
}

impl Hosts {
    pub(super) fn new_connection_picker(
        &self,
        target: PickerTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Picker {
        let input =
            cx.new(|cx| InputState::new(window, cx).placeholder(self.text(tr!("sftp_search"))));
        let search = cx.subscribe_in(
            &input,
            window,
            move |hosts, _, event, window, cx| match event {
                InputEvent::Change => {
                    if let Some(picker) = hosts.connection_picker(target) {
                        picker.reset_scroll();
                    }
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => {
                    if let Some(picker) = hosts.connection_picker(target)
                        && !picker.query(cx).is_empty()
                        && let [(library, document)] = hosts.picker_profiles(picker, cx).as_slice()
                    {
                        let (library, key) = (*library, document.key());
                        hosts.choose_picker_host(target, library, key, window, cx);
                    }
                }
                _ => {}
            },
        );
        let tags = cx.new(|cx| TagFilter::new(self.messages.clone(), window, cx));
        let tag_updates = cx.observe(&tags, move |hosts, _, cx| {
            if let Some(picker) = hosts.connection_picker(target) {
                picker.reset_scroll();
            }
            cx.notify();
        });
        Picker {
            input,
            vault: None,
            group: None,
            tags,
            scroll: UniformListScrollHandle::new(),
            _search: search,
            _tags: tag_updates,
        }
    }

    fn connection_picker(&self, target: PickerTarget) -> Option<&Picker> {
        match target {
            PickerTarget::Sftp(side) => self.sftp[side].picker.as_ref(),
            PickerTarget::KeyExport => self
                .key_export
                .as_ref()
                .filter(|panel| panel.picker_open)?
                .picker
                .as_ref(),
        }
    }

    fn connection_picker_mut(&mut self, target: PickerTarget) -> Option<&mut Picker> {
        match target {
            PickerTarget::Sftp(side) => self.sftp[side].picker.as_mut(),
            PickerTarget::KeyExport => self
                .key_export
                .as_mut()
                .filter(|panel| panel.picker_open)?
                .picker
                .as_mut(),
        }
    }

    fn choose_picker_host(
        &mut self,
        target: PickerTarget,
        library: Library,
        key: EntityKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match target {
            PickerTarget::Sftp(side) => {
                self.choose_sftp_destination(side, Destination::Host(library, key), window, cx)
            }
            PickerTarget::KeyExport => self.choose_key_export_host(library, key.id, cx),
        }
    }

    fn picker_back(&mut self, target: PickerTarget, window: &mut Window, cx: &mut Context<Self>) {
        let parent = self.connection_picker(target)
            .and_then(|picker| picker.group)
            .map(|(library, id)| {
                self.library_documents(library)
                    .iter()
                    .find(|document| matches!(document, Document::Group { id: group, .. } if *group == id))
                    .and_then(Document::parent_group)
                    .map(|parent| (library, parent))
            });
        if let Some(parent) = parent
            && let Some(picker) = self.connection_picker_mut(target)
        {
            picker.group = parent;
            picker.reset_scroll();
            cx.notify();
        } else {
            match target {
                PickerTarget::Sftp(side) => self.close_sftp_picker(side, window, cx),
                PickerTarget::KeyExport => self.close_key_export_picker(cx),
            }
        }
    }

    fn picker_profiles(&self, picker: &Picker, cx: &App) -> Vec<(Library, &Document)> {
        let query = picker.query(cx);
        self.documents()
            .filter(|(library, record)| {
                let Document::Profile { tags, group_id, .. } = record else {
                    return false;
                };
                let ancestors = || group_ancestors(self.library_documents(*library), *group_id);
                record.ssh_enabled()
                    && picker.in_vault(*library)
                    && picker.group.is_none_or(|(selected, id)| {
                        *library == selected && ancestors().any(|group| group.key().id == id)
                    })
                    && picker.tags.read(cx).matches(tags)
                    && profile_search::matches_profile_or_group(
                        record,
                        self.library_documents(*library),
                        &query,
                    )
            })
            .collect()
    }

    fn picker_rows(&self, picker: &Picker, cx: &App) -> Vec<Row> {
        let profiles = self.picker_profiles(picker, cx);
        let mut host_counts = HashMap::new();
        for (library, profile) in &profiles {
            for group in group_ancestors(self.library_documents(*library), profile.parent_group()) {
                *host_counts
                    .entry((*library, group.key().id))
                    .or_insert(0u64) += 1;
            }
        }
        let direct = picker.direct_children(cx);
        let query = picker.query(cx);
        let mut groups: Vec<_> = self
            .documents()
            .filter_map(|(library, document)| {
                let Document::Group { id, name, .. } = document else {
                    return None;
                };
                let count = host_counts
                    .get(&(library, *id))
                    .copied()
                    .unwrap_or_default();
                (picker.in_vault(library)
                    && picker.in_group(library, document)
                    && (direct
                        || count > 0
                        || !picker.tags.read(cx).is_active()
                            && name.to_lowercase().contains(&query)))
                .then_some((library, *id, name, count))
            })
            .collect();
        groups.sort_by_cached_key(|(_, _, name, _)| name.to_lowercase());
        let mut rows = Vec::new();
        if !groups.is_empty() {
            rows.push(Row::Heading(self.text(tr!("groups"))));
            rows.extend(
                groups
                    .into_iter()
                    .map(|(library, id, name, count)| Row::Group {
                        library,
                        id,
                        name: name.clone(),
                        count: self.text(tr!("group_host_count", count = count)),
                    }),
            );
        }
        let mut hosts = profiles
            .into_iter()
            .filter_map(|(library, document)| {
                let Document::Profile {
                    name,
                    host,
                    port,
                    tags,
                    ..
                } = document
                else {
                    return None;
                };
                if direct && !picker.in_group(library, document) {
                    return None;
                }
                let port = group_settings::profile_port(
                    *port,
                    &self.profile_group_defaults(library, document),
                );
                let badge = self
                    .library_store
                    .database
                    .as_ref()
                    .and_then(|store| store.remote_platform(host, port))
                    .map(PlatformBadge::from);
                let name = if name.is_empty() {
                    host.clone()
                } else {
                    name.clone()
                };
                let row = Row::Host {
                    library,
                    key: document.key(),
                    name: name.clone(),
                    tags: tags.join(", "),
                    badge,
                };
                Some((name.to_lowercase(), row))
            })
            .collect::<Vec<_>>();
        hosts.sort_by(|(a, _), (b, _)| a.cmp(b));
        if !hosts.is_empty() {
            rows.push(Row::Heading(self.text(tr!("hosts"))));
            rows.extend(hosts.into_iter().map(|(_, row)| row));
        }
        rows
    }

    pub(super) fn connection_picker_view(
        &self,
        target: PickerTarget,
        picker: &Picker,
        cx: &Context<Self>,
    ) -> Div {
        let group = picker
            .group
            .and_then(|(library, id)| self.groups(library).find(|(group, _)| *group == id))
            .map(|(_, name)| name.to_owned());
        let vault_label = picker
            .vault
            .map_or_else(|| self.text(tr!("sftp_vaults")), |vault| vault.label(self));
        let vaults = std::iter::once((self.text(tr!("all_vaults")), IconName::Layers, None))
            .chain(
                self.cloud
                    .libraries()
                    .map(|library| (library.label(self), library.icon(), Some(library))),
            )
            .collect::<Vec<_>>();
        let tags = profile_search::tags(
            self.documents()
                .filter(|(library, _)| picker.in_vault(*library))
                .map(|(_, record)| record),
        );
        let rows = self.picker_rows(picker, cx);
        let owner = cx.weak_entity();
        div()
            .flex()
            .flex_col()
            .size_full()
            .min_w_0()
            .min_h_0()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_shrink_0()
                    .bg(ui::SURFACE.rgb())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .h(px(58.))
                            .px_3()
                            .gap_3()
                            .child(
                                ui::icon_button(
                                    "sftp-picker-back",
                                    IconName::ArrowLeft,
                                    self.text(tr!("sftp_back")),
                                )
                                .secondary()
                                .on_click(cx.listener(
                                    move |hosts, _, window, cx| {
                                        hosts.picker_back(target, window, cx)
                                    },
                                )),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .flex_1()
                                    .min_w_0()
                                    .items_start()
                                    .child(div().font_weight(FontWeight::BOLD).truncate().child(
                                        group.unwrap_or_else(|| {
                                            self.text(tr!("sftp_select_host_title"))
                                        }),
                                    ))
                                    .child(
                                        Button::new("sftp-vault-filter")
                                            .ghost()
                                            .h(px(20.))
                                            .px_0()
                                            .max_w_full()
                                            .accessibility_label(
                                                self.text(tr!("filter_hosts_by_vault")),
                                            )
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .gap_1()
                                                    .min_w_0()
                                                    .text_size(px(ui::TEXT_SM))
                                                    .text_color(ui::MUTED.rgb())
                                                    .child(div().truncate().child(vault_label))
                                                    .child(ui::icon(IconName::ChevronDown, 14.)),
                                            )
                                            .dropdown_menu_with_anchor(
                                                Anchor::TopLeft,
                                                self.picker_menu(target, picker, vaults, cx),
                                            ),
                                    ),
                            )
                            .when_some(
                                match target {
                                    PickerTarget::Sftp(side) => Some(side),
                                    PickerTarget::KeyExport => None,
                                },
                                |header, side| {
                                    header.child(
                                        Button::new("sftp-picker-local")
                                            .primary()
                                            .h(px(26.))
                                            .px_2()
                                            .icon(ui::icon(IconName::Monitor, 13.))
                                            .label(self.text(tr!("sftp_local")))
                                            .accessibility_label(self.text(tr!("sftp_use_local")))
                                            .on_click(cx.listener(move |hosts, _, window, cx| {
                                                hosts.choose_sftp_destination(
                                                    side,
                                                    Destination::Local,
                                                    window,
                                                    cx,
                                                );
                                            })),
                                    )
                                },
                            )
                            .when(matches!(target, PickerTarget::KeyExport), |header| {
                                header.child(
                                    ui::inspector_close(
                                        "close-key-export-picker",
                                        self.text(tr!("close")),
                                    )
                                    .on_click(
                                        cx.listener(|hosts, _, _, cx| hosts.close_key_export(cx)),
                                    ),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .h(px(44.))
                            .px_3()
                            .gap_2()
                            .child(
                                div().flex_1().min_w_0().child(
                                    Input::new(&picker.input)
                                        .aria_label(self.text(tr!("sftp_search_hosts")))
                                        .appearance(false)
                                        .cleanable(true)
                                        .prefix(ui::icon(IconName::Search, 15.)),
                                ),
                            )
                            .child(TagFilter::menu(
                                &picker.tags,
                                "connection-tag-filter",
                                tags,
                                true,
                                cx,
                            )),
                    ),
            )
            .when_else(
                rows.is_empty(),
                |panel| {
                    panel.child(
                        div()
                            .flex()
                            .flex_1()
                            .items_center()
                            .justify_center()
                            .text_color(ui::MUTED.rgb())
                            .child(self.text(tr!("sftp_no_hosts"))),
                    )
                },
                |panel| {
                    panel.child(
                        div()
                            .id("sftp-profile-list")
                            .relative()
                            .flex()
                            .flex_1()
                            .min_h_0()
                            .child(
                                uniform_list("sftp-picker-rows", rows.len(), move |range, _, _| {
                                    range
                                        .map(|index| rows[index].render(target, index, &owner))
                                        .collect()
                                })
                                .flex_1()
                                .track_scroll(&picker.scroll),
                            )
                            .vertical_scrollbar(&picker.scroll),
                    )
                },
            )
    }

    fn picker_menu(
        &self,
        target: PickerTarget,
        picker: &Picker,
        choices: Vec<(String, IconName, Option<Library>)>,
        cx: &Context<Self>,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
        let choices = choices
            .into_iter()
            .map(|(label, icon, vault)| (label, icon, vault, picker.vault == vault))
            .collect::<Vec<_>>();
        let hosts = cx.weak_entity();
        move |menu, _, _| {
            choices.iter().fold(
                menu.min_w(px(180.)).max_h(px(300.)).scrollable(true),
                |menu, (label, icon, vault, checked)| {
                    let hosts = hosts.clone();
                    let vault = *vault;
                    menu.item(
                        ui::popup_menu_item(label.clone(), *icon)
                            .checked(*checked)
                            .on_click(move |_, _, cx| {
                                let _ = hosts.update(cx, |hosts, cx| {
                                    let Some(picker) = hosts.connection_picker_mut(target) else {
                                        return;
                                    };
                                    picker.set_vault(vault, cx);
                                    cx.notify();
                                });
                            }),
                    )
                },
            )
        }
    }
}
