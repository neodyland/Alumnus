use alumnus_client_core::replica::{RecordMove, StorageMove};
use gpui::{Window, div, prelude::*, px};
use gpui_component::{
    Disableable as _,
    button::{Button, ButtonVariants as _},
};

use super::{Document, Hosts, Library, SnippetEditor, Uuid};
use crate::{
    hosts::{
        EntityKey,
        storage::{MoveOrigin, StoragePicker, assign_new_id},
        wrapping_button,
    },
    tr,
    ui::{DIVIDER, MUTED, TEXT_SM},
};

impl Hosts {
    pub(in crate::hosts) fn snippet_storage_library(&self) -> Option<Library> {
        Some(self.snippets.editor.as_ref()?.library)
    }

    pub(in crate::hosts) fn snippet_storage_picker_mut(&mut self) -> Option<&mut StoragePicker> {
        Some(&mut self.snippets.editor.as_mut()?.storage_picker)
    }

    pub(in crate::hosts) fn can_change_snippet_storage(&self, draft: Uuid) -> bool {
        self.snippets.show_editor
            && !self.storage_busy()
            && self
                .snippets
                .editor
                .as_ref()
                .is_some_and(|editor| editor.draft == draft && self.cloud.can_write(editor.library))
    }

    pub(in crate::hosts) fn change_snippet_storage(
        &mut self,
        draft: Uuid,
        destination: Library,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_change_snippet_storage(draft) || !self.cloud.can_write(destination) {
            return;
        }
        let Some(editor) = self.snippets.editor.as_ref() else {
            return;
        };
        if self.cloud.same_vault(editor.library, destination) {
            self.cancel_snippet_storage(draft, cx);
            return;
        }
        let mut document = editor.document(cx);
        let lost_links = StorageMove::retain_snippet_links(&mut document, |key| {
            self.snippet_destination_contains(destination, key)
        });
        if let Some(editor) = self.snippets.editor.as_mut() {
            editor.move_to = Some(destination);
            editor.package_menu = None;
        }
        if self
            .snippets
            .editor
            .as_ref()
            .is_some_and(|editor| editor.original.is_none())
            && !lost_links
        {
            self.move_snippet_storage(draft, destination, false, window, cx);
        } else {
            self.focus.focus(window, cx);
            cx.notify();
        }
    }

    fn cancel_snippet_storage(&mut self, draft: Uuid, cx: &mut Context<Self>) {
        if let Some(editor) = &mut self.snippets.editor
            && editor.draft == draft
        {
            editor.move_to = None;
            cx.notify();
        }
    }

    fn snippet_destination_contains(&self, destination: Library, key: EntityKey) -> bool {
        self.library_documents(destination)
            .iter()
            .any(|record| record.key() == key)
    }

    fn move_snippet_storage(
        &mut self,
        draft: Uuid,
        destination: Library,
        include_members: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_change_snippet_storage(draft) || !self.cloud.can_write(destination) {
            return;
        }
        let Some(editor) = self
            .snippets
            .editor
            .as_ref()
            .filter(|editor| editor.move_to == Some(destination))
        else {
            return;
        };
        let source = editor.library;
        if self.cloud.same_vault(source, destination) {
            return;
        }
        let contains = |key| self.snippet_destination_contains(destination, key);
        let mut document = editor.document(cx);
        StorageMove::retain_snippet_links(&mut document, contains);
        let Some(original) = editor.original.clone() else {
            self.apply_snippet_destination(draft, destination, document, false);
            self.schedule_snippet_save(cx);
            return;
        };
        if let Err(error) = document.validate() {
            self.show_validation_error(error, cx);
            return;
        }
        assign_new_id(&mut document);
        let key = original.key();
        let members = (include_members && matches!(original, Document::SnippetPackage { .. }))
            .then(|| {
                self.library_documents(source)
                    .iter()
                    .filter_map(|record| {
                        let Document::Snippet {
                            package_id: Some(package),
                            ..
                        } = record
                        else {
                            return None;
                        };
                        if *package != key.id {
                            return None;
                        }
                        let mut destination = record.clone();
                        assign_new_id(&mut destination);
                        StorageMove::retain_snippet_links(&mut destination, |candidate| {
                            candidate == key || contains(candidate)
                        });
                        Some(RecordMove {
                            source: record.clone(),
                            destination,
                        })
                    })
                    .collect()
            });
        let transfer = StorageMove::record(
            RecordMove {
                source: original,
                destination: document,
            },
            members,
        );
        self.snippets.timer = None;
        self.run_storage_move(
            source,
            destination,
            transfer,
            MoveOrigin::Snippet { draft, key },
            window,
            cx,
        );
    }

    pub(in crate::hosts) fn finish_snippet_storage_move(
        &mut self,
        draft: Uuid,
        source: Library,
        key: EntityKey,
        destination: Library,
        document: Document,
        cx: &mut Context<Self>,
    ) {
        if matches!(document, Document::SnippetPackage { .. }) {
            if self.snippets.package == Some((source, key.id)) {
                self.snippets.package = Some((destination, document.key().id));
            }
            self.snippets.rail.forget_package((source, key.id));
        } else if self
            .snippets
            .package
            .is_some_and(|(library, _)| library == source)
        {
            self.snippets.package = None;
        }
        self.apply_snippet_destination(draft, destination, document, true);
        cx.notify();
    }

    fn apply_snippet_destination(
        &mut self,
        draft: Uuid,
        destination: Library,
        document: Document,
        saved: bool,
    ) {
        let Some(editor) = self
            .snippets
            .editor
            .as_mut()
            .filter(|editor| editor.draft == draft)
        else {
            return;
        };
        editor.library = destination;
        editor.id = document.key().id;
        editor.move_to = None;
        editor.package_menu = None;
        if let Document::Snippet {
            package_id,
            targets,
            ..
        } = &document
        {
            editor.package = *package_id;
            editor.targets.clone_from(targets);
        }
        editor.original = saved.then_some(document);
    }

    pub(super) fn snippet_storage_confirmation(
        &self,
        editor: &SnippetEditor,
        destination: Library,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let draft = editor.draft;
        let package = editor.script.is_none();
        let location = if destination == Library::Local {
            self.text(tr!("host_card_local"))
        } else {
            destination.label(self)
        };
        let prompt = if package {
            self.text(tr!(
                "snippet_move_package_prompt",
                location = location.as_str()
            ))
        } else {
            self.text(tr!("snippet_move_prompt", location = location.as_str()))
        };
        let disabled =
            !self.can_change_snippet_storage(draft) || !self.cloud.can_write(destination);
        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .gap_2()
            .p_4()
            .border_t_1()
            .border_color(DIVIDER.rgb())
            .child(prompt)
            .when(package, |panel| {
                panel.child(
                    div()
                        .text_size(px(TEXT_SM))
                        .text_color(MUTED.rgb())
                        .child(self.text(tr!("snippet_move_package_help"))),
                )
            })
            .child(
                div()
                    .text_size(px(TEXT_SM))
                    .text_color(MUTED.rgb())
                    .child(self.text(if package {
                        tr!("snippet_move_package_links")
                    } else {
                        tr!("snippet_move_links")
                    })),
            )
            .when(editor.original.is_some(), |panel| {
                panel.child(
                    div()
                        .text_size(px(TEXT_SM))
                        .text_color(MUTED.rgb())
                        .child(self.text(tr!("snippet_move_startup_links"))),
                )
            })
            .child(
                wrapping_button(
                    "move-snippet-storage",
                    self.text(if package {
                        tr!("snippet_move_package_all")
                    } else {
                        tr!("snippet_confirm_move")
                    }),
                )
                .primary()
                .disabled(disabled)
                .on_click(cx.listener(move |hosts, _, window, cx| {
                    hosts.move_snippet_storage(draft, destination, package, window, cx)
                })),
            )
            .when(package, |panel| {
                panel.child(
                    wrapping_button(
                        "move-snippet-package-only",
                        self.text(tr!("snippet_move_package_only")),
                    )
                    .outline()
                    .disabled(disabled)
                    .on_click(cx.listener(move |hosts, _, window, cx| {
                        hosts.move_snippet_storage(draft, destination, false, window, cx)
                    })),
                )
            })
            .child(
                Button::new("cancel-snippet-storage")
                    .label(self.text(tr!("cancel")))
                    .ghost()
                    .disabled(self.moving_storage)
                    .on_click(
                        cx.listener(move |hosts, _, _, cx| hosts.cancel_snippet_storage(draft, cx)),
                    ),
            )
    }
}
