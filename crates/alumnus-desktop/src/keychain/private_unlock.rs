use alumnus_client_core::private_vault::{
    Error as VaultError, MIN_RECOVERY_PASSPHRASE_LENGTH, PrivateVault, RecoveryMode,
    valid_recovery_passphrase,
};
use gpui::{ClipboardItem, Div, div, px};
use gpui_component::{
    Disableable as _,
    button::{Button, ButtonVariants as _},
    menu::{DropdownMenu as _, PopupMenuItem},
};
use gpui_kit_assets::IconName;

use super::{
    private::{LocationApply, Unlock, UnlockMethod},
    *,
};
use crate::ui::{self, ERROR, MUTED, SURFACE};

impl Keychain {
    pub(super) fn begin_unlock(
        &mut self,
        id: Uuid,
        apply: Option<LocationApply>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = cx.new(|cx| InputState::new(window, cx).masked(true));
        let submit = cx.subscribe_in(&input, window, |this, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.unlock_personal(window, cx);
            }
        });
        self.private.unlock = Some(Unlock {
            id,
            input: input.clone(),
            method: UnlockMethod::Existing,
            apply,
            _submit: submit,
            copied: None,
        });
        self.error = None;
        cx.focus_view(&input, window);
        cx.notify();
    }

    pub(crate) fn open_personal_unlock(
        &mut self,
        id: Uuid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.begin_unlock(id, None, window, cx);
    }

    pub(super) fn private_vault_menu(&self, cx: &Context<Self>) -> Option<impl IntoElement> {
        let locked = self
            .private
            .personal
            .iter()
            .filter(|connection| !self.private.unlocked.contains(&connection.id))
            .map(|connection| (connection.id, connection.name.clone()))
            .collect::<Vec<_>>();
        if locked.is_empty() {
            return None;
        }
        let entity = cx.entity().downgrade();
        Some(
            Button::new("unlock-keychain-vault")
                .ghost()
                .label(self.text(tr!("private_vault_manage")))
                .icon(ui::icon(IconName::Cloud, 15.))
                .h(px(crate::ui::BUTTON_HEIGHT))
                .disabled(self.pending)
                .dropdown_menu(move |menu, _, _| {
                    locked
                        .iter()
                        .cloned()
                        .fold(menu.min_w(px(180.)), |menu, (id, name)| {
                            let entity = entity.clone();
                            menu.item(PopupMenuItem::new(name).on_click(move |_, window, cx| {
                                let _ = entity
                                    .update(cx, |this, cx| this.begin_unlock(id, None, window, cx));
                            }))
                        })
                }),
        )
    }

    pub(super) fn library_unlock_panel(&self, cx: &Context<Self>) -> Option<Div> {
        self.private
            .unlock
            .as_ref()
            .filter(|form| form.apply.is_none())?;
        self.unlock_panel(cx)
    }

    pub(super) fn editor_unlock_panel(&self, cx: &Context<Self>) -> Option<Div> {
        self.private.unlock.as_ref()?.apply?;
        self.unlock_panel(cx)
    }

    pub(super) fn unlock_panel(&self, cx: &Context<Self>) -> Option<Div> {
        let form = self.private.unlock.as_ref()?;
        let title = self.location_label(PrivateLocation::Personal(form.id));
        let existing = matches!(form.method, UnlockMethod::Existing);
        let confirmation = match &form.method {
            UnlockMethod::Passphrase { confirmation, .. } => Some(confirmation),
            _ => None,
        };
        let generated = match &form.method {
            UnlockMethod::Generated(code) => Some(code),
            _ => None,
        };
        Some(
            div()
                .flex()
                .flex_col()
                .gap_3()
                .p_4()
                .rounded(px(crate::ui::SECTION_RADIUS))
                .bg(SURFACE.rgb())
                .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(title))
                .when(existing, |panel| {
                    panel.child(
                        div()
                            .text_size(px(crate::ui::TEXT_SM))
                            .text_color(MUTED.rgb())
                            .whitespace_normal()
                            .child(self.text(tr!("private_vault_unlock_help"))),
                    )
                })
                .when(generated.is_none(), |panel| {
                    panel.child(
                        ui::FloatingField::input(
                            &form.input,
                            if existing {
                                self.text(tr!("private_vault_recovery_key"))
                            } else {
                                self.text(tr!("private_vault_passphrase"))
                            },
                        )
                        .mask_toggle()
                        .disabled(self.pending),
                    )
                })
                .when_some(confirmation, |panel, confirmation| {
                    panel
                        .child(
                            ui::FloatingField::input(
                                confirmation,
                                self.text(tr!("private_vault_confirm_passphrase")),
                            )
                            .mask_toggle()
                            .disabled(self.pending),
                        )
                        .child(
                            div()
                                .text_size(px(crate::ui::TEXT_SM))
                                .text_color(MUTED.rgb())
                                .whitespace_normal()
                                .child(self.text(tr!(
                                    "private_vault_passphrase_help",
                                    minimum = MIN_RECOVERY_PASSPHRASE_LENGTH as u64
                                ))),
                        )
                })
                .when_some(generated, |panel, generated| {
                    panel
                        .child(
                            div()
                                .text_size(px(crate::ui::TEXT_SM))
                                .text_color(MUTED.rgb())
                                .child(self.text(tr!("private_vault_save_recovery"))),
                        )
                        .child(div().whitespace_normal().child(generated.to_string()))
                        .child(
                            Button::new("copy-vault-recovery")
                                .label(self.text(if form.copied.is_some() {
                                    tr!("copied")
                                } else {
                                    tr!("private_vault_copy_recovery")
                                }))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(form) = &mut this.private.unlock
                                        && let UnlockMethod::Generated(code) = &form.method
                                    {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            code.to_string(),
                                        ));
                                        form.copied =
                                            Some(ui::copy_feedback(cx, |this: &mut Self| {
                                                if let Some(form) = &mut this.private.unlock {
                                                    form.copied = None;
                                                }
                                            }));
                                    }
                                })),
                        )
                })
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .child(
                            Button::new("unlock-private-vault")
                                .primary()
                                .disabled(self.pending)
                                .label(if existing {
                                    self.text(tr!("private_vault_unlock"))
                                } else {
                                    self.text(tr!("private_vault_enable"))
                                })
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.unlock_personal(window, cx)
                                })),
                        )
                        .child(
                            Button::new("cancel-private-vault")
                                .ghost()
                                .disabled(self.pending)
                                .label(self.text(tr!("cancel")))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    let resume = this.editor_unlock_open();
                                    this.private.unlock = None;
                                    this.error = None;
                                    if resume && this.identity_editor.is_some() {
                                        this.schedule_identity_save(window, cx);
                                    }
                                    cx.notify();
                                })),
                        ),
                )
                .when(existing, |panel| {
                    panel.child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .child(
                                Button::new("set-vault-passphrase")
                                    .outline()
                                    .label(self.text(tr!("private_vault_set_passphrase")))
                                    .disabled(self.pending)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        let confirmation =
                                            cx.new(|cx| InputState::new(window, cx).masked(true));
                                        let submit = cx.subscribe_in(
                                            &confirmation,
                                            window,
                                            |this, _, event, window, cx| {
                                                if matches!(event, InputEvent::PressEnter { .. }) {
                                                    this.unlock_personal(window, cx);
                                                }
                                            },
                                        );
                                        this.change_unlock_method(
                                            UnlockMethod::Passphrase {
                                                confirmation,
                                                _submit_confirmation: submit,
                                            },
                                            window,
                                            cx,
                                        );
                                    })),
                            )
                            .child(
                                Button::new("generate-vault-recovery")
                                    .ghost()
                                    .label(self.text(tr!("private_vault_generate_recovery")))
                                    .disabled(self.pending)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        match PrivateVault::recovery_code() {
                                            Ok(code) => this.change_unlock_method(
                                                UnlockMethod::Generated(code),
                                                window,
                                                cx,
                                            ),
                                            Err(_) => {
                                                this.error =
                                                    Some(this.text(tr!("private_vault_error")));
                                                cx.notify();
                                            }
                                        }
                                    })),
                            ),
                    )
                })
                .when(!existing, |panel| {
                    panel.child(
                        Button::new("use-existing-recovery")
                            .ghost()
                            .label(self.text(tr!("private_vault_use_existing")))
                            .disabled(self.pending)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.change_unlock_method(UnlockMethod::Existing, window, cx)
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

    fn change_unlock_method(
        &mut self,
        method: UnlockMethod,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(form) = &mut self.private.unlock {
            form.input.update(cx, |input, cx| {
                input.set_value("", window, cx);
            });
            if !matches!(method, UnlockMethod::Generated(_)) {
                cx.focus_view(&form.input, window);
            }
            form.method = method;
            self.error = None;
            cx.notify();
        }
    }

    fn unlock_personal(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.pending {
            return;
        }
        let Some(form) = &self.private.unlock else {
            return;
        };
        let Some(connection) = self
            .private
            .personal
            .iter()
            .find(|connection| connection.id == form.id)
            .cloned()
        else {
            return;
        };
        let apply = form.apply;
        let typed = || Zeroizing::new(form.input.read(cx).value().to_string());
        let (secret, mode) = match &form.method {
            UnlockMethod::Existing => (typed(), RecoveryMode::Unlock),
            UnlockMethod::Generated(code) => (code.clone(), RecoveryMode::SetGeneratedKey),
            UnlockMethod::Passphrase { confirmation, .. } => {
                let passphrase = typed();
                let confirm = confirmation.read(cx).value();
                if !valid_recovery_passphrase(&passphrase) {
                    self.error = Some(self.text(tr!(
                        "private_vault_passphrase_invalid",
                        minimum = MIN_RECOVERY_PASSPHRASE_LENGTH as u64
                    )));
                    cx.notify();
                    return;
                }
                if passphrase.as_str() != confirm.as_str() {
                    self.error = Some(self.text(tr!("private_vault_passphrase_mismatch")));
                    cx.notify();
                    return;
                }
                (passphrase, RecoveryMode::SetPassphrase)
            }
        };
        self.pending = true;
        self.error = None;
        let work = self.runtime.spawn(async move {
            let mut authorization = connection.authorization.lock().await;
            connection
                .vault
                .unlock(secret, &mut authorization, mode)
                .await
                .map(|()| connection.id)
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.pending = false;
                match result {
                    Ok(Ok(id)) => {
                        this.private.unlocked.insert(id);
                        this.private.unlock = None;
                        if let Some(apply) = apply {
                            apply(this, PrivateLocation::Personal(id), window, cx);
                            if this.identity_editor.is_some() {
                                this.schedule_identity_save(window, cx);
                            }
                        }
                        this.refresh_private(cx);
                        cx.emit(PersonalVaultUnlocked);
                    }
                    Ok(Err(VaultError::AlreadyConfigured)) => {
                        this.error = Some(this.text(tr!("private_vault_already_configured")))
                    }
                    Ok(Err(VaultError::SetupRequired)) => {
                        this.error = Some(this.text(tr!("private_vault_setup_required")))
                    }
                    _ => this.error = Some(this.text(tr!("private_vault_unlock_failed"))),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}
