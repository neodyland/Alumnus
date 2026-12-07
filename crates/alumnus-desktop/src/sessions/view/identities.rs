use alumnus_client_core::ssh::MethodKind;
use gpui::{Div, Entity, div, prelude::*, px};
use gpui_component::{
    Disableable as _,
    button::{Button, ButtonVariants as _},
    input::{Input, InputState},
};
use gpui_kit_assets::IconName;

use crate::{
    keychain::ConnectionIdentity,
    sessions::{AuthChoice, Session},
    tr, ui,
};

impl Session {
    pub(super) fn username_step(&self, input: &Entity<InputState>, cx: &Context<Self>) -> Div {
        let username = input.read(cx).value();
        let enabled = alumnus_sync_protocol::valid_text(username.trim(), 255);
        let identities = self
            .keychain
            .read(cx)
            .connection_identities(self.cloud_connection);
        let selected = self.identities.get(&self.active_hop).copied().filter(|id| {
            identities
                .iter()
                .any(|identity| identity.id == *id && identity.username == username.as_ref())
        });
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                Input::new(input)
                    .aria_label(self.text(tr!("username")))
                    .h(px(ui::FIELD_HEIGHT)),
            )
            .when(!identities.is_empty(), |body| {
                body.child(self.identity_list(identities, selected, Some(input.clone()), cx))
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(self.close_button(cx))
                    .child(
                        Button::new("submit-username")
                            .label(self.text(tr!("submit_authentication")))
                            .primary()
                            .h(px(ui::FIELD_HEIGHT))
                            .disabled(!enabled)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.submit_username(window, cx)),
                            ),
                    ),
            )
    }

    pub(super) fn authentication_identity_picker(
        &self,
        choice: &AuthChoice,
        cx: &Context<Self>,
    ) -> Option<Div> {
        let identities: Vec<_> = self
            .keychain
            .read(cx)
            .connection_identities(self.cloud_connection)
            .into_iter()
            .filter(|identity| {
                identity.username == self.active_target().username
                    && (identity.key && choice.methods.contains(&MethodKind::PublicKey)
                        || identity.password && choice.methods.contains(&MethodKind::Password))
            })
            .collect();
        if identities.is_empty() {
            return None;
        }
        let show = self.show_auth_identities;
        let busy = self.auth_work.is_some();
        Some(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    Button::new("pick-authentication-identity")
                        .ghost()
                        .icon(ui::icon(IconName::Contact, 16.))
                        .label(self.text(tr!("use_saved_identity")))
                        .aria_expanded(show)
                        .disabled(busy)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.show_auth_identities = !this.show_auth_identities;
                            if this.show_auth_identities {
                                cx.focus_view(&this.identity_search, window);
                            } else {
                                this.focus_current(window, cx);
                            }
                            cx.notify();
                        })),
                )
                .when(show, |panel| {
                    panel.child(self.identity_list(identities, None, None, cx))
                }),
        )
    }

    fn identity_list(
        &self,
        identities: Vec<ConnectionIdentity>,
        selected: Option<uuid::Uuid>,
        username: Option<Entity<InputState>>,
        cx: &Context<Self>,
    ) -> Div {
        let query = self.identity_search.read(cx).value().trim().to_lowercase();
        let identities = identities
            .into_iter()
            .filter(|entry| entry.matches(&query))
            .collect::<Vec<_>>();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Input::new(&self.identity_search)
                            .appearance(false)
                            .prefix(ui::icon(IconName::Search, 15.))
                            .aria_label(self.text(tr!("search_identities")))
                            .flex_1()
                            .min_w_0(),
                    )
                    .when_some(username, |row, username| {
                        row.child(
                            ui::icon_button(
                                "focus-identity-username",
                                IconName::Keyboard,
                                self.text(tr!("username")),
                            )
                            .ghost()
                            .on_click(move |_, window, cx| {
                                use gpui::Focusable as _;
                                username.focus_handle(cx).focus(window, cx);
                            }),
                        )
                    }),
            )
            .child(
                ui::vertical_scroll(div().id("connection-identities"), &self.identity_scroll)
                    .flex()
                    .flex_col()
                    .gap_2()
                    .max_h(px(180.))
                    .when(identities.is_empty(), |list| {
                        list.child(
                            div()
                                .px_2()
                                .py_1()
                                .text_color(ui::MUTED.rgb())
                                .child(self.text(tr!("no_matching_identities"))),
                        )
                    })
                    .children(identities.into_iter().map(|identity| {
                        let id = identity.id;
                        let summary = identity.summary(&self.messages, None);
                        let selected = selected == Some(id);
                        let button = Button::new(gpui::SharedString::from(format!(
                            "connection-identity-{id}"
                        )))
                        .accessibility_label(identity.label.clone())
                        .disabled(self.auth_work.is_some())
                        .child(ui::record_card_content(
                            IconName::Contact,
                            identity.label,
                            Some(summary),
                        ))
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.choose_connection_identity(id, window, cx)
                            },
                        ));
                        ui::record_card(div().w_full().flex().flex_shrink_0(), selected)
                            .child(ui::record_card_button(button, false, selected, cx))
                    })),
            )
    }
}
