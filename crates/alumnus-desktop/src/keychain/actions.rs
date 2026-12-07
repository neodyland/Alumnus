use gpui::{ClipboardItem, WeakEntity, Window, prelude::*, px};
use gpui_component::menu::PopupMenu;
use gpui_kit_assets::IconName;
use uuid::Uuid;

use super::{Keychain, Mode};
use crate::{
    tr,
    ui::{
        self,
        confirmation_dialog::{Confirmation, confirm_action},
        remove_dialog::{RemoveDialog, RemovePreview},
    },
};

pub(super) type OpenKeyMenu = ui::OpenPopup<Uuid>;

impl Keychain {
    pub(super) fn identity_menu(
        session: WeakEntity<Self>,
        id: Uuid,
        menu: PopupMenu,
        _: &mut Window,
        cx: &mut Context<PopupMenu>,
    ) -> PopupMenu {
        let Some(owner) = session.upgrade() else {
            return menu;
        };
        let keychain = owner.read(cx);
        let Some(record) = keychain
            .private
            .identities
            .iter()
            .find(|record| record.document.key().id == id)
        else {
            return menu;
        };
        let blocked = keychain.pending || keychain.export_open || keychain.remove_target.is_some();
        let edit = session.clone();
        menu.min_w(px(190.))
            .item(
                ui::popup_menu_item(keychain.text(tr!("edit")), IconName::Pencil)
                    .disabled(blocked)
                    .on_click(move |_, window, cx| {
                        let _ =
                            edit.update(cx, |keychain, cx| keychain.edit_identity(id, window, cx));
                    }),
            )
            .item(
                ui::popup_menu_item(keychain.text(tr!("remove_record")), IconName::Trash)
                    .disabled(blocked || !record.identity.links.is_empty())
                    .on_click(move |_, window, cx| {
                        let _ = session.update(cx, |keychain, cx| {
                            keychain.confirm_identity_removal(id, window, cx)
                        });
                    }),
            )
    }

    pub(super) fn confirm_identity_removal(
        &mut self,
        id: Uuid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.pending || self.export_open {
            return;
        }
        let Some(record) = self
            .private
            .identities
            .iter()
            .find(|record| record.document.key().id == id && record.identity.links.is_empty())
        else {
            return;
        };
        let location = record.location;
        let document = record.document.clone();
        confirm_action(
            window,
            cx,
            self.messages.clone(),
            Confirmation {
                title: self.text(tr!("identity_remove")),
                description: self.text(tr!(
                    "identity_confirm_remove",
                    label = record.identity.label.as_str()
                )),
                action_id: "confirm-remove-identity",
                destructive: true,
                action_label: self.text(tr!("identity_remove")),
                enabled: true,
            },
            move |keys, window, cx| {
                if keys.pending
                    || !keys
                        .private
                        .identities
                        .iter()
                        .any(|record| record.location == location && record.document == document)
                {
                    return;
                }
                let Some(destination) = keys.private.destination(location) else {
                    return;
                };
                let had_autosave = keys.timer.take().is_some();
                keys.pending = true;
                let work = keys
                    .runtime
                    .spawn(async move { destination.vault.delete(document).await });
                cx.spawn_in(window, async move |this, cx| {
                    let removed = matches!(work.await, Ok(Ok(())));
                    let _ = this.update_in(cx, |this, window, cx| {
                        this.pending = false;
                        if removed {
                            this.private.identities.retain(|record| {
                                record.location != location || record.document.key().id != id
                            });
                            if this
                                .identity_editor
                                .as_ref()
                                .is_some_and(|editor| editor.id == id)
                            {
                                this.dismiss_editor(window, cx);
                            }
                            this.sync_private(None, cx);
                        }
                        if had_autosave {
                            if this.identity_editor.is_some() {
                                this.schedule_identity_save(window, cx);
                            } else if this.editor.is_some() {
                                this.schedule_save(window, cx);
                            }
                        }
                        if !removed {
                            let error = this.text(tr!("private_vault_error"));
                            this.error = Some(error.clone());
                            this.private.status = Some(error);
                        }
                        cx.notify();
                    });
                })
                .detach();
                cx.notify();
            },
        );
    }

    pub(super) fn key_menu(
        session: WeakEntity<Self>,
        id: Uuid,
        menu: PopupMenu,
        window: &mut Window,
        cx: &mut Context<PopupMenu>,
    ) -> PopupMenu {
        let Some(keychain) = session.upgrade() else {
            return menu;
        };
        let state = keychain.read(cx);
        if state.pending
            || state.export_open
            || state.remove_target.is_some()
            || !state.entries.iter().any(|entry| entry.id == id)
        {
            return menu;
        }
        let edit = state.text(tr!("edit"));
        let copy = state.text(tr!("copy_public_key"));
        let export = state.text(tr!("export_key_to_host"));
        let remove = state.text(tr!("remove_record"));

        OpenKeyMenu::track(
            session.clone(),
            |keychain| &mut keychain.open_menu,
            id,
            window,
            cx,
        );
        let edit_session = session.clone();
        let copy_session = session.clone();
        let export_session = session.clone();
        menu.min_w(px(190.))
            .item(
                ui::popup_menu_item(edit, IconName::Pencil).on_click(move |_, window, cx| {
                    let _ = edit_session
                        .update(cx, |keychain, cx| keychain.edit(Mode::Edit(id), window, cx));
                }),
            )
            .item(
                ui::popup_menu_item(copy, IconName::Copy).on_click(move |_, _, cx| {
                    let _ =
                        copy_session.update(cx, |keychain, cx| keychain.copy_public_key(id, cx));
                }),
            )
            .item(
                ui::popup_menu_item(export, IconName::Upload).on_click(move |_, window, cx| {
                    let _ = export_session
                        .update(cx, |keychain, cx| keychain.export_key(id, window, cx));
                }),
            )
            .item(
                ui::popup_menu_item(remove, IconName::Trash).on_click(move |_, window, cx| {
                    let _ =
                        session.update(cx, |keychain, cx| keychain.request_remove(id, window, cx));
                }),
            )
    }

    pub(super) fn copy_public_key(&mut self, id: Uuid, cx: &mut Context<Self>) {
        if let Some(entry) = self.entries.iter().find(|entry| entry.id == id) {
            cx.write_to_clipboard(ClipboardItem::new_string(entry.public_key.clone()));
            self.copy_feedback =
                Some((id, ui::copy_feedback(cx, |this| this.copy_feedback = None)));
        }
    }

    pub(super) fn request_remove(&mut self, id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        if self.pending || self.remove_target.is_some() {
            return;
        }
        if self
            .private
            .identities
            .iter()
            .any(|record| record.identity.key == Some(id))
        {
            let message = self.text(tr!("identity_key_in_use"));
            self.private.status = Some(message.clone());
            self.error = Some(message);
            cx.notify();
            return;
        }
        let Some(entry) = self.entries.iter().find(|entry| entry.id == id).cloned() else {
            return;
        };
        if self
            .editor
            .as_ref()
            .is_some_and(|editor| editor.mode == Mode::Edit(id))
        {
            self.timer = None;
        } else {
            self.flush(window, cx);
        }
        self.remove_target = Some(id);
        let dialog_state = RemoveDialog::new(cx);
        let session = cx.entity().downgrade();
        RemoveDialog::open_deferred(window, cx, move |dialog, _, cx| {
            let Some(keychain) = session.upgrade() else {
                return dialog;
            };
            let keychain = keychain.read(cx);
            let submit = session.clone();
            let dismiss = session.clone();
            dialog_state.build(
                dialog,
                RemovePreview {
                    title: keychain.text(tr!("remove_key_title")),
                    description: keychain.text(tr!("remove_key_description")),
                    name: entry.label.clone(),
                    summary: keychain
                        .text(tr!("key_type_value", algorithm = entry.algorithm_label())),
                    icon: IconName::Key,
                },
                &keychain.messages,
                !keychain.pending && keychain.remove_target == Some(id),
                move |_, cx| {
                    submit
                        .update(cx, |keychain, cx| keychain.delete(id, cx))
                        .unwrap_or(false)
                },
                move |window, cx| {
                    let _ = dismiss.update(cx, |keychain, cx| {
                        if keychain.remove_target != Some(id) {
                            return;
                        }
                        keychain.remove_target = None;
                        if keychain.error.is_none()
                            && keychain
                                .editor
                                .as_ref()
                                .is_some_and(|editor| editor.mode == Mode::Edit(id))
                        {
                            keychain.schedule_save(window, cx);
                        }
                        cx.notify();
                    });
                },
            )
        });
        cx.notify();
    }
}
