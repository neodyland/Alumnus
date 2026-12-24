use crate::{
    appearance::Appearance,
    library_usage::{Page, Sort},
};
use alumnus_client_core::keys::{EcdsaCurve, MlDsaParameterSet};
use gpui::{
    Div, ElementId, ExternalPaths, FontWeight, Pixels, SharedString, Stateful, Window, div,
    prelude::*, px,
};
use gpui_component::{
    Disableable as _, Selectable as _,
    button::{Button, ButtonVariants as _},
    menu::ContextMenuExt as _,
    switch::Switch,
};
use gpui_kit_assets::IconName;

use super::{Editor, KeyType, Keychain, Mode, SaveIntent, editor::ClosingEditor};
use crate::{
    tr,
    ui::{self, ACCENT, BORDER, DIVIDER, ERROR, MUTED, SURFACE},
};

impl Render for Keychain {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.refresh_key_location_picker(window, cx);
        self.refresh_identity_location_picker(window, cx);
        let compact = window.viewport_size().width < px(760.);
        let open = self.editor.is_some() || self.identity_editor.is_some();
        let offset = self.details_motion.offset(open, window, cx);
        if offset.is_none() {
            self.closing_editor = None;
        }
        let closing = self.closing_editor.as_ref().map(|(editor, _)| editor);
        let editor = self.editor.as_ref().or(match closing {
            Some(ClosingEditor::Key(editor)) => Some(editor),
            _ => None,
        });
        let identity = self.identity_editor.as_ref().or(match closing {
            Some(ClosingEditor::Identity(editor)) => Some(editor),
            _ => None,
        });
        div()
            .relative()
            .flex()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .when(!compact || !open || self.export_open, |body| {
                body.child(self.library(compact, cx))
            })
            .when_some(
                editor.zip(offset).filter(|_| !self.export_open),
                |body, (editor, offset)| {
                    let panel = self.details(editor, compact, cx).when(!open, |panel| {
                        panel
                            .absolute()
                            .right_0()
                            .top_0()
                            .bottom_0()
                            .when(compact, |panel| panel.w_full())
                    });
                    body.child(ui::slide_panel(panel, offset, !open))
                },
            )
            .when_some(
                identity.zip(offset).filter(|_| !self.export_open),
                |body, (identity, offset)| {
                    body.child(ui::slide_panel(
                        self.identity_details(identity, compact, window, cx)
                            .when(!open, |panel| {
                                panel
                                    .absolute()
                                    .right_0()
                                    .top_0()
                                    .bottom_0()
                                    .when(compact, |panel| panel.w_full())
                            }),
                        offset,
                        !open,
                    ))
                },
            )
    }
}

impl Keychain {
    fn library(&self, compact: bool, cx: &Context<Self>) -> Div {
        let sort = Sort::new(&self.appearance, Page::Keychain, cx);
        let usage = self.key_usage_lookup();
        let mut entries: Vec<_> = self.entries.iter().collect();
        sort.by(
            &mut entries,
            |entry| entry.label.to_lowercase(),
            |entry| usage(entry.id),
        );
        let inset = ui::record_list_inset(compact);
        let pad = |content: Div| content.when(self.list_view, |content| content.px(inset));
        let entity = cx.entity().downgrade();
        let generate = self.text(tr!("generate_key"));
        let new_identity = self.text(tr!("new_identity"));
        let action_key = self
            .remove_target
            .or_else(|| self.open_menu.as_ref().and_then(|menu| menu.target()));
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .child(
                ui::library_toolbar()
                    .h_auto()
                    .min_h(px(ui::TOOLBAR_HEIGHT))
                    .flex_wrap()
                    .content_center()
                    .py_2()
                    .child(ui::library_toolbar_split(
                        ui::library_toolbar_action(
                            "new-key",
                            IconName::Plus,
                            self.text(tr!("new_key")),
                        )
                        .disabled(self.pending || self.export_open)
                        .on_click(
                            cx.listener(|this, _, window, cx| this.edit(Mode::Import, window, cx)),
                        ),
                        "new-key-menu",
                        self.text(tr!("key_actions")),
                        self.pending || self.export_open,
                        move |menu, _, _| {
                            let entity = entity.clone();
                            let identities = entity.clone();
                            let new_identity = new_identity.clone();
                            menu.item(
                                ui::popup_menu_item(generate.clone(), IconName::Key).on_click(
                                    move |_, window, cx| {
                                        let _ = entity.update(cx, |this, cx| {
                                            this.edit(Mode::Generate, window, cx)
                                        });
                                    },
                                ),
                            )
                            .item(
                                ui::popup_menu_item(new_identity, IconName::Contact).on_click(
                                    move |_, window, cx| {
                                        let _ = identities.update(cx, |this, cx| {
                                            this.new_identity(None, window, cx)
                                        });
                                    },
                                ),
                            )
                        },
                    ))
                    .map(|toolbar| {
                        #[cfg(all(windows, feature = "windows-hello"))]
                        let toolbar = toolbar.child(
                            self.authenticator_action(
                                "new-windows-hello-key",
                                IconName::FingerprintPattern,
                                self.text(tr!("windows_hello")),
                            )
                            .on_click(cx.listener(
                                |this, _, window, cx| {
                                    this.edit(Mode::GenerateBiometric, window, cx);
                                },
                            )),
                        );
                        #[cfg(all(target_os = "macos", feature = "touch-id"))]
                        let toolbar = toolbar.child(
                            self.authenticator_action(
                                "new-touch-id-key",
                                IconName::FingerprintPattern,
                                self.text(tr!("touch_id")),
                            )
                            .on_click(cx.listener(
                                |this, _, window, cx| {
                                    this.edit(Mode::GenerateBiometric, window, cx);
                                },
                            )),
                        );
                        #[cfg(all(windows, feature = "fido2"))]
                        let toolbar = toolbar.child(
                            self.authenticator_action(
                                "new-fido2-key",
                                IconName::KeyRound,
                                self.text(tr!("fido2")),
                            )
                            .on_click(cx.listener(
                                |this, _, window, cx| {
                                    this.edit(Mode::GenerateFido2, window, cx);
                                },
                            )),
                        );
                        toolbar
                    })
                    .children(self.private_vault_menu(cx))
                    .child(div().flex_1())
                    .child(
                        ui::icon_button(
                            "key-layout",
                            if self.list_view {
                                IconName::LayoutGrid
                            } else {
                                IconName::List
                            },
                            if self.list_view {
                                self.text(tr!("grid_view"))
                            } else {
                                self.text(tr!("list_view"))
                            },
                        )
                        .ghost()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.list_view = !this.list_view;
                            cx.notify();
                        })),
                    )
                    .child(Appearance::sort_button(
                        &self.appearance,
                        Page::Keychain,
                        cx,
                    )),
            )
            .child(
                ui::vertical_scroll(div().id("keychain-cards"), &self.library_scroll)
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .gap_4()
                    .when(self.list_view, |list| list.pt(px(18.)))
                    .when(!self.list_view, |list| list.px_6().pt_5())
                    .pb_4()
                    .when(self.pending && self.entries.is_empty(), |list| {
                        list.child(pad(ui::loading(self.text(tr!("keychain_loading")), cx)))
                    })
                    .children(self.library_unlock_panel(cx).map(pad))
                    .children(self.private_issues(cx).into_iter().map(pad))
                    .child(
                        pad(div())
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(self.text(tr!("keys"))),
                    )
                    .when(self.editor.is_none(), |list| {
                        list.children(
                            self.error.iter().map(|error| {
                                pad(div()).text_color(ERROR.rgb()).child(error.clone())
                            }),
                        )
                    })
                    .children(
                        self.private.status.as_ref().map(|message| {
                            pad(div()).text_color(MUTED.rgb()).child(message.clone())
                        }),
                    )
                    .when(
                        self.entries.is_empty()
                            && self.editor.is_none()
                            && !self.pending
                            && self.error.is_none(),
                        |list| {
                            list.child(
                                pad(div())
                                    .text_color(MUTED.rgb())
                                    .child(self.text(tr!("keychain_empty"))),
                            )
                        },
                    )
                    .child(
                        ui::record_rows(self.list_view)
                            .children(self.editor.iter().filter_map(|editor| {
                                let algorithm = match editor.mode {
                                    Mode::Import => self.text(tr!("unknown_key_type")),
                                    Mode::Generate => editor.key_type.label().to_owned(),
                                    #[cfg(any(
                                        all(windows, feature = "windows-hello"),
                                        all(target_os = "macos", feature = "touch-id"),
                                    ))]
                                    Mode::GenerateBiometric => "ECDSA P-256".into(),
                                    #[cfg(all(windows, feature = "fido2"))]
                                    Mode::GenerateFido2 if editor.fido2.configured => {
                                        "FIDO2 ECDSA P-256".into()
                                    }
                                    #[cfg(all(windows, feature = "fido2"))]
                                    Mode::GenerateFido2 => return None,
                                    Mode::Edit(_) => return None,
                                };
                                let field = editor.label.clone();
                                let label = field.read(cx).value();
                                let label = if label.trim().is_empty() {
                                    self.text(tr!("add_key_label"))
                                } else {
                                    label.to_string()
                                };
                                let selected = action_key.is_none();
                                let button = self
                                    .key_button(
                                        "keychain-draft",
                                        label,
                                        &algorithm,
                                        selected,
                                        editor.mode.is_biometric_generation(),
                                    )
                                    .on_click(move |_, window, cx| {
                                        field.update(cx, |input, cx| input.focus(window, cx));
                                    });
                                Some(self.keychain_record_row(
                                    "keychain-draft-row",
                                    button,
                                    inset,
                                    selected,
                                    cx,
                                ))
                            }))
                            .children(entries.into_iter().map(|entry| {
                                let id = entry.id;
                                let selected = if let Some(action_key) = action_key {
                                    action_key == id
                                } else {
                                    self.editor
                                        .as_ref()
                                        .is_some_and(|editor| editor.mode == Mode::Edit(id))
                                };
                                let session = cx.entity().downgrade();
                                let button = self
                                    .key_button(
                                        SharedString::from(format!("keychain-{id}")),
                                        entry.label.clone(),
                                        entry.algorithm_label(),
                                        selected,
                                        entry.is_biometric(),
                                    )
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.edit(Mode::Edit(id), window, cx)
                                    }));
                                self.keychain_record_row(
                                    SharedString::from(format!("keychain-row-{id}")),
                                    button,
                                    inset,
                                    selected,
                                    cx,
                                )
                                .context_menu(
                                    move |menu, window, cx| {
                                        Self::key_menu(session.clone(), id, menu, window, cx)
                                    },
                                )
                            })),
                    )
                    .child(self.identities(inset, &sort, cx)),
            )
    }

    #[cfg(any(
        all(windows, any(feature = "windows-hello", feature = "fido2")),
        all(target_os = "macos", feature = "touch-id"),
    ))]
    fn authenticator_action(&self, id: &'static str, icon: IconName, label: String) -> Button {
        ui::library_toolbar_action(id, icon, label)
            .ghost()
            .ml_2()
            .rounded(px(ui::CONTROL_RADIUS))
            .disabled(self.pending || self.export_open)
    }

    pub(super) fn keychain_record_row(
        &self,
        row_id: impl Into<ElementId>,
        button: Button,
        inset: Pixels,
        selected: bool,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let row = div().id(row_id);
        if self.list_view {
            ui::record_list_frame(row, inset, selected, !self.pending)
                .child(ui::record_card_button(button, true, selected, cx))
        } else {
            row.w(px(ui::RECORD_WIDTH))
                .max_w_full()
                .child(button.w_full())
        }
    }

    fn key_button(
        &self,
        id: impl Into<gpui::ElementId>,
        label: String,
        algorithm: &str,
        selected: bool,
        biometric: bool,
    ) -> Button {
        Button::new(id)
            .when(!self.list_view, |button| ui::record_card(button, selected))
            .selected(selected)
            .disabled(self.pending)
            .accessibility_label(label.clone())
            .child(ui::record_card_content(
                if biometric {
                    IconName::FingerprintPattern
                } else {
                    IconName::Key
                },
                label,
                Some(self.text(tr!("key_type_value", algorithm = algorithm))),
            ))
    }

    fn details(&self, editor: &Editor, compact: bool, cx: &Context<Self>) -> Div {
        let entry = match editor.mode {
            Mode::Edit(id) => self.entries.iter().find(|entry| entry.id == id),
            _ => None,
        };
        let title = match editor.mode {
            Mode::Import => self.text(tr!("new_key")),
            Mode::Generate => self.text(tr!("generate_key")),
            #[cfg(any(
                all(windows, feature = "windows-hello"),
                all(target_os = "macos", feature = "touch-id"),
            ))]
            Mode::GenerateBiometric => self.text(tr!("generate_biometric_key")),
            #[cfg(all(windows, feature = "fido2"))]
            Mode::GenerateFido2 => return self.fido2_details(editor, compact, cx),
            Mode::Edit(_) if entry.is_some_and(|entry| entry.is_biometric()) => {
                self.text(tr!("biometric_key"))
            }
            Mode::Edit(_) => self.text(tr!("edit_key")),
        };
        let biometric = editor.mode.is_biometric_generation()
            || entry.is_some_and(|entry| entry.is_biometric());
        let label = self.text(tr!("key_label"));
        let replacing = editor.replacing_key(cx);
        ui::inspector_panel(compact)
            .child(
                ui::inspector_header()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(ui::inspector_title(title))
                            .when(biometric, |title| {
                                title.child(
                                    div()
                                        .text_size(px(ui::TEXT_SM))
                                        .text_color(MUTED.rgb())
                                        .child(self.text(tr!("host_card_local"))),
                                )
                            }),
                    )
                    .when(!editor.mode.is_generation(), |header| {
                        if self.error.is_some() && !self.pending && !replacing {
                            header.child(
                                ui::icon_button(
                                    "retry-key-save",
                                    IconName::RotateCw,
                                    self.text(tr!("retry_save")),
                                )
                                .ghost()
                                .on_click(cx.listener(
                                    |this, _, window, cx| {
                                        this.save(SaveIntent::Auto, window, cx);
                                    },
                                )),
                            )
                        } else {
                            header.child(ui::save_indicator(
                                "key-save-status",
                                self.timer.is_some() || self.pending,
                                entry.is_some() && !replacing,
                                &self.messages,
                                cx,
                            ))
                        }
                    })
                    .when_some(entry, |header, entry| {
                        let id = entry.id;
                        header.child(
                            ui::icon_button(
                                "delete-key",
                                IconName::Trash,
                                self.text(tr!("delete_key")),
                            )
                            .ghost()
                            .disabled(self.pending)
                            .on_click(cx.listener(
                                move |this, _, window, cx| this.request_remove(id, window, cx),
                            )),
                        )
                    })
                    .child(
                        ui::inspector_close(
                            "close-key-details",
                            self.text(tr!("close_key_details")),
                        )
                        .disabled(self.pending)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.close_editor(window, cx);
                        })),
                    ),
            )
            .child(
                ui::vertical_scroll(div().id("key-details-scroll"), &self.details_scroll)
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .p_4()
                    .gap_3()
                    .when(!biometric, |body| {
                        body.child(self.location_control(&editor.storage_picker, "key-location"))
                    })
                    .when(editor.mode.is_biometric_generation(), |body| {
                        body.child(ui::section_surface().child(if cfg!(target_os = "macos") {
                            self.text(tr!("touch_id_description"))
                        } else {
                            self.text(tr!("windows_hello_description"))
                        }))
                    })
                    .children(self.editor_unlock_panel(cx))
                    .child(
                        ui::section_surface()
                            .gap_3()
                            .child(
                                ui::FloatingField::input(&editor.label, label)
                                    .disabled(self.pending),
                            )
                            .when(editor.mode == Mode::Generate, |form| {
                                form.child(self.algorithms(editor, cx))
                            })
                            .when(editor.mode.is_biometric_generation(), |form| {
                                form.child(
                                    div().text_color(MUTED.rgb()).child(
                                        self.text(tr!("key_type_value", algorithm = "ECDSA")),
                                    ),
                                )
                                .child(
                                    div()
                                        .text_color(MUTED.rgb())
                                        .child(self.text(tr!("key_size_256"))),
                                )
                            })
                            .when(!editor.mode.is_generation() && !biometric, |form| {
                                let label = if entry.is_some() {
                                    self.text(tr!("key_replace_placeholder"))
                                } else {
                                    self.text(tr!("key_paste_placeholder"))
                                };
                                form.child(
                                    ui::FloatingField::textarea(
                                        &editor.private_key,
                                        label,
                                        px(100.),
                                    )
                                    .aria_label(self.text(tr!("private_key")))
                                    .disabled(self.pending),
                                )
                            })
                            .when_some(entry, |form, entry| {
                                let id = entry.id;
                                form.child(
                                    div()
                                        .border_t_1()
                                        .border_color(DIVIDER.rgb())
                                        .pt_3()
                                        .children(editor.public_key.iter().map(|public_key| {
                                            ui::FloatingField::textarea(
                                                public_key,
                                                self.text(tr!("public_key")),
                                                px(if biometric { 140. } else { 84. }),
                                            )
                                            .readonly()
                                            .action(
                                                ui::copy_button(
                                                    "copy-public-key",
                                                    self.copy_feedback
                                                        .as_ref()
                                                        .is_some_and(|(key, _)| *key == id),
                                                    self.text(tr!("copy_public_key")),
                                                    &self.messages,
                                                )
                                                .ghost()
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.copy_public_key(id, cx)
                                                })),
                                            )
                                        }))
                                        .child(
                                            ui::FloatingField::input(
                                                &editor.comment,
                                                self.text(tr!("public_key_comment")),
                                            )
                                            .mt_2()
                                            .disabled(self.pending),
                                        )
                                        .child(
                                            div()
                                                .pt_2()
                                                .text_color(MUTED.rgb())
                                                .text_size(px(crate::ui::TEXT_XS))
                                                .truncate()
                                                .child(entry.fingerprint.clone()),
                                        )
                                        .child(
                                            Button::new("export-public-key")
                                                .primary()
                                                .w_full()
                                                .mt_3()
                                                .h(px(ui::FIELD_HEIGHT))
                                                .label(self.text(tr!("export_key_to_host")))
                                                .disabled(
                                                    self.pending
                                                        || replacing
                                                        || self.error.is_some(),
                                                )
                                                .on_click(cx.listener(
                                                    move |this, _, window, cx| {
                                                        this.export_key(id, window, cx);
                                                    },
                                                )),
                                        ),
                                )
                            }),
                    )
                    .when(!biometric, |body| {
                        body.child(
                            div()
                                .p_4()
                                .rounded(px(crate::ui::SECTION_RADIUS))
                                .bg(SURFACE.rgb())
                                .child(self.passphrase_fields(editor, cx)),
                        )
                    })
                    .when(!editor.mode.is_generation() && !biometric, |body| {
                        body.child(self.import_file_fields(editor, cx))
                    })
                    .when(editor.mode.is_generation(), |body| {
                        body.child(
                            Button::new("generate-key")
                                .primary()
                                .h(px(crate::ui::FIELD_HEIGHT))
                                .w_full()
                                .label(self.text(if biometric {
                                    tr!("windows_hello_generate")
                                } else {
                                    tr!("generate_and_save")
                                }))
                                .loading(self.pending)
                                .disabled(self.pending || self.export_open)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.save(SaveIntent::Generate, window, cx);
                                })),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_shrink_0()
                    .gap_2()
                    .px_4()
                    .pb_4()
                    .children(
                        self.error
                            .iter()
                            .map(|error| div().text_color(ERROR.rgb()).child(error.clone())),
                    )
                    .when(replacing, |body| {
                        body.child(
                            Button::new("save-key-replacement")
                                .primary()
                                .h(px(crate::ui::FIELD_HEIGHT))
                                .w_full()
                                .label(self.text(tr!("save_key_replacement")))
                                .loading(self.pending)
                                .disabled(self.pending || self.export_open)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.save(SaveIntent::Replace, window, cx);
                                })),
                        )
                    }),
            )
    }

    fn algorithms(&self, editor: &Editor, cx: &Context<Self>) -> Div {
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(self.key_options(
                "key-algorithm",
                self.text(tr!("key_type")),
                &KeyType::ALL.map(|key_type| (key_type, key_type.label())),
                editor.key_type,
                |editor, key_type| editor.key_type = key_type,
                cx,
            ))
            .when(editor.key_type == KeyType::Ecdsa, |body| {
                body.child(self.key_options(
                    "ecdsa-curve",
                    self.text(tr!("ecdsa_curve_size")),
                    &[
                        (EcdsaCurve::NistP521, "521"),
                        (EcdsaCurve::NistP384, "384"),
                        (EcdsaCurve::NistP256, "256"),
                    ],
                    editor.ecdsa_curve,
                    |editor, curve| editor.ecdsa_curve = curve,
                    cx,
                ))
            })
            .when(editor.key_type == KeyType::Rsa, |body| {
                body.child(self.key_options(
                    "rsa-key-size",
                    self.text(tr!("rsa_key_size")),
                    &[(4096, "4096"), (2048, "2048"), (1024, "1024")],
                    editor.rsa_bits,
                    |editor, bits| editor.rsa_bits = bits,
                    cx,
                ))
            })
            .when(editor.key_type == KeyType::MlDsa, |body| {
                body.child(div().text_color(MUTED.rgb()).child(self.text(tr!(
                    "mldsa_server_support",
                    algorithm = editor.mldsa_parameters.label()
                ))))
                .child(self.key_options(
                    "mldsa-parameters",
                    self.text(tr!("mldsa_parameter_set")),
                    &[
                        (MlDsaParameterSet::MlDsa87P384, "87"),
                        (MlDsaParameterSet::MlDsa44Ed25519, "44"),
                    ],
                    editor.mldsa_parameters,
                    |editor, parameters| editor.mldsa_parameters = parameters,
                    cx,
                ))
            })
    }

    fn key_options<T: Copy + Eq + 'static>(
        &self,
        id: &'static str,
        label: String,
        options: &[(T, &'static str)],
        selected: T,
        select: fn(&mut Editor, T),
        cx: &Context<Self>,
    ) -> Div {
        let index = options
            .iter()
            .position(|(option, _)| *option == selected)
            .unwrap_or_default();
        let buttons = options
            .iter()
            .copied()
            .enumerate()
            .map(|(i, (option, label))| {
                Button::new(i)
                    .label(label)
                    .disabled(self.pending)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(editor) = &mut this.editor {
                            select(editor, option);
                            cx.notify();
                        }
                    }))
            })
            .collect();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(ui::field_label(label))
            .child(ui::segments(id, buttons, index, cx))
    }

    fn import_file_fields(&self, editor: &Editor, cx: &Context<Self>) -> Div {
        ui::section_surface()
            .gap_3()
            .child(
                div()
                    .id("key-file-drop")
                    .flex()
                    .items_center()
                    .justify_center()
                    .min_h(px(66.))
                    .p_3()
                    .rounded(px(crate::ui::CONTROL_RADIUS))
                    .border_1()
                    .border_color(BORDER.rgb())
                    .drag_over::<ExternalPaths>(|style, _, _, _| style.border_color(ACCENT.rgb()))
                    .text_center()
                    .text_color(MUTED.rgb())
                    .child(
                        editor
                            .imported
                            .as_ref()
                            .map(|(name, _)| name.clone())
                            .unwrap_or_else(|| self.text(tr!("key_drop_file"))),
                    )
                    .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                        if let [path] = paths.paths() {
                            this.import_file(path.clone(), window, cx);
                        }
                    })),
            )
            .child(
                Button::new("import-key-file")
                    .secondary()
                    .w_full()
                    .h(px(34.))
                    .label(self.text(tr!("import_key_file")))
                    .disabled(self.pending)
                    .on_click(cx.listener(|this, _, window, cx| this.choose_file(window, cx))),
            )
    }

    pub(super) fn passphrase_fields(&self, editor: &Editor, cx: &Context<Self>) -> Div {
        let label = self.text(tr!("save_key_passphrase"));
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                ui::FloatingField::input(
                    &editor.passphrase,
                    self.text(tr!("optional_key_passphrase")),
                )
                .aria_label(self.text(tr!("key_passphrase")))
                .mask_toggle()
                .disabled(self.pending),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(div().text_color(MUTED.rgb()).child(label.clone()))
                    .child(
                        Switch::new("remember-key-passphrase")
                            .accessibility_label(label)
                            .checked(editor.remember_passphrase)
                            .disabled(self.pending)
                            .on_change(cx.listener(|this, remember: &bool, window, cx| {
                                if let Some(editor) = &mut this.editor {
                                    editor.remember_passphrase = *remember;
                                    this.schedule_save(window, cx);
                                }
                            })),
                    ),
            )
    }
}
