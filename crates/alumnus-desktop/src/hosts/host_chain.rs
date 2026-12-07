use alumnus_sync_protocol::MAX_JUMP_HOSTS;
use gpui::{Div, FontWeight, Subscription, Window, div, prelude::*, px};
use gpui_component::{
    Disableable as _,
    button::{Button, ButtonVariants as _},
    input::{Input, InputEvent, InputState},
};
use gpui_kit_assets::IconName;

use super::{Document, Editor, Hosts, Library, NativeI18n, Rc, Uuid, tag_filter::TagFilter};
use crate::{
    tr,
    ui::{self, FIELD_HEIGHT, FIELD_ICON_GAP, MUTED, SELECTED, SURFACE},
};

pub(super) struct ChainEditor {
    steps_scroll: gpui::ScrollHandle,
    candidates_scroll: gpui::ScrollHandle,
    pub saved: Option<Vec<Uuid>>,
    draft: Option<Vec<Uuid>>,
    picker: Option<Option<Uuid>>,
    tags: gpui::Entity<TagFilter>,
    search: gpui::Entity<InputState>,
    _search: Subscription,
    _tags: Subscription,
}

impl ChainEditor {
    pub(super) fn new(
        saved: Option<Vec<Uuid>>,
        messages: Rc<NativeI18n>,
        window: &mut Window,
        cx: &mut Context<Hosts>,
    ) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx));
        let updates = cx.subscribe(&search, |_, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        let tags = cx.new(|cx| TagFilter::new(messages, window, cx));
        let candidates_scroll = gpui::ScrollHandle::new();
        let scroll = candidates_scroll.clone();
        let tag_updates = cx.observe(&tags, move |_, _, cx| {
            scroll.set_offset(gpui::Point::default());
            cx.notify();
        });
        Self {
            steps_scroll: gpui::ScrollHandle::new(),
            candidates_scroll,
            saved,
            draft: None,
            picker: None,
            tags,
            search,
            _search: updates,
            _tags: tag_updates,
        }
    }

    pub(super) fn is_open(&self) -> bool {
        self.draft.is_some()
    }

    pub(super) fn close(&mut self) {
        self.draft = None;
        self.picker = None;
    }
}

impl Hosts {
    pub(super) fn jump_name(&self, library: Library, id: Uuid) -> String {
        self.library_documents(library)
            .iter()
            .find_map(|document| match document {
                Document::Profile { id: host, name, .. } if *host == id => Some(name.clone()),
                _ => None,
            })
            .unwrap_or_else(|| self.text(tr!("host_chain_missing_label")))
    }

    pub(super) fn jump_summary(&self, library: Library, hops: &[Uuid]) -> String {
        hops.iter()
            .map(|id| self.jump_name(library, *id))
            .collect::<Vec<_>>()
            .join(" → ")
    }

    fn inherited_chain(&self, editor: &Editor) -> Option<Vec<Uuid>> {
        self.group_defaults(editor.library, editor.inheritance_parent())
            .jump_hosts
    }

    pub(super) fn has_non_default_chain(
        &self,
        editor: &Editor,
        inherited: Option<&[Uuid]>,
    ) -> bool {
        editor
            .chain()
            .and_then(|chain| chain.saved.as_ref())
            .is_some_and(|hops| !hops.is_empty())
            || !effective_jump_hosts(
                None,
                inherited,
                editor.profile.as_ref().map(|_| editor.key.id),
            )
            .is_empty()
    }

    pub(super) fn terminal_chain_field(
        &self,
        editor: &Editor,
        inherited: Option<&[Uuid]>,
        disabled: bool,
        cx: &Context<Self>,
    ) -> Div {
        let draft = editor.draft;
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                self.chain_field(editor, inherited, disabled, cx)
                    .flex_1()
                    .min_w_0(),
            )
            .when(
                editor.chain().is_some_and(|chain| chain.saved.is_some())
                    && (editor.group.is_some() || editor.inheritance_parent().is_some()),
                |row| {
                    row.child(
                        ui::icon_button(
                            "inherit-group-chain",
                            IconName::X,
                            self.text(tr!("inherit_setting")),
                        )
                        .ghost()
                        .disabled(disabled)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let Some(editor) =
                                this.editor.as_ref().filter(|editor| editor.draft == draft)
                            else {
                                return;
                            };
                            if this.pending
                                || this.moving_storage
                                || this.delete.is_some()
                                || !this.cloud.can_write(editor.library)
                            {
                                return;
                            }
                            if let Some(chain) = this.active_chain_mut() {
                                chain.saved = None;
                                this.schedule_editor_save(cx);
                            }
                        })),
                    )
                },
            )
    }

    fn chain_field(
        &self,
        editor: &Editor,
        inherited: Option<&[Uuid]>,
        disabled: bool,
        cx: &Context<Self>,
    ) -> Button {
        let label = self.text(tr!("host_chaining"));
        let own = editor.chain().and_then(|chain| chain.saved.as_deref());
        let inherited_route = own.is_none() && inherited.is_some();
        let hops = self.editor_jump_hosts(editor, inherited);
        let summary = if own.is_none() && !inherited_route {
            label
        } else {
            let route = if hops.is_empty() {
                self.text(tr!("host_chain_direct"))
            } else {
                self.jump_summary(editor.library, hops)
            };
            if inherited_route {
                self.text(tr!("host_chain_inherited", route = route.as_str()))
            } else {
                route
            }
        };
        let route = hops.to_vec();
        ui::field_frame(Button::new("host-chaining").ghost().w_full(), false)
            .disabled(disabled)
            .accessibility_label(summary.clone())
            .child(
                div()
                    .flex()
                    .w_full()
                    .items_center()
                    .gap(px(FIELD_ICON_GAP))
                    .child(ui::icon(IconName::Network, 14.).text_color(MUTED.rgb()))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .when(own.is_none(), |text| text.text_color(MUTED.rgb()))
                            .child(summary),
                    ),
            )
            .on_click(cx.listener(move |hosts, _, window, cx| {
                if let Some(chain) = hosts.active_chain_mut() {
                    chain.draft = Some(route.clone());
                    chain.picker = None;
                    hosts.focus.focus(window, cx);
                    cx.notify();
                }
            }))
    }

    fn editor_jump_hosts<'a>(
        &self,
        editor: &'a Editor,
        inherited: Option<&'a [Uuid]>,
    ) -> &'a [Uuid] {
        effective_jump_hosts(
            editor.chain().and_then(|chain| chain.saved.as_deref()),
            inherited,
            editor.profile.as_ref().map(|_| editor.key.id),
        )
    }

    pub(super) fn chain_panel(
        &self,
        panel: Div,
        editor: &Editor,
        chain: &ChainEditor,
        cx: &Context<Self>,
    ) -> Div {
        let panel = panel.capture_key_down(cx.listener(
            |hosts, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" && !event.keystroke.modifiers.modified() {
                    hosts.chain_back(window, cx);
                    cx.stop_propagation();
                }
            },
        ));
        if let Some(group) = chain.picker {
            return self.chain_host_picker(panel, editor, chain, group, cx);
        }
        let hops = chain.draft.as_deref().unwrap_or_default();
        let inherited = self.inherited_chain(editor);
        let saved_route = self.editor_jump_hosts(editor, inherited.as_deref());
        let can_save = !self.pending
            && !self.moving_storage
            && self.delete.is_none()
            && self.cloud.can_write(editor.library);
        let is_group = editor.group.is_some();
        let destination = editor.name.read(cx).value();
        let name = if !destination.trim().is_empty() {
            destination.to_string()
        } else if let Some(profile) = &editor.profile {
            profile.host.read(cx).value().to_string()
        } else {
            self.text(tr!("new_group"))
        };
        let (title, add, explanation, destination) = if is_group {
            (
                self.text(tr!("group_chain_edit")),
                self.text(tr!("group_chain_add")),
                self.text(tr!("group_chain_explanation")),
                chain_card(
                    IconName::LayoutGrid,
                    name,
                    Some(self.text(tr!("group_chain_destination"))),
                ),
            )
        } else {
            let first_host = hops
                .first()
                .map_or_else(|| name.clone(), |id| self.jump_name(editor.library, *id));
            (
                self.text(tr!("host_chain_edit")),
                self.text(tr!("host_chain_add")),
                self.text(tr!(
                    "host_chain_add_explanation",
                    host = first_host.as_str()
                )),
                chain_card(IconName::Server, name, None),
            )
        };
        panel
            .child(
                self.chain_header(title, None, cx).child(
                    Button::new("save-host-chain")
                        .primary()
                        .label(self.text(tr!("save")))
                        .disabled(!can_save || hops == saved_route)
                        .on_click(cx.listener(|hosts, _, window, cx| {
                            let Some(editor) = &hosts.editor else { return };
                            if hosts.pending
                                || hosts.moving_storage
                                || hosts.delete.is_some()
                                || !hosts.cloud.can_write(editor.library)
                            {
                                return;
                            }
                            let can_inherit =
                                editor.group.is_some() || editor.inheritance_parent().is_some();
                            if let Some(chain) = hosts.active_chain_mut() {
                                if let Some(draft) = chain.draft.take() {
                                    chain.saved =
                                        (can_inherit || !draft.is_empty()).then_some(draft);
                                }
                                chain.close();
                                hosts.focus.focus(window, cx);
                                hosts.flush_editor(cx);
                                cx.notify();
                            }
                        })),
                ),
            )
            .child(
                ui::vertical_scroll(div().id("host-chain-steps"), &chain.steps_scroll)
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .p_4()
                    .gap_3()
                    .child(
                        ui::section_surface().gap_3().child(explanation).child(
                            Button::new("add-host-to-chain")
                                .secondary()
                                .label(add)
                                .h(px(FIELD_HEIGHT))
                                .disabled(hops.len() >= MAX_JUMP_HOSTS)
                                .on_click(cx.listener(|hosts, _, window, cx| {
                                    hosts.open_chain_picker(window, cx);
                                })),
                        ),
                    )
                    .children(hops.iter().enumerate().flat_map(|(index, id)| {
                        let label = self.jump_name(editor.library, *id);
                        [
                            chain_arrow(),
                            chain_card(IconName::Server, label, None).child(
                                ui::icon_button(
                                    ("remove-chain-hop", index),
                                    IconName::X,
                                    self.text(tr!("host_chain_remove")),
                                )
                                .ghost()
                                .flex_shrink_0()
                                .on_click(cx.listener(
                                    move |hosts, _, _, cx| {
                                        if let Some(draft) = hosts
                                            .active_chain_mut()
                                            .and_then(|chain| chain.draft.as_mut())
                                            && index < draft.len()
                                        {
                                            draft.remove(index);
                                            cx.notify();
                                        }
                                    },
                                )),
                            ),
                        ]
                    }))
                    .child(chain_arrow())
                    .child(destination),
            )
            .when(!hops.is_empty(), |panel| {
                panel.child(
                    div().p_4().child(
                        Button::new("clear-host-chain")
                            .danger()
                            .label(self.text(tr!("host_chain_clear")))
                            .w_full()
                            .h(px(FIELD_HEIGHT))
                            .on_click(cx.listener(|hosts, _, _, cx| {
                                if let Some(draft) = hosts
                                    .active_chain_mut()
                                    .and_then(|chain| chain.draft.as_mut())
                                {
                                    draft.clear();
                                    cx.notify();
                                }
                            })),
                    ),
                )
            })
    }

    fn chain_host_picker(
        &self,
        panel: Div,
        editor: &Editor,
        chain: &ChainEditor,
        group: Option<Uuid>,
        cx: &Context<Self>,
    ) -> Div {
        let query = chain.search.read(cx).value().trim().to_lowercase();
        let chosen = chain.draft.as_deref().unwrap_or_default();
        let documents = self.library_documents(editor.library);
        let mut candidates = Vec::new();
        let mut groups = Vec::new();
        for document in documents {
            match document {
                Document::Profile {
                    id,
                    name,
                    host,
                    username,
                    group_id,
                    tags,
                    ..
                } if *id != editor.key.id
                    && !chosen.contains(id)
                    && group.is_none_or(|group| *group_id == Some(group))
                    && chain.tags.read(cx).matches(tags)
                    && super::profile_search::matches_profile_or_group(
                        document, documents, &query,
                    ) =>
                {
                    candidates.push((*id, name.as_str(), host.as_str(), username.as_str()));
                }
                Document::Group {
                    id,
                    name,
                    parent_id,
                    ..
                } if *parent_id == group
                    && super::profile_search::matches_group(document, &query) =>
                {
                    groups.push((*id, name.as_str()));
                }
                _ => {}
            }
        }
        candidates.sort_by_cached_key(|(_, name, _, _)| name.to_lowercase());
        groups.sort_by_cached_key(|(_, name)| name.to_lowercase());
        let empty = candidates.is_empty() && groups.is_empty();
        let subtitle = group
            .and_then(|group| {
                self.groups(editor.library)
                    .find(|(id, _)| *id == group)
                    .map(|(_, name)| name.to_owned())
            })
            .unwrap_or_else(|| editor.library.label(self));
        let tags = super::profile_search::tags(documents);
        panel
            .child(self.chain_header(self.text(tr!("host_chain_select")), Some(subtitle), cx))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .p_3()
                    .bg(SURFACE.rgb())
                    .child(
                        Input::new(&chain.search)
                            .flex_1()
                            .min_w_0()
                            .aria_label(self.text(tr!("host_chain_search")))
                            .prefix(ui::icon(IconName::Search, 14.))
                            .h(px(ui::BUTTON_HEIGHT)),
                    )
                    .child(TagFilter::menu(
                        &chain.tags,
                        "filter-chain-host-tags",
                        tags,
                        true,
                        cx,
                    )),
            )
            .child(
                ui::vertical_scroll(div().id("host-chain-candidates"), &chain.candidates_scroll)
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .p_4()
                    .gap_2()
                    .when(!groups.is_empty(), |list| {
                        list.child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(self.text(tr!("groups"))),
                        )
                        .children(groups.into_iter().map(|(id, name)| {
                            Button::new(id.to_string())
                                .ghost()
                                .h(px(54.))
                                .accessibility_label(name.to_owned())
                                .child(
                                    div()
                                        .flex()
                                        .w_full()
                                        .items_center()
                                        .gap_3()
                                        .child(ui::record_icon(
                                            IconName::LayoutGrid,
                                            40.,
                                            crate::ui::ICON_ACCENT_BG,
                                        ))
                                        .child(name.to_owned()),
                                )
                                .on_click(cx.listener(move |hosts, _, _, cx| {
                                    if let Some(chain) = hosts.active_chain_mut() {
                                        chain.picker = Some(Some(id));
                                        cx.notify();
                                    }
                                }))
                        }))
                    })
                    .when(!candidates.is_empty(), |list| {
                        list.child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(self.text(tr!("hosts"))),
                        )
                        .children(candidates.into_iter().map(|(id, name, host, username)| {
                            let summary = if username.is_empty() {
                                host.to_owned()
                            } else {
                                format!("{username}@{host}")
                            };
                            Button::new(id.to_string())
                                .ghost()
                                .h(px(58.))
                                .accessibility_label(name.to_owned())
                                .child(
                                    div()
                                        .flex()
                                        .w_full()
                                        .items_center()
                                        .gap_3()
                                        .child(ui::host_icon(40., false))
                                        .child(ui::record_labels(name.to_owned(), summary)),
                                )
                                .on_click(cx.listener(move |hosts, _, window, cx| {
                                    if let Some(chain) = hosts.active_chain_mut()
                                        && let Some(draft) = &mut chain.draft
                                        && draft.len() < MAX_JUMP_HOSTS
                                        && !draft.contains(&id)
                                    {
                                        draft.insert(0, id);
                                        chain.picker = None;
                                        hosts.focus.focus(window, cx);
                                        cx.notify();
                                    }
                                }))
                        }))
                    })
                    .when(empty, |list| {
                        list.child(
                            div()
                                .text_color(MUTED.rgb())
                                .child(self.text(tr!("host_chain_no_hosts"))),
                        )
                    }),
            )
    }

    fn chain_header(&self, title: String, subtitle: Option<String>, cx: &Context<Self>) -> Div {
        ui::inspector_header()
            .pl_3()
            .gap_2()
            .child(
                ui::icon_button(
                    "host-chain-back",
                    IconName::ArrowLeft,
                    self.text(tr!("host_chain_back")),
                )
                .ghost()
                .on_click(cx.listener(|hosts, _, window, cx| hosts.chain_back(window, cx))),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                    .when_some(subtitle, |header, subtitle| {
                        header.child(
                            div()
                                .text_size(px(crate::ui::TEXT_SM))
                                .text_color(MUTED.rgb())
                                .child(subtitle),
                        )
                    }),
            )
    }

    fn chain_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(chain) = self.active_chain_mut() {
            match chain.picker {
                Some(Some(_)) => chain.picker = Some(None),
                Some(None) => chain.picker = None,
                None => chain.close(),
            }
            self.focus.focus(window, cx);
            cx.notify();
        }
    }

    fn open_chain_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let label = self.text(tr!("host_chain_search"));
        if let Some(chain) = self.active_chain_mut() {
            chain.picker = Some(None);
            chain.tags.update(cx, TagFilter::clear);
            chain.search.update(cx, |state, cx| {
                state.set_placeholder(label, window, cx);
                state.set_value("", window, cx);
            });
            cx.focus_view(&chain.search.clone(), window);
            cx.notify();
        }
    }

    fn active_chain_mut(&mut self) -> Option<&mut ChainEditor> {
        let editor = self.editor.as_mut()?;
        if let Some(profile) = &mut editor.profile {
            Some(&mut profile.chain)
        } else {
            editor.group.as_mut().map(|group| &mut group.chain)
        }
    }
}

pub(super) fn effective_jump_hosts<'a>(
    own: Option<&'a [Uuid]>,
    inherited: Option<&'a [Uuid]>,
    destination: Option<Uuid>,
) -> &'a [Uuid] {
    if let Some(own) = own {
        return own;
    }
    let inherited = inherited.unwrap_or_default();
    // A host on the inherited route is reached through the preceding hops.
    let count = inherited
        .iter()
        .position(|hop| Some(*hop) == destination)
        .unwrap_or(inherited.len());
    &inherited[..count]
}

fn chain_arrow() -> Div {
    div()
        .flex()
        .flex_shrink_0()
        .justify_center()
        .child(ui::icon(IconName::ArrowDown, 16.).text_color(MUTED.rgb()))
}

fn chain_card(icon: IconName, label: String, summary: Option<String>) -> Div {
    ui::record_card(div(), false)
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap_2()
        .px_3()
        .bg(SELECTED.rgb())
        .child(ui::record_card_content(icon, label, summary).flex_1())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_inherited_routes_and_explicit_overrides() {
        let first = Uuid::new_v4();
        let second = Uuid::new_v4();
        let destination = Uuid::new_v4();
        let route = [first, second];
        let inherited = Some(route.as_slice());
        assert_eq!(
            effective_jump_hosts(None, inherited, Some(destination)),
            [first, second]
        );
        assert_eq!(effective_jump_hosts(None, inherited, Some(second)), [first]);
        assert_eq!(effective_jump_hosts(None, inherited, None), [first, second]);
        assert_eq!(
            effective_jump_hosts(Some(&[second]), inherited, Some(destination)),
            [second]
        );
        assert!(effective_jump_hosts(Some(&[]), inherited, Some(destination)).is_empty());
        assert!(effective_jump_hosts(None, None, Some(destination)).is_empty());
    }
}
