use super::*;
impl Keychain {
    pub(super) fn update_for_save(
        &self,
        intent: SaveIntent,
        cx: &Context<Self>,
    ) -> Option<(KeyGeneration, KeyUpdate)> {
        let editor = self.editor.as_ref()?;
        let generate = intent == SaveIntent::Generate;
        let replacing = editor.replacing_key(cx);
        if editor.mode.is_generation() != generate
            || (intent == SaveIntent::Replace && !replacing)
            || matches!(editor.mode, Mode::Edit(id) if self.remove_target == Some(id))
        {
            return None;
        }
        let label = editor.label.read(cx).value().trim().to_owned();
        if label.is_empty() {
            return None;
        }
        let existing = match editor.mode {
            Mode::Edit(id) => Some(self.entries.iter().find(|entry| entry.id == id)?),
            _ => None,
        };
        let metadata_only = intent == SaveIntent::Auto && replacing;
        let secret = (!metadata_only)
            .then(|| {
                let typed = Zeroizing::new(editor.private_key.read(cx).value().trim().to_owned());
                if typed.is_empty() {
                    editor.imported.as_ref().map(|(_, secret)| secret.clone())
                } else {
                    Some(typed)
                }
            })
            .flatten();
        if editor.mode == Mode::Import && secret.is_none() {
            return None;
        }
        let remember_passphrase = if metadata_only {
            existing.is_some_and(|entry| entry.passphrase_saved)
        } else {
            editor.remember_passphrase
        };
        let passphrase = (!metadata_only && (secret.is_some() || generate || remember_passphrase))
            .then(|| Zeroizing::new(editor.passphrase.read(cx).value().to_string()))
            .filter(|typed| !typed.is_empty());
        if intent == SaveIntent::Auto
            && remember_passphrase
            && passphrase.is_none()
            && (secret.is_some() || !existing.is_some_and(|entry| entry.passphrase_saved))
        {
            return None;
        }
        let comment = editor.comment.read(cx).value().trim().to_owned();
        if let Some(entry) = existing {
            let unchanged = label == entry.label
                && comment == storage::public_comment(&entry.public_key)
                && remember_passphrase == entry.passphrase_saved
                && passphrase.is_none()
                && secret.is_none()
                && editor.location == self.key_location(entry.id);
            if unchanged {
                return None;
            }
        }
        Some((
            editor.generation(),
            KeyUpdate {
                existing: existing.map(|entry| entry.id),
                label,
                secret,
                passphrase,
                remember_passphrase,
                comment: existing.is_some().then_some(comment),
            },
        ))
    }

    pub(super) fn schedule_save(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.pending {
            return;
        }
        self.error = None;
        self.timer = None;
        if self.update_for_save(SaveIntent::Auto, cx).is_some() {
            self.timer = Some(debounce_save_in(window, cx, |this, window, cx| {
                this.save(SaveIntent::Auto, window, cx);
                cx.notify();
            }));
        }
        cx.notify();
    }

    pub(super) fn save(
        &mut self,
        intent: SaveIntent,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.timer = None;
        if self.pending {
            return false;
        }
        let Some((generation, mut update)) = self.update_for_save(intent, cx) else {
            if intent != SaveIntent::Auto {
                self.error = Some(self.text(tr!("key_label_required")));
                cx.notify();
            }
            return false;
        };
        let generate = intent == SaveIntent::Generate;
        let saved_key = generate || update.secret.is_some();
        let saved_passphrase = saved_key || update.passphrase.is_some();
        let Some(vault) = self.vault() else {
            return false;
        };
        #[cfg(all(windows, any(feature = "windows-hello", feature = "fido2")))]
        let native = {
            if let Some(editor) = self
                .editor
                .as_ref()
                .filter(|editor| editor.mode.is_security_key_generation())
            {
                let Some(owner) = webauthn::window_owner(window) else {
                    self.set_error(alumnus_client_core::ssh::webauthn::Error::Unavailable.into());
                    cx.notify();
                    return false;
                };
                Some((owner, editor.mode))
            } else {
                None
            }
        };
        #[cfg(all(target_os = "macos", feature = "touch-id"))]
        let touch_id_reason = self
            .editor
            .as_ref()
            .is_some_and(|editor| editor.mode.is_biometric_generation())
            .then(|| self.text(tr!("touch_id_generate_reason")));
        #[cfg(all(windows, feature = "fido2"))]
        let (verify_user, saved_handle) = self.editor.as_ref().map_or((false, None), |editor| {
            (editor.fido2.verify_user, editor.fido2.generated_key.clone())
        });
        let location = self
            .editor
            .as_ref()
            .map_or(PrivateLocation::Local, |editor| editor.location);
        if update
            .existing
            .is_some_and(|id| !self.key_can_move(id, location))
        {
            self.error = Some(self.text(tr!("identity_key_location")));
            cx.notify();
            return false;
        }
        let destination = (location != PrivateLocation::Local)
            .then(|| self.private.destination(location))
            .flatten();
        let source = update.existing.and_then(|id| self.private.key_source(id));
        let cloud_changed = source.is_some() || destination.is_some();
        if location != PrivateLocation::Local && destination.is_none() {
            self.error = Some(self.text(tr!("private_vault_locked")));
            cx.notify();
            return false;
        }
        self.error = None;
        self.pending = true;
        let job = self.runtime.spawn(async move {
            #[cfg(all(windows, feature = "fido2"))]
            let mut saved_handle = saved_handle;
            let result = async {
                #[cfg(all(windows, feature = "windows-hello"))]
                if let Some((owner, Mode::GenerateBiometric)) = native {
                    let (entry, material) = tokio::task::spawn_blocking(move || {
                        alumnus_client_core::ssh::webauthn::generate(owner, update.label)
                    })
                    .await??;
                    return Ok((vault.import_material(entry, material).await?, None));
                }
                #[cfg(all(target_os = "macos", feature = "touch-id"))]
                if let Some(reason) = touch_id_reason {
                    let (entry, material) = tokio::task::spawn_blocking(move || {
                        alumnus_client_core::ssh::touch_id::generate(update.label, &reason)
                    })
                    .await??;
                    return Ok((vault.import_material(entry, material).await?, None));
                }
                #[cfg(all(windows, feature = "fido2"))]
                if let Some((owner, Mode::GenerateFido2)) = native {
                    if saved_handle.is_none() {
                        let label = update.label.clone();
                        let passphrase = update.passphrase.clone();
                        saved_handle = Some(
                            tokio::task::spawn_blocking(move || {
                                alumnus_client_core::ssh::webauthn::generate_fido2(
                                    owner,
                                    &label,
                                    verify_user,
                                    passphrase.as_deref().map(String::as_str),
                                )
                            })
                            .await??,
                        );
                    }
                    update.secret = saved_handle.clone();
                }
                if generate && update.secret.is_none() {
                    let passphrase = update.passphrase.clone();
                    update.secret = Some(
                        tokio::task::spawn_blocking(move || {
                            keys::generate(generation, passphrase.as_deref().map(String::as_str))
                                .map_err(|_| Error::Encryption)
                        })
                        .await??,
                    );
                }
                private::save_key(vault, destination, source, update).await
            }
            .await;
            SaveResult {
                result,
                #[cfg(all(windows, feature = "fido2"))]
                saved_handle,
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            let SaveResult {
                result,
                #[cfg(all(windows, feature = "fido2"))]
                saved_handle,
            } = match job.await {
                Ok(result) => result,
                Err(error) => SaveResult {
                    result: Err(Error::from(error)),
                    #[cfg(all(windows, feature = "fido2"))]
                    saved_handle: None,
                },
            };
            let _ = this.update_in(cx, |this, window, cx| {
                match result {
                    Ok((entry, sealed)) => {
                        let id = entry.id;
                        if let Some(editor) = &mut this.editor {
                            editor.mode = Mode::Edit(id);
                            #[cfg(all(windows, feature = "fido2"))]
                            {
                                editor.fido2 = webauthn::Fido2Form::default();
                            }
                            if saved_key || !editor.replacing_key(cx) {
                                editor.remember_passphrase = entry.passphrase_saved;
                            }
                            let public = editor
                                .public_key
                                .get_or_insert_with(|| cx.new(|cx| TextareaState::new(window, cx)));
                            public.update(cx, |input, cx| {
                                input.set_value(entry.public_key.clone(), window, cx)
                            });
                            if saved_key {
                                editor
                                    .private_key
                                    .update(cx, |input, cx| input.set_value("", window, cx));
                                editor.imported = None;
                            }
                            if saved_passphrase {
                                editor
                                    .passphrase
                                    .update(cx, |input, cx| input.set_value("", window, cx));
                            }
                            editor.comment.update(cx, |input, cx| {
                                input.set_value(
                                    storage::public_comment(&entry.public_key),
                                    window,
                                    cx,
                                )
                            });
                        }
                        this.entries.retain(|entry| entry.id != id);
                        this.private
                            .replace_key(id, sealed.map(|document| (location, document)));
                        this.entries.push(entry);
                        storage::sort(&mut this.entries);
                        this.pending = false;
                        this.finish_editor_save(window, cx);
                        if cloud_changed {
                            this.sync_private(None, cx);
                        }
                    }
                    Err(error) => {
                        this.pending = false;
                        this.after_save = None;
                        this.set_error(error);
                        #[cfg(all(windows, feature = "fido2"))]
                        if saved_handle.is_some()
                            && let Some(editor) = &mut this.editor
                        {
                            editor.fido2.generated_key = saved_handle;
                            this.error = Some(this.text(tr!("fido2_storage_failed")));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
        true
    }
}
