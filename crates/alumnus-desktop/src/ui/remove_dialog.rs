use gpui::{App, Window, div, prelude::*, px};
use gpui_component::{WindowExt as _, dialog::Dialog};
use gpui_kit_assets::IconName;
use mf2::native::NativeI18n;

use super::confirmation_dialog::{Confirmation, ConfirmationDialog};
use crate::tr;

#[derive(Clone)]
pub struct RemoveDialog(ConfirmationDialog);

pub struct RemovePreview {
    pub title: String,
    pub description: String,
    pub name: String,
    pub summary: String,
    pub icon: IconName,
}

impl RemoveDialog {
    pub fn open_deferred(
        window: &mut Window,
        cx: &mut App,
        build: impl Fn(Dialog, &mut Window, &mut App) -> Dialog + 'static,
    ) {
        // Menus restore their previous focus before the dialog takes it.
        window.defer(cx, move |window, cx| {
            window.open_dialog(cx, build);
        });
    }

    pub fn new(cx: &mut App) -> Self {
        Self(ConfirmationDialog::new(cx))
    }

    pub fn build(
        &self,
        dialog: Dialog,
        preview: RemovePreview,
        messages: &NativeI18n,
        enabled: bool,
        confirm: impl Fn(&mut Window, &mut App) -> bool + 'static,
        dismiss: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Dialog {
        self.0.build(
            dialog,
            Confirmation {
                title: preview.title,
                description: preview.description,
                action_id: "confirm-remove",
                action_label: messages.format(&tr!("remove_record")),
                enabled,
                destructive: true,
            },
            messages,
            move || {
                Some(
                    super::record_card(div(), false)
                        .flex()
                        .items_center()
                        .px(px(10.))
                        .child(super::record_card_content(
                            preview.icon,
                            preview.name.clone(),
                            Some(preview.summary.clone()),
                        ))
                        .into_any_element(),
                )
            },
            confirm,
            dismiss,
        )
    }
}
