use super::*;

impl Hosts {
    pub(super) fn credential_fields(
        &self,
        profile: &ProfileFields,
        window: &Window,
        cx: &Context<Self>,
    ) -> Div {
        let form = &profile.credentials;
        if let Some(association) = &form.association {
            let links: Vec<_> = self
                .keychain
                .read(cx)
                .linked_identity_summaries(association)
                .collect();
            if !links.is_empty() {
                return div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .when(links.len() > 1, |body| {
                        body.child(
                            div()
                                .text_color(ERROR.rgb())
                                .child(self.text(tr!("identity_links_ambiguous"))),
                        )
                    })
                    .children(links.iter().map(|(id, label)| {
                        self.linked_identity_field(
                            profile,
                            *id,
                            label,
                            association,
                            links.len() == 1,
                            cx,
                        )
                    }));
            }
        }
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(Styled::h(
                Input::new(&form.password)
                    .aria_label(self.text(tr!("password")))
                    .prefix(ui::icon(IconName::LockKeyhole, 14.).text_color(MUTED.rgb()))
                    .mask_toggle()
                    .disabled(!form.ready || !form.password_allowed || form.username_invalid())
                    .bg(SURFACE.rgb()),
                px(crate::ui::FIELD_HEIGHT),
            ))
            .child(self.search_picker(
                &form.key_picker,
                form.ready && !form.username_invalid(),
                form.key.map(|_| self.text(tr!("clear_assigned_key"))),
                window,
                cx,
            ))
            .when(form.username_invalid(), |body| {
                body.child(
                    div()
                        .text_color(ERROR.rgb())
                        .child(self.text(tr!("username_invalid"))),
                )
            })
            .when(form.error, |body| {
                body.child(div().text_color(ERROR.rgb()).child(if form.ready {
                    self.text(tr!("host_credentials_save_failed"))
                } else {
                    self.text(tr!("host_credentials_load_failed"))
                }))
            })
    }

    fn linked_identity_field(
        &self,
        profile: &ProfileFields,
        id: Uuid,
        label: &str,
        association: &str,
        unique: bool,
        cx: &Context<Self>,
    ) -> Div {
        let association = association.to_owned();
        let group = self.editor.as_ref().and_then(|editor| {
            if !unique || profile.group_id.is_some() {
                return None;
            }
            let scope = match editor.library {
                Library::Local => None,
                Library::Cloud(cloud) => Some(cloud),
                Library::Team(..) => return None,
            };
            (self.cloud.can_write(editor.library)
                && self
                    .keychain
                    .read(cx)
                    .identity_options(scope)
                    .iter()
                    .any(|(identity, _)| *identity == id))
            .then_some(editor.library)
        });
        let hover = gpui::SharedString::from(format!("linked-identity-{id}"));
        ui::field_frame(div(), false)
            .flex()
            .items_center()
            .gap_2()
            .h(px(ui::FIELD_HEIGHT))
            .group(hover.clone())
            .child(ui::icon(IconName::Contact, 14.).text_color(MUTED.rgb()))
            .child(div().min_w_0().flex_1().truncate().child(label.to_owned()))
            .child(
                div()
                    .invisible()
                    .group_hover(hover, |style| style.visible())
                    .child(
                        ui::icon_button(
                            format!("unlink-host-identity-{id}"),
                            IconName::X,
                            self.text(tr!("identity_unlink")),
                        )
                        .ghost()
                        .size(px(24.))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.keychain.update(cx, |keychain, cx| {
                                keychain.unlink_identity(id, &association, cx)
                            });
                        })),
                    ),
            )
            .when_some(group, |row, library| {
                row.child(
                    ui::icon_button(
                        "group-from-identity",
                        IconName::Grid2x2Plus,
                        self.text(tr!("create_group")),
                    )
                    .icon(ui::icon(IconName::Grid2x2Plus, 15.).text_color(ui::ACCENT.rgb()))
                    .ghost()
                    .size(px(24.))
                    .disabled(self.pending || self.keychain.read(cx).busy())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.new_group_in(library, None, Some(id), window, cx);
                    })),
                )
            })
    }

    pub(super) fn has_linked_identity(&self, profile: &ProfileFields, cx: &App) -> bool {
        profile
            .credentials
            .association
            .as_deref()
            .is_some_and(|association| self.keychain.read(cx).has_identity_link(association))
    }

    pub(super) fn identity_suggestion(
        &self,
        profile: &ProfileFields,
        cx: &Context<Self>,
    ) -> Option<Div> {
        let form = &profile.credentials;
        let count = form.identity_matches.len();
        if form.username_invalid()
            || count < 2
            || form
                .association
                .as_deref()
                .is_some_and(|id| self.keychain.read(cx).has_identity_link(id))
        {
            return None;
        }
        Some(
            div()
                .flex()
                .items_start()
                .gap_2()
                .px_3()
                .py_2()
                .rounded(px(ui::SECTION_RADIUS))
                .bg(ui::CONTROL.rgb())
                .child(
                    div()
                        .pt_1()
                        .flex_shrink_0()
                        .child(ui::icon(IconName::Contact, 14.).text_color(MUTED.rgb())),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_start()
                        .flex_1()
                        .min_w_0()
                        .whitespace_normal()
                        .child(
                            div()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .child(self.text(tr!("identity_merge", count = count as u64))),
                        )
                        .child(self.text(tr!("identity_merge_detail")))
                        .child(
                            Button::new("merge-host-identity")
                                .link()
                                .h(px(22.))
                                .label(self.text(tr!("identity_create")))
                                .disabled(
                                    self.pending
                                        || self.autosave.busy()
                                        || self.keychain.read(cx).busy(),
                                )
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.create_host_identity(window, cx)
                                })),
                        ),
                )
                .child(
                    ui::icon_button(
                        "dismiss-identity-suggestion",
                        IconName::X,
                        self.text(tr!("identity_dismiss_suggestion")),
                    )
                    .ghost()
                    .size(px(22.))
                    .flex_shrink_0()
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(profile) = this
                            .editor
                            .as_mut()
                            .and_then(|editor| editor.profile.as_mut())
                        {
                            profile.credentials.clear_identity_suggestion();
                            cx.notify();
                        }
                    })),
                ),
        )
    }
}
