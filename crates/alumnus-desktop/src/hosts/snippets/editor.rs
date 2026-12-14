use alumnus_sync_protocol::InvalidField;
use gpui::{Div, SharedString, Window, div, prelude::*, px};
use gpui_component::{
    Disableable as _,
    button::{Button, ButtonVariants as _},
    menu::{DropdownMenu as _, PopupMenuItem},
};
use gpui_kit_assets::IconName;

use super::{
    Document, EntityKind, Hosts, Library, SnippetAction, SnippetEditor, Uuid, snippet_name,
};
use crate::{
    hosts::Workspace,
    tr,
    ui::{self, MUTED, value_menu},
};

impl Hosts {
    pub(super) fn snippet_editor_panel(
        &self,
        editor: &SnippetEditor,
        narrow: bool,
        cx: &Context<Self>,
    ) -> Div {
        let library = editor.library;
        let document = editor.document(cx);
        let validation = document.validate();
        let valid = validation.is_ok();
        let draft = editor.draft;
        let package = editor.script.is_none();
        let writable = self.cloud.can_write(library) && !self.pending && self.snippets.show_editor;
        let title = match (editor.original.is_some(), package) {
            (false, true) => tr!("new_snippet_package_details"),
            (true, true) => tr!("snippet_package_details"),
            (false, false) => tr!("new_snippet_details"),
            (true, false) => tr!("snippet_details"),
        };
        let saving = self.autosave.saving_draft(draft) || self.snippets.timer.is_some() && valid;
        let weak = cx.weak_entity();
        let original = editor.original.clone();
        let remove = self.text(tr!("remove_snippet"));
        let name = self.text(if package {
            tr!("snippet_package_name")
        } else {
            tr!("snippet_description")
        });
        let field = ui::FloatingField::input(&editor.name, name).disabled(!writable);
        ui::inspector_panel(narrow)
            .child(
                ui::inspector_header()
                    .px_4()
                    .child(ui::inspector_title(self.text(title)))
                    .child(ui::save_indicator(
                        "snippet-save-status",
                        saving,
                        editor.original.as_ref() == Some(&document),
                        &self.messages,
                        cx,
                    ))
                    .when(editor.original.is_some() && writable, |header| {
                        header.child(
                            ui::icon_button(
                                "snippet-actions",
                                IconName::Ellipsis,
                                self.text(tr!("snippet_actions")),
                            )
                            .ghost()
                            .dropdown_menu(move |menu, _, _| {
                                let weak = weak.clone();
                                let original = original.clone();
                                menu.item(
                                    ui::popup_menu_item(remove.clone(), IconName::Trash).on_click(
                                        move |_, window, cx| {
                                            if let Some(original) = &original {
                                                let _ = weak.update(cx, |hosts, cx| {
                                                    hosts.snippets.timer = None;
                                                    hosts.request_delete(
                                                        library,
                                                        original.clone(),
                                                        window,
                                                        cx,
                                                    );
                                                });
                                            }
                                        },
                                    ),
                                )
                            }),
                        )
                    })
                    .child(
                        ui::inspector_close(
                            "close-snippet-editor",
                            self.text(tr!("close_details")),
                        )
                        .disabled(self.moving_storage)
                        .on_click(cx.listener(|hosts, _, window, cx| {
                            hosts.open_new_inspector(window, cx, |hosts, _, cx| {
                                hosts.close_snippet_editor(cx)
                            });
                        })),
                    ),
            )
            .child(
                crate::ui::vertical_scroll(div().id("snippet-editor-scroll"), &editor.scroll)
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .p_4()
                    .gap_3()
                    .child(editor.storage_picker.render(
                        "snippet-storage",
                        self.text(tr!("snippet_storage")),
                        !writable || !self.can_change_snippet_storage(editor.draft),
                    ))
                    .child(ui::section_surface().gap_3().child(field).when_some(
                        editor.script.as_ref(),
                        |body, script| {
                            body.child(self.snippet_package_picker(editor, writable, cx))
                                .child(
                                    ui::FloatingField::textarea(
                                        script,
                                        self.text(tr!("snippet_script")),
                                        px(126.),
                                    )
                                    .disabled(!writable),
                                )
                        },
                    ))
                    .children(
                        validation
                            .err()
                            .filter(|field| match (&document, field) {
                                (Document::Snippet { script, .. }, InvalidField::Script) => {
                                    !script.is_empty() || editor.original.is_some()
                                }
                                (Document::SnippetPackage { name, .. }, InvalidField::Name) => {
                                    !name.is_empty() || editor.original.is_some()
                                }
                                _ => true,
                            })
                            .map(|field| {
                                div()
                                    .text_size(px(crate::ui::TEXT_XS))
                                    .text_color(ui::ERROR.rgb())
                                    .child(self.validation_message(field))
                            }),
                    )
                    .when(!package, |body| {
                        body.when(writable || !editor.inputs.is_empty(), |body| {
                            body.child(self.snippet_inputs_editor(editor, writable, cx))
                        })
                        .child(self.share_snippet(editor, valid, cx))
                        .child(self.snippet_targets(editor, writable, cx))
                        .child({
                            let copy = document.clone();
                            let copied = self.snippets.snippet_copy.as_ref().is_some_and(
                                |(scope, id, _)| *scope == library && *id == editor.id,
                            );
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(self.run_button(library, document, valid, cx))
                                .child(
                                    ui::copy_button(
                                        "copy-snippet",
                                        copied,
                                        self.text(tr!("copy")),
                                        &self.messages,
                                    )
                                    .disabled(!valid)
                                    .on_click(cx.listener(
                                        move |hosts, _, window, cx| {
                                            hosts.use_snippet(
                                                library,
                                                &copy,
                                                SnippetAction::Copy,
                                                window,
                                                cx,
                                            );
                                        },
                                    )),
                                )
                        })
                    }),
            )
            .children(
                editor
                    .move_to
                    .filter(|_| self.snippets.show_editor)
                    .map(|destination| self.snippet_storage_confirmation(editor, destination, cx)),
            )
    }

    fn snippet_package_picker(
        &self,
        editor: &SnippetEditor,
        writable: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let prompt = self.text(tr!("snippet_add_package"));
        let package = editor
            .package
            .and_then(|id| self.snippet_document(editor.library, id, EntityKind::SnippetPackage));
        let (label, accessible_name) = package.map_or_else(
            || (prompt.clone(), prompt.clone()),
            |doc| {
                let name = snippet_name(doc);
                (
                    name.to_owned(),
                    self.text(tr!("field_value", label = prompt.as_str(), value = name)),
                )
            },
        );
        let draft = editor.draft;
        value_menu::Field {
            id: "snippet-package-picker",
            popup_id: "snippet-package-menu-open",
            glyph: IconName::Package,
            label: label.into(),
            value: SharedString::default(),
            accessible_name,
            focus: &editor.package_focus,
            menu: editor.package_menu.clone(),
            chevron: true,
            enabled: writable,
            loading: false,
        }
        .render(cx.listener(move |hosts, _, window, cx| {
            hosts.open_snippet_package_menu(draft, window, cx)
        }))
    }

    fn open_snippet_package_menu(
        &mut self,
        draft: Uuid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = self
            .snippets
            .editor
            .as_ref()
            .filter(|editor| editor.draft == draft)
        else {
            return;
        };
        let library = editor.library;
        if !self.snippets.show_editor
            || self.pending
            || !self.cloud.can_write(library)
            || editor.package_menu.is_some()
        {
            return;
        }
        let selected = editor.package.filter(|&id| {
            self.snippet_document(library, id, EntityKind::SnippetPackage)
                .is_some()
        });
        let options = std::iter::once((None, self.text(tr!("snippet_no_package")))).chain(
            self.library_documents(library).iter().filter_map(|doc| {
                if let Document::SnippetPackage { id, name } = doc {
                    Some((Some(*id), name.clone()))
                } else {
                    None
                }
            }),
        );
        let hosts = cx.weak_entity();
        let menu = value_menu::open(
            window,
            cx,
            self.text(tr!("snippet_add_package")),
            editor.package_focus.clone(),
            |menu| {
                let menu = menu.scrollable(true);
                options.fold(menu, |menu, (id, label)| {
                    let hosts = hosts.clone();
                    menu.item(
                        value_menu::option(label.into(), SharedString::default())
                            .checked(id == selected)
                            .on_click(move |_, _, cx| {
                                let _ = hosts.update(cx, |hosts, cx| {
                                    hosts.set_snippet_package(draft, library, id, cx);
                                });
                            }),
                    )
                })
            },
            move |hosts| {
                hosts
                    .snippets
                    .editor
                    .as_mut()
                    .filter(|editor| editor.draft == draft)
                    .map(|editor| &mut editor.package_menu)
            },
        );
        if let Some(editor) = self.snippets.editor.as_mut() {
            editor.package_menu = Some(menu);
            cx.notify();
        }
    }

    fn snippet_targets(&self, editor: &SnippetEditor, writable: bool, cx: &Context<Self>) -> Div {
        let library = editor.library;
        let targets: Vec<_> = self
            .library_documents(library)
            .iter()
            .filter_map(|doc| {
                if let Document::Profile { id, name, .. } = doc {
                    Some((*id, name.clone()))
                } else {
                    None
                }
            })
            .collect();
        let selected = editor.targets.clone();
        let draft = editor.draft;
        let weak = cx.weak_entity();
        ui::section(self.text(tr!("snippet_targets")))
            .gap_3()
            .child(
                div()
                    .text_color(MUTED.rgb())
                    .text_size(px(crate::ui::TEXT_XS))
                    .child(self.text(tr!("snippet_targets_description"))),
            )
            .children(selected.iter().map(|id| {
                let label = targets
                    .iter()
                    .find(|(host, _)| host == id)
                    .map(|(_, name)| name.clone())
                    .unwrap_or_else(|| self.text(tr!("snippet_target_missing")));
                let id = *id;
                ui::record_card(div(), false)
                    .id(SharedString::from(format!("snippet-target-{id}")))
                    .flex()
                    .items_center()
                    .gap_2()
                    .p_2()
                    .child(ui::record_icon(IconName::Server, 32., ui::ICON_ACCENT_BG))
                    .child(div().flex_1().truncate().child(label))
                    .when(writable, |row| {
                        row.child(
                            ui::icon_button(
                                "remove-snippet-target",
                                IconName::X,
                                self.text(tr!("snippet_remove_target")),
                            )
                            .ghost()
                            .on_click(cx.listener(
                                move |hosts, _, _, cx| hosts.toggle_snippet_target(id, cx),
                            )),
                        )
                    })
            }))
            .child(
                Button::new("snippet-add-targets")
                    .link()
                    .w_full()
                    .label(self.text(tr!("snippet_add_targets")))
                    .disabled(!writable || targets.is_empty())
                    .dropdown_menu(move |menu, _, _| {
                        targets
                            .iter()
                            .fold(menu.min_w(px(190.)), |menu, (id, label)| {
                                let weak = weak.clone();
                                let id = *id;
                                menu.item(
                                    PopupMenuItem::new(label.clone())
                                        .checked(selected.contains(&id))
                                        .on_click(move |_, _, cx| {
                                            let _ = weak.update(cx, |hosts, cx| {
                                                if hosts
                                                    .snippets
                                                    .editor
                                                    .as_ref()
                                                    .is_some_and(|editor| editor.draft == draft)
                                                {
                                                    hosts.toggle_snippet_target(id, cx);
                                                }
                                            });
                                        }),
                                )
                            })
                    }),
            )
    }

    fn share_snippet(&self, editor: &SnippetEditor, valid: bool, cx: &Context<Self>) -> Div {
        let source = editor.library;
        let document = editor.document(cx);
        let teams: Vec<_> = self
            .cloud
            .libraries()
            .filter(|&library| {
                matches!(library, Library::Team(..))
                    && library != source
                    && self.cloud.can_write(library)
            })
            .map(|library| (library, library.label(self)))
            .collect();
        let manage = matches!(source, Library::Team(..));
        let manage_label = self.text(tr!("snippet_manage_sharing"));
        let weak = cx.weak_entity();
        ui::section_surface().child(
            Button::new("share-snippet")
                .ghost()
                .w_full()
                .label(self.text(tr!("share_snippet")))
                .icon(ui::icon(IconName::Users, 14.))
                .disabled(!valid || teams.is_empty() && !manage)
                .dropdown_menu(move |mut menu, _, _| {
                    if manage {
                        let weak = weak.clone();
                        menu = menu.item(PopupMenuItem::new(manage_label.clone()).on_click(
                            move |_, window, cx| {
                                let _ = weak.update(cx, |hosts, cx| {
                                    hosts.switch_workspace(Workspace::CloudSync, window, cx)
                                });
                            },
                        ));
                    }
                    teams.iter().fold(menu, |menu, (library, label)| {
                        let library = *library;
                        let weak = weak.clone();
                        let document = document.clone();
                        menu.item(PopupMenuItem::new(label.clone()).on_click(
                            move |_, window, cx| {
                                let _ = weak.update(cx, |hosts, cx| {
                                    if let Document::Snippet {
                                        name,
                                        script,
                                        inputs,
                                        ..
                                    } = &document
                                        && hosts.cloud.can_write(library)
                                    {
                                        hosts.edit_snippet(
                                            library,
                                            Document::Snippet {
                                                id: Uuid::new_v4(),
                                                name: name.clone(),
                                                script: script.clone(),
                                                inputs: inputs.clone(),
                                                package_id: None,
                                                targets: Vec::new(),
                                            },
                                            false,
                                            window,
                                            cx,
                                        );
                                        hosts.flush_snippet(cx);
                                    }
                                });
                            },
                        ))
                    })
                }),
        )
    }
}
