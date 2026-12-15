use gpui::{Div, FontWeight, Pixels, SharedString, Window, div, prelude::*, px};
use gpui_component::{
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
        let mut documents: Vec<_> = self.snippet_documents().collect();
        if let Some((library, document)) = &draft
            && self
                .snippet_document(*library, document.key().id, document.key().kind)
                .is_none()
        {
            documents.push((*library, document));
        }
        let mut packages: Vec<_> = documents
            .iter()
            .copied()
            .filter(|(_, doc)| {
                selected.is_none()
                    && matches!(doc, Document::SnippetPackage { .. })
                    && snippet_matches(doc, &query)
            })
            .collect();
        let mut snippets: Vec<_> = documents
            .into_iter()
            .filter(|(library, doc)| {
                let Document::Snippet { package_id, .. } = doc else {
                    return false;
                };
                snippet_matches(doc, &query)
                    && selected
                        .is_none_or(|(scope, id)| *library == scope && *package_id == Some(id))
            })
            .collect();
        packages.sort_by_cached_key(|(_, record)| snippet_name(record).to_lowercase());
        snippets.sort_by_cached_key(|(_, record)| snippet_name(record).to_lowercase());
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
                    inset,
                    cx,
                ))
            })
            .when(!snippets.is_empty(), |list| {
                list.child(self.snippet_rows(self.text(tr!("snippets")), snippets, inset, cx))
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
        rows: Vec<(Library, &Document)>,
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
                        rows.into_iter()
                            .map(|(library, doc)| self.snippet_card(library, doc, inset, cx)),
                    ),
            )
    }

    fn snippet_card(
        &self,
        library: Library,
        record: &Document,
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
        let subtitle = is_package.then(|| self.package_count(library, id));
        let list = self.snippets.list;
        let content = ui::record_card_content(glyph, label.clone(), subtitle);
        let card = div()
            .id(SharedString::from(format!(
                "snippet-card-{library:?}-{:?}-{id}",
                record.key().kind
            )))
            .group("snippet-card")
            .flex()
            .items_center()
            .when(list, |row| {
                ui::record_list_frame(row, inset, selected, true)
            })
            .when(!list, |card| {
                ui::record_card(card, selected).w(px(ui::RECORD_WIDTH))
            });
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
                    .child(content)
                    .on_click(
                        cx.listener(move |hosts, event: &gpui::ClickEvent, window, cx| {
                            if hosts.snippets.editor.as_ref().is_some_and(|editor| {
                                editor.id == id
                                    && editor.library == library
                                    && editor.original.is_none()
                            }) {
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
            .child(
                div()
                    .id("edit-snippet-action")
                    .flex_shrink_0()
                    .when(list, |action| {
                        action
                            .invisible()
                            .group_hover("snippet-card", |style| style.visible())
                    })
                    .when(!list, |action| {
                        action
                            .opacity(0.)
                            .group_hover("snippet-card", |style| style.opacity(1.))
                            .pr_2()
                    })
                    .child(
                        ui::icon_button(
                            "edit-snippet-card",
                            IconName::Pencil,
                            self.text(tr!("edit")),
                        )
                        .ghost()
                        .on_click(cx.listener(
                            move |hosts, _, window, cx| {
                                hosts.edit_snippet_card(library, key, window, cx)
                            },
                        )),
                    ),
            )
            .context_menu(move |menu, window, cx| {
                super::context_menu::build(&owner, library, key, menu, window, cx)
            })
    }

    pub(super) fn package_count(&self, library: Library, id: Uuid) -> String {
        let count = self.library_documents(library).iter()
            .filter(|doc| matches!(doc, Document::Snippet { package_id: Some(package), .. } if *package == id))
            .count();
        self.text(tr!("snippet_count", count = count as u64))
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
