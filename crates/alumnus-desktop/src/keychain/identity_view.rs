use gpui::{AnyElement, Div, FontWeight, Pixels, SharedString, div, px};
use gpui_component::{
    Disableable as _, Selectable as _,
    button::{Button, ButtonVariants as _},
    menu::ContextMenuExt as _,
};
use gpui_kit_assets::IconName;

use super::{identities::IdentityEditor, *};
use crate::ui::{
    self, ERROR, MUTED, SURFACE,
    search_select::{SearchSelectField, SearchSelectMenu, choice_row},
};

impl Keychain {
    pub(super) fn identities(
        &self,
        inset: Pixels,
        sort: &crate::library_usage::Sort<'_>,
        cx: &Context<Self>,
    ) -> Div {
        let mut records = self.private.identities.iter().collect::<Vec<_>>();
        sort.by(
            &mut records,
            |record| record.identity.label.to_lowercase(),
            |record| record.usage_item(),
        );
        div()
            .flex()
            .flex_col()
            .when(self.list_view, |section| section.gap_4())
            .when(!self.list_view, |section| section.gap_3().pt_2())
            .child(
                div()
                    .when(self.list_view, |heading| heading.px(inset))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(self.text(tr!("identities"))),
            )
            .child(
                ui::record_rows(self.list_view).children(records.into_iter().map(|record| {
                    let id = record.document.key().id;
                    let keychain = cx.weak_entity();
                    let selected = self
                        .identity_editor
                        .as_ref()
                        .is_some_and(|editor| editor.id == id);
                    let button = Button::new(SharedString::from(format!("identity-{id}")))
                        .ghost()
                        .selected(selected)
                        .disabled(self.pending)
                        .when(!self.list_view, |card| ui::record_card(card, selected))
                        .accessibility_label(record.identity.label.clone())
                        .child(ui::record_card_content(
                            IconName::Contact,
                            record.identity.label.clone(),
                            Some(record.identity.username.clone()),
                        ))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.edit_identity(id, window, cx)
                        }));
                    self.keychain_record_row(
                        SharedString::from(format!("identity-row-{id}")),
                        button,
                        inset,
                        selected,
                        cx,
                    )
                    .context_menu(move |menu, window, cx| {
                        Self::identity_menu(keychain.clone(), id, menu, window, cx)
                    })
                })),
            )
    }

    fn identity_key_picker(
        &self,
        editor: &IdentityEditor,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let picker = &editor.key_picker;
        let select = picker.read(cx);
        let menu = (!self.pending && select.is_open(window, cx)).then(|| {
            let choices = self.identity_key_choices(editor.location, select.query(cx).as_str());
            let selected = select.selected_index(0, choices.len());
            let rows = choices
                .into_iter()
                .enumerate()
                .map(|(index, entry)| {
                    let id = entry.id;
                    let picker = picker.clone();
                    choice_row(
                        SharedString::from(format!("identity-key-{id}")),
                        entry.label.clone(),
                        index == selected,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.set_identity_key(&picker, Some(id), window, cx);
                    }))
                })
                .collect();
            SearchSelectMenu {
                rows,
                selected,
                empty: self.text(tr!("no_matching_keys")),
            }
        });
        let clear = (editor.key.is_some() && !self.pending).then(|| {
            let picker = picker.clone();
            ui::icon_button(
                "clear-identity-key",
                IconName::X,
                self.text(tr!("clear_assigned_key")),
            )
            .ghost()
            .on_click(cx.listener(move |this, _, window, cx| {
                this.set_identity_key(&picker, None, window, cx);
            }))
        });
        SearchSelectField {
            id: "identity-key-picker",
            label: self.text(tr!("key_field")),
            prefix: ui::icon(IconName::Key, 14.)
                .text_color(MUTED.rgb())
                .into_any_element(),
            chevron: false,
            enabled: !self.pending,
            clear,
            menu,
        }
        .render(picker, &editor.focus, cx)
    }

    pub(super) fn identity_details(
        &self,
        editor: &IdentityEditor,
        compact: bool,
        window: &Window,
        cx: &Context<Self>,
    ) -> Div {
        let is_new = editor.original.is_none();
        let identity_id = editor.id;
        ui::inspector_panel(compact)
            .child(
                ui::inspector_header()
                    .child(ui::inspector_title(if is_new {
                        self.text(tr!("new_identity"))
                    } else {
                        self.text(tr!("edit_identity"))
                    }))
                    .child(ui::save_indicator(
                        "identity-save-status",
                        self.timer.is_some() || editor.saving,
                        editor
                            .value(cx)
                            .is_some_and(|value| editor.is_saved(&value)),
                        &self.messages,
                        cx,
                    ))
                    .child(
                        ui::inspector_close("close-identity", self.text(tr!("close_details")))
                            .disabled(self.pending)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.close_editor(window, cx);
                            })),
                    ),
            )
            .child(
                ui::vertical_scroll(div().id("identity-details"), &self.details_scroll)
                    .track_focus(&editor.focus)
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .p_4()
                    .gap_3()
                    .child(self.location_control(&editor.storage_picker, "identity-location"))
                    .children(self.editor_unlock_panel(cx))
                    .when(editor.show_intro, |body| {
                        body.child(
                            div()
                                .p_3()
                                .rounded(px(crate::ui::SECTION_RADIUS))
                                .bg(crate::ui::DROP_TARGET.rgb())
                                .whitespace_normal()
                                .child(self.text(tr!("identity_intro"))),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_3()
                            .p_4()
                            .rounded(px(crate::ui::SECTION_RADIUS))
                            .bg(SURFACE.rgb())
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(ui::record_icon(
                                        IconName::Contact,
                                        36.,
                                        crate::ui::ICON_ACCENT_BG,
                                    ))
                                    .child(
                                        ui::FloatingField::input(
                                            &editor.label,
                                            self.text(tr!("key_label")),
                                        )
                                        .flex_1()
                                        .min_w_0()
                                        .disabled(self.pending),
                                    ),
                            )
                            .child(
                                ui::FloatingField::input(
                                    &editor.username,
                                    self.text(tr!("username")),
                                )
                                .prefix(IconName::User)
                                .disabled(self.pending),
                            )
                            .child(
                                ui::FloatingField::input(
                                    &editor.password,
                                    self.text(tr!("password")),
                                )
                                .prefix(IconName::LockKeyhole)
                                .mask_toggle()
                                .disabled(self.pending),
                            )
                            .child(self.identity_key_picker(editor, window, cx)),
                    )
                    .when(!editor.links.is_empty(), |body| {
                        body.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_2()
                                .p_4()
                                .rounded(px(crate::ui::SECTION_RADIUS))
                                .bg(SURFACE.rgb())
                                .child(
                                    div()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(self.text(tr!("identity_linked_to"))),
                                )
                                .children(editor.links.iter().map(|link| {
                                    let association = link.association.clone();
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .p_2()
                                        .rounded(px(crate::ui::CONTROL_RADIUS))
                                        .bg(ui::CONTROL.rgb())
                                        .child(ui::record_icon(
                                            IconName::Server,
                                            36.,
                                            crate::ui::ICON_ACCENT_BG,
                                        ))
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .truncate()
                                                .child(link.label.clone()),
                                        )
                                        .child(
                                            ui::icon_button(
                                                SharedString::from(format!("unlink-{association}")),
                                                IconName::X,
                                                self.text(tr!("identity_unlink")),
                                            )
                                            .ghost()
                                            .disabled(self.pending)
                                            .on_click(
                                                cx.listener(move |this, _, window, cx| {
                                                    if let Some(editor) = &mut this.identity_editor
                                                    {
                                                        editor.links.retain(|link| {
                                                            link.association != association
                                                        });
                                                    }
                                                    this.schedule_identity_save(window, cx);
                                                }),
                                            ),
                                        )
                                })),
                        )
                    })
                    .when(!is_new && editor.links.is_empty(), |body| {
                        body.child(
                            Button::new("remove-identity")
                                .ghost()
                                .label(self.text(tr!("identity_remove")))
                                .disabled(self.pending)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.confirm_identity_removal(identity_id, window, cx)
                                })),
                        )
                    })
                    .children(
                        self.error
                            .as_ref()
                            .map(|error| div().text_color(ERROR.rgb()).child(error.clone())),
                    ),
            )
    }
}
