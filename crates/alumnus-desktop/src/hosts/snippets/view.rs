use std::collections::HashMap;

use crate::{
    appearance::Appearance,
    library_usage::{Page, Sort},
};
use gpui::{Div, FontWeight, Pixels, SharedString, Window, div, prelude::*, px};
use gpui_component::{
    Disableable as _,
    button::{Button, ButtonVariants as _},
    input::Input,
    menu::ContextMenuExt as _,
};
use gpui_kit_assets::IconName;

use super::{Document, EntityKind, Hosts, Library, Uuid, snippet_matches, snippet_name};
use crate::{
    hosts::Workspace,
    tr,
    ui::{self, MUTED, SURFACE},
};

type Row<'a> = (Library, &'a Document);

#[derive(Default)]
struct SnippetList<'a> {
    packages: Vec<Row<'a>>,
    snippets: Vec<Row<'a>>,
    counts: HashMap<(Library, Uuid), u64>,
}

impl<'a> SnippetList<'a> {
    fn collect(
        documents: impl Iterator<Item = Row<'a>>,
        selected: Option<(Library, Uuid)>,
        query: &str,
        sort: &Sort<'_>,
    ) -> Self {
        let mut list = Self::default();
        for (library, record) in documents {
            match record {
                Document::SnippetPackage { .. }
                    if selected.is_none() && snippet_matches(record, query) =>
                {
                    list.packages.push((library, record));
                }
                Document::Snippet { package_id, .. } => {
                    let package = package_id.map(|id| (library, id));
                    if selected.is_some() && package != selected {
                        continue;
                    }
                    // Counts describe the full package even when search hides some members.
                    if selected.is_none()
                        && let Some(key) = package
                    {
                        *list.counts.entry(key).or_default() += 1;
                    }
                    if snippet_matches(record, query) {
                        list.snippets.push((library, record));
                    }
                }
                _ => {}
            }
        }
        for rows in [&mut list.packages, &mut list.snippets] {
            sort.by(
                rows,
                |(_, record)| snippet_name(record).to_lowercase(),
                |(library, record)| library.usage_item(record.key()),
            );
        }
        list
    }
}

impl Hosts {
    pub(in crate::hosts) fn snippets_workspace(
        &mut self,
        narrow: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let visible = self.snippets.show_editor;
        if visible {
            self.refresh_snippet_storage_picker(window, cx);
        }
        let inspector = self.snippets.inspector_motion.offset(visible, window, cx);
        let history = self.snippets.history_open;
        let history_offset = self.snippets.history_motion.offset(history, window, cx);
        div()
            .relative()
            .flex()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .when(!narrow || !visible && !history, |page| {
                page.child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h_0()
                        .min_w_0()
                        .child(self.snippets_toolbar(cx))
                        .child(self.snippet_library(narrow, cx)),
                )
            })
            .children(
                self.snippets
                    .editor
                    .as_ref()
                    .zip(inspector)
                    .map(|(editor, offset)| {
                        let panel =
                            self.snippet_editor_panel(editor, narrow, cx)
                                .when(!visible, |panel| {
                                    panel
                                        .absolute()
                                        .right_0()
                                        .top_0()
                                        .bottom_0()
                                        .when(narrow, |panel| panel.w_full())
                                });
                        ui::slide_panel(panel, offset, !visible)
                    }),
            )
            .children(history_offset.map(|offset| {
                let panel = ui::inspector_panel(narrow)
                    .when(!history, |panel| {
                        panel
                            .absolute()
                            .right_0()
                            .top_0()
                            .bottom_0()
                            .when(narrow, |panel| panel.w_full())
                    })
                    .child(
                        ui::inspector_header()
                            .px_4()
                            .child(
                                div()
                                    .flex_1()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(self.text(tr!("shell_history"))),
                            )
                            .child(
                                ui::inspector_close(
                                    "close-shell-history",
                                    self.text(tr!("close_details")),
                                )
                                .on_click(cx.listener(
                                    |hosts, _, _, cx| {
                                        hosts.snippets.history_open = false;
                                        hosts.snippets.history_motion.set_open(false);
                                        cx.notify();
                                    },
                                )),
                            ),
                    )
                    .child(self.history_rows(false, cx));
                ui::slide_panel(panel, offset, !history)
            }))
    }

    fn snippets_toolbar(&self, cx: &Context<Self>) -> Div {
        let weak = cx.weak_entity();
        let package = self.text(tr!("new_snippet_package"));
        ui::library_toolbar()
            .h_auto()
            .min_h(px(ui::TOOLBAR_HEIGHT))
            .flex_wrap()
            .content_center()
            .py_2()
            .gap_2()
            .child(ui::library_toolbar_split(
                ui::library_toolbar_action(
                    "new-snippet",
                    IconName::Plus,
                    self.text(tr!("new_snippet")),
                )
                .on_click(cx.listener(|hosts, _, window, cx| {
                    hosts.open_new_snippet(false, None, window, cx)
                })),
                "new-snippet-options",
                package.clone(),
                false,
                move |menu, _, _| {
                    let weak = weak.clone();
                    menu.item(
                        ui::popup_menu_item(package.clone(), IconName::Package).on_click(
                            move |_, window, cx| {
                                let _ = weak.update(cx, |hosts, cx| {
                                    hosts.open_new_snippet(true, None, window, cx)
                                });
                            },
                        ),
                    )
                },
            ))
            .child(
                ui::library_toolbar_button("shell-history")
                    .icon(ui::icon(IconName::Clock, 15.))
                    .label(self.text(tr!("shell_history")))
                    .ghost()
                    .on_click(cx.listener(|hosts, _, _, cx| {
                        let open = !hosts.snippets.history_open;
                        if open {
                            hosts.close_snippet_editor(cx);
                        }
                        hosts.snippets.history_open = open;
                        hosts.snippets.history_motion.set_open(open);
                        cx.notify();
                    })),
            )
            .child(div().flex_1())
            .when(self.snippets.search_open, |toolbar| {
                toolbar.child(
                    Input::new(&self.snippets.search)
                        .aria_label(self.text(tr!("search_snippets")))
                        .w(px(220.))
                        .h(px(ui::BUTTON_HEIGHT)),
                )
            })
            .child(self.snippet_search_button(cx))
            .child(
                ui::icon_button(
                    "snippet-layout",
                    if self.snippets.list {
                        IconName::List
                    } else {
                        IconName::LayoutGrid
                    },
                    self.text(tr!("snippet_view")),
                )
                .ghost()
                .on_click(cx.listener(|hosts, _, _, cx| {
                    hosts.snippets.list = !hosts.snippets.list;
                    cx.notify();
                })),
            )
            .child(Appearance::sort_button(
                &self.appearance,
                Page::Snippets,
                cx,
            ))
    }

    pub(super) fn snippet_search_button(&self, cx: &Context<Self>) -> Button {
        ui::icon_button(
            "search-snippets",
            IconName::Search,
            self.text(tr!("search_snippets")),
        )
        .ghost()
        .on_click(cx.listener(|hosts, _, window, cx| {
            hosts.snippets.search_open = !hosts.snippets.search_open;
            if hosts.snippets.search_open {
                cx.focus_view(&hosts.snippets.search, window);
            } else {
                hosts
                    .snippets
                    .search
                    .update(cx, |search, cx| search.set_value("", window, cx));
            }
            cx.notify();
        }))
    }

    fn snippet_library(&self, narrow: bool, cx: &Context<Self>) -> impl IntoElement {
        let inset = ui::record_list_inset(narrow);
        let selected = self.visible_package(self.snippets.package);
        let query = self.snippets.search.read(cx).value().to_lowercase();
        let draft = self
            .snippets
            .editor
            .as_ref()
            .filter(|editor| self.snippets.show_editor && editor.original.is_none())
            .map(|editor| (editor.library, editor.document(cx)));
        let draft = draft
            .as_ref()
            .filter(|(library, record)| {
                let key = record.key();
                self.snippet_document(*library, key.id, key.kind).is_none()
            })
            .map(|(library, record)| (*library, record));
        let SnippetList {
            packages,
            snippets,
            counts,
        } = SnippetList::collect(
            self.snippet_documents().chain(draft),
            selected,
            &query,
            &Sort::new(&self.appearance, Page::Snippets, cx).with_members(self.snippet_documents()),
        );
        let empty = packages.is_empty() && snippets.is_empty();

        ui::vertical_scroll(div().id("snippet-library"), &self.snippets.scroll)
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .when(self.snippets.list, |list| list.pt(px(18.)).pb_4().gap_4())
            .when(!self.snippets.list, |grid| grid.p_6().gap_6())
            .when_some(selected, |list, (library, id)| {
                let name = self
                    .snippet_document(library, id, EntityKind::SnippetPackage)
                    .map(snippet_name)
                    .unwrap_or_default()
                    .to_owned();
                list.child(
                    div()
                        .when(self.snippets.list, |crumbs| crumbs.px(inset))
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            Button::new("all-snippets")
                                .link()
                                .label(self.text(tr!("all_snippets")))
                                .on_click(cx.listener(|hosts, _, _, cx| {
                                    hosts.snippets.package = None;
                                    cx.notify();
                                })),
                        )
                        .child(ui::icon(IconName::ChevronRight, 12.).text_color(MUTED.rgb()))
                        .child(ui::visible_text(&name, false)),
                )
            })
            .when(!packages.is_empty(), |list| {
                list.child(self.snippet_rows(
                    self.text(tr!("snippet_packages")),
                    packages,
                    &counts,
                    inset,
                    cx,
                ))
            })
            .when(!snippets.is_empty(), |list| {
                list.child(self.snippet_rows(
                    self.text(tr!("snippets")),
                    snippets,
                    &counts,
                    inset,
                    cx,
                ))
            })
            .when(empty, |list| {
                list.child(
                    div()
                        .when(self.snippets.list, |content| content.px(inset))
                        .flex()
                        .flex_col()
                        .flex_1()
                        .items_center()
                        .justify_center()
                        .gap_3()
                        .child(ui::record_icon(IconName::Braces, 54., SURFACE))
                        .child(div().font_weight(FontWeight::SEMIBOLD).child(self.text(
                            if !query.is_empty() {
                                tr!("no_matching_snippets")
                            } else if selected.is_some() {
                                tr!("empty_snippet_package")
                            } else {
                                tr!("empty_snippets")
                            },
                        )))
                        .when(query.is_empty(), |content| {
                            content.child(
                                Button::new("empty-new-snippet")
                                    .secondary()
                                    .label(self.text(tr!("new_snippet")))
                                    .on_click(cx.listener(|hosts, _, window, cx| {
                                        hosts.open_new_snippet(false, None, window, cx)
                                    })),
                            )
                        }),
                )
            })
    }

    pub(super) fn visible_package(
        &self,
        selected: Option<(Library, Uuid)>,
    ) -> Option<(Library, Uuid)> {
        selected.filter(|(library, id)| {
            self.snippet_document(*library, *id, EntityKind::SnippetPackage)
                .is_some()
        })
    }

    fn snippet_rows(
        &self,
        title: String,
        rows: Vec<Row<'_>>,
        counts: &HashMap<(Library, Uuid), u64>,
        inset: Pixels,
        cx: &Context<Self>,
    ) -> Div {
        let list = self.snippets.list;
        div()
            .flex()
            .flex_col()
            .when(list, |section| section.gap_4())
            .when(!list, |section| section.gap_3())
            .child(
                div()
                    .when(list, |heading| heading.px(inset))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
            .child(
                ui::record_rows(list)
                    .when(!list, |grid| grid.gap_2())
                    .children(
                        rows.into_iter().map(|(library, doc)| {
                            self.snippet_card(library, doc, counts, inset, cx)
                        }),
                    ),
            )
    }

    fn snippet_card(
        &self,
        library: Library,
        record: &Document,
        counts: &HashMap<(Library, Uuid), u64>,
        inset: Pixels,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let key = record.key();
        let id = key.id;
        let is_package = matches!(record, Document::SnippetPackage { .. });
        let glyph = if is_package {
            IconName::Package
        } else {
            IconName::Braces
        };
        let owner = cx.weak_entity();
        let selection = self.snippets.selected == Some((library, id)) && !is_package;
        let selected =
            if let Some(target) = self.snippets.menu.as_ref().and_then(ui::OpenPopup::target) {
                target == (library, key)
            } else if self.snippets.selected.is_some() {
                selection
            } else {
                self.snippets.show_editor
                    && self
                        .snippets
                        .editor
                        .as_ref()
                        .is_some_and(|editor| editor.id == id && editor.library == library)
            };
        let label = if snippet_name(record).is_empty() {
            self.text(if is_package {
                tr!("set_snippet_package_name")
            } else {
                tr!("new_snippet_details")
            })
        } else {
            ui::visible_text(snippet_name(record), false)
        };
        let subtitle = is_package.then(|| {
            let count = counts.get(&(library, id)).copied().unwrap_or_default();
            self.text(tr!("snippet_count", count = count))
        });
        let list = self.snippets.list;
        let content = ui::record_card_content(glyph, label.clone(), subtitle);
        let enabled = !self.pending && !self.moving_storage;
        let card = ui::editable_record_frame(
            SharedString::from(format!("snippet-card-{library:?}-{:?}-{id}", key.kind)),
            list,
            inset,
            selected,
            enabled,
        );
        self.membership_card(card, library, record, cx)
            .when(selection, |card| {
                card.track_focus(&self.snippets.selection_focus)
                    .on_key_down(cx.listener(move |hosts, event, window, cx| {
                        hosts.snippet_card_key(library, key, event, window, cx);
                    }))
                    .when_some(self.snippets.run_menu.clone(), |card, menu| {
                        card.relative().child(ui::field_popup_with_offset(
                            "snippet-run-tabs",
                            px(4.),
                            div().flex().flex_col().child(menu),
                        ))
                    })
            })
            .child(
                ui::record_card_button(Button::new("snippet-card-main"), list, selected, cx)
                    .accessibility_label(label)
                    .disabled(!enabled)
                    .child(content)
                    .on_click(
                        cx.listener(move |hosts, event: &gpui::ClickEvent, window, cx| {
                            if hosts.is_new_snippet_draft(library, key) {
                                return;
                            }
                            if is_package {
                                hosts.open_new_inspector(window, cx, move |hosts, _, cx| {
                                    hosts.close_snippet_editor(cx);
                                    hosts.snippets.package = Some((library, id));
                                    cx.notify();
                                });
                            } else {
                                let current = hosts.snippets.selected == Some((library, id));
                                hosts.snippets.run_menu = None;
                                hosts.snippets.selected = Some((library, id));
                                hosts.snippets.selection_focus.focus(window, cx);
                                if current && event.click_count() == 2 {
                                    hosts.run_snippet_card(library, key, window, cx);
                                }
                            }
                            cx.notify();
                        }),
                    ),
            )
            .child(ui::record_edit_action(
                list,
                self.text(tr!("edit")),
                enabled,
                cx.listener(move |hosts, _, window, cx| {
                    hosts.edit_snippet_card(library, key, window, cx)
                }),
            ))
            .context_menu(move |menu, window, cx| {
                super::context_menu::build(&owner, library, key, menu, window, cx)
            })
    }

    pub(super) fn open_snippet_editor(
        &mut self,
        library: Library,
        document: Document,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.switch_workspace_then(Workspace::Snippets, window, cx, move |hosts, window, cx| {
            hosts.open_new_inspector(window, cx, move |hosts, window, cx| {
                hosts.edit_snippet(library, document, true, window, cx);
            });
        });
    }

    pub(super) fn open_new_snippet(
        &mut self,
        package: bool,
        script: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_new_inspector(window, cx, move |hosts, window, cx| {
            if hosts.shell.workspace != Workspace::Snippets || hosts.shell.active_tab.is_some() {
                hosts.switch_workspace(Workspace::Snippets, window, cx);
            }
            hosts.new_snippet(package, script, window, cx);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn member(package: Uuid, script: &str) -> Document {
        Document::Snippet {
            id: Uuid::new_v4(),
            name: String::new(),
            script: script.into(),
            inputs: Vec::new(),
            package_id: Some(package),
            targets: Vec::new(),
        }
    }

    #[test]
    fn search_counts_all_members_within_each_library() {
        let id = Uuid::new_v4();
        let cloud = Library::Cloud(Uuid::new_v4());
        let package = Document::SnippetPackage {
            id,
            name: "Checks".into(),
        };
        let first = member(id, "echo check");
        let second = member(id, "uptime");
        let rows = [
            (Library::Local, &first),
            (Library::Local, &package),
            (Library::Local, &second),
            (cloud, &package),
            (cloud, &second),
        ];
        let list = SnippetList::collect(rows.into_iter(), None, "check", &Sort::default());
        assert_eq!(list.packages.len(), 2);
        assert_eq!(list.snippets, [(Library::Local, &first)]);
        assert_eq!(list.counts[&(Library::Local, id)], 2);
        assert_eq!(list.counts[&(cloud, id)], 1);
    }

    #[test]
    fn selected_package_excludes_other_libraries_and_sorts_unnamed_commands() {
        let id = Uuid::new_v4();
        let first = member(id, "uptime");
        let second = member(id, "df -h");
        let rows = [
            (Library::Local, &first),
            (Library::Cloud(Uuid::new_v4()), &first),
            (Library::Local, &second),
        ];
        let list = SnippetList::collect(
            rows.into_iter(),
            Some((Library::Local, id)),
            "",
            &Sort::default(),
        );
        assert!(list.packages.is_empty());
        assert_eq!(
            list.snippets,
            [(Library::Local, &second), (Library::Local, &first)]
        );
    }
}
