use super::*;

pub(crate) struct ExportKeyRequested(pub KeyEntry, pub String, pub Option<Uuid>);

impl gpui::EventEmitter<ExportKeyRequested> for Keychain {}

pub struct Keychain {
    pub(super) appearance: Entity<crate::appearance::Appearance>,
    pub(super) library_scroll: gpui::ScrollHandle,
    pub(super) details_scroll: gpui::ScrollHandle,
    pub(super) runtime: Handle,
    pub(super) vault: Option<Vault>,
    pub(super) messages: Rc<NativeI18n>,
    pub(super) entries: Vec<KeyEntry>,
    pub(super) editor: Option<Editor>,
    pub(super) closing_editor: Option<(ClosingEditor, Task<()>)>,
    pub(super) details_motion: PanelMotion,
    pub(super) open_menu: Option<actions::OpenKeyMenu>,
    pub(super) remove_target: Option<Uuid>,
    pub(super) pending: bool,
    pub(super) error: Option<String>,
    pub(super) list_view: bool,
    pub(super) timer: Option<Task<()>>,
    pub(super) copy_feedback: Option<(Uuid, Task<()>)>,
    pub(super) after_save: Option<AfterSave>,
    pub(super) private: private::PrivateKeychain,
    pub(super) identity_editor: Option<identities::IdentityEditor>,
    pub(super) export_open: bool,
}

pub(super) enum ClosingEditor {
    Key(Box<Editor>),
    Identity(Box<identities::IdentityEditor>),
}

impl ClosingEditor {
    pub(super) fn location(&self) -> PrivateLocation {
        match self {
            Self::Key(editor) => editor.location,
            Self::Identity(editor) => editor.location,
        }
    }
}

pub(super) enum AfterSave {
    Edit(Mode),
    Identity(Box<identities::IdentityOpening>),
    Export(Uuid),
    Close,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Mode {
    Import,
    Generate,
    #[cfg(all(windows, feature = "windows-hello"))]
    GenerateBiometric,
    #[cfg(all(windows, feature = "fido2"))]
    GenerateFido2,
    Edit(Uuid),
}

impl Mode {
    pub(super) fn is_generation(self) -> bool {
        self == Self::Generate || self.is_security_key_generation()
    }

    pub(super) fn is_security_key_generation(self) -> bool {
        self.is_biometric_generation() || self.is_fido2_generation()
    }

    pub(super) fn is_fido2_generation(self) -> bool {
        match self {
            #[cfg(all(windows, feature = "fido2"))]
            Self::GenerateFido2 => true,
            _ => false,
        }
    }

    pub(super) fn is_biometric_generation(self) -> bool {
        match self {
            #[cfg(all(windows, feature = "windows-hello"))]
            Self::GenerateBiometric => true,
            _ => false,
        }
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum SaveIntent {
    Auto,
    Generate,
    Replace,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum KeyType {
    Ed25519,
    Ecdsa,
    Rsa,
    MlDsa,
}

impl KeyType {
    pub(super) const ALL: [Self; 4] = [Self::Ed25519, Self::Ecdsa, Self::Rsa, Self::MlDsa];

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Ed25519 => "ED25519",
            Self::Ecdsa => "ECDSA",
            Self::Rsa => "RSA",
            Self::MlDsa => "ML-DSA",
        }
    }
}

pub(super) struct Editor {
    pub(super) mode: Mode,
    pub(super) label: Entity<InputState>,
    pub(super) private_key: Entity<TextareaState>,
    pub(super) public_key: Option<Entity<TextareaState>>,
    pub(super) comment: Entity<InputState>,
    pub(super) passphrase: Entity<InputState>,
    pub(super) remember_passphrase: bool,
    pub(super) key_type: KeyType,
    pub(super) ecdsa_curve: EcdsaCurve,
    pub(super) rsa_bits: usize,
    pub(super) mldsa_parameters: MlDsaParameterSet,
    pub(super) imported: Option<(String, Zeroizing<String>)>,
    pub(super) location: PrivateLocation,
    pub(super) storage_picker: StorageSelect<PrivateLocation>,
    #[cfg(all(windows, feature = "fido2"))]
    pub(super) fido2: webauthn::Fido2Form,
    pub(super) _updates: [Subscription; 4],
}

pub(super) struct SaveResult {
    pub(super) result: Result<(KeyEntry, Option<alumnus_sync_protocol::Document>), Error>,
    #[cfg(all(windows, feature = "fido2"))]
    pub(super) saved_handle: Option<Zeroizing<String>>,
}

impl Editor {
    pub(super) fn generation(&self) -> KeyGeneration {
        match self.key_type {
            KeyType::Ed25519 => KeyGeneration::Ed25519,
            KeyType::Ecdsa => KeyGeneration::Ecdsa(self.ecdsa_curve),
            KeyType::Rsa => KeyGeneration::Rsa(self.rsa_bits),
            KeyType::MlDsa => KeyGeneration::MlDsa(self.mldsa_parameters),
        }
    }

    pub(super) fn replacing_key(&self, cx: &Context<Keychain>) -> bool {
        matches!(self.mode, Mode::Edit(_))
            && (self.imported.is_some() || !self.private_key.read(cx).value().trim().is_empty())
    }
}

impl Keychain {
    pub fn load(&mut self, store: Option<Store>, cx: &mut Context<Self>) {
        let Some(store) = store else {
            self.pending = false;
            self.error = Some(self.text(tr!("keychain_storage_error")));
            cx.notify();
            return;
        };
        self.private.local = Some(alumnus_client_core::private_vault::PrivateVault::local(
            store.clone(),
        ));
        self.refresh_private(cx);
        let vault = Vault::new(store);
        let source = vault.clone();
        self.vault = Some(vault);
        let load = self.runtime.spawn(async move { source.entries().await });
        cx.spawn(async move |this, cx| {
            let result = load.await.map_err(Error::from).and_then(|result| result);
            let _ = this.update(cx, |this, cx| {
                this.pending = false;
                match result {
                    Ok(entries) => this.entries = entries,
                    Err(error) => this.set_error(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn new(
        runtime: Handle,
        messages: Rc<NativeI18n>,
        appearance: Entity<crate::appearance::Appearance>,
    ) -> Self {
        Self {
            appearance,
            library_scroll: gpui::ScrollHandle::new(),
            details_scroll: gpui::ScrollHandle::new(),
            runtime,
            vault: None,
            messages,
            entries: Vec::new(),
            editor: None,
            closing_editor: None,
            details_motion: PanelMotion::default(),
            open_menu: None,
            remove_target: None,
            pending: true,
            error: None,
            list_view: false,
            timer: None,
            copy_feedback: None,
            after_save: None,
            private: private::PrivateKeychain::default(),
            identity_editor: None,
            export_open: false,
        }
    }

    pub fn entries(&self) -> &[KeyEntry] {
        &self.entries
    }

    pub fn vault(&self) -> Option<Vault> {
        self.vault.clone()
    }

    pub fn add_imported(&mut self, entries: Vec<KeyEntry>, cx: &mut Context<Self>) {
        self.entries.extend(entries);
        storage::sort(&mut self.entries);
        cx.notify();
    }

    pub fn add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.edit(Mode::Import, window, cx);
    }

    pub(super) fn text(&self, message: impl Message) -> String {
        self.messages.format(&message)
    }

    pub(super) fn set_error(&mut self, error: Error) {
        self.error = Some(match error {
            #[cfg(all(windows, any(feature = "windows-hello", feature = "fido2")))]
            Error::WebAuthn(alumnus_client_core::ssh::webauthn::Error::Cancelled) => {
                self.error = None;
                return;
            }
            #[cfg(all(windows, feature = "windows-hello"))]
            Error::WebAuthn(alumnus_client_core::ssh::webauthn::Error::Unavailable)
                if self
                    .editor
                    .as_ref()
                    .is_some_and(|editor| editor.mode.is_biometric_generation()) =>
            {
                self.text(tr!("windows_hello_unavailable"))
            }
            #[cfg(all(windows, feature = "windows-hello"))]
            Error::WebAuthn(
                alumnus_client_core::ssh::webauthn::Error::PlatformPasskeysUnavailable,
            ) => self.text(tr!("windows_hello_provider_unavailable")),
            #[cfg(all(windows, any(feature = "windows-hello", feature = "fido2")))]
            Error::WebAuthn(error) => {
                tracing::warn!(%error, "WebAuthn could not generate an SSH key");
                self.text(
                    if self
                        .editor
                        .as_ref()
                        .is_some_and(|editor| editor.mode.is_fido2_generation())
                    {
                        match error {
                            alumnus_client_core::ssh::webauthn::Error::InvalidData => {
                                tr!("fido2_invalid_data")
                            }
                            _ => tr!("fido2_generate_failed"),
                        }
                    } else {
                        tr!("windows_hello_generate_failed")
                    },
                )
            }
            Error::Credential(_) => self.text(tr!("keychain_credential_error")),
            Error::InvalidKey => self.text(tr!("keychain_invalid_key")),
            Error::MissingPassphrase => self.text(tr!("key_passphrase_required")),
            _ => self.text(tr!("keychain_storage_error")),
        });
    }

    pub(super) fn edit(&mut self, mode: Mode, window: &mut Window, cx: &mut Context<Self>) {
        if self.pending
            || self.vault.is_none()
            || matches!(mode, Mode::Edit(id) if !self.entries.iter().any(|entry| entry.id == id))
            || self
                .editor
                .as_ref()
                .is_some_and(|editor| matches!(mode, Mode::Edit(_)) && editor.mode == mode)
        {
            return;
        }
        self.request_editor_change(AfterSave::Edit(mode), window, cx);
    }

    pub(super) fn close_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.request_editor_change(AfterSave::Close, window, cx);
    }

    pub(crate) fn dismiss_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dismiss_editor_unlock();
        self.timer = None;
        let identity = self.identity_editor.take();
        let editor = self.editor.take();
        window.blur(cx);
        self.error = None;
        self.details_motion.set_open(false);
        let closing = if cx.reduce_motion() {
            None
        } else if let Some(mut editor) = editor {
            // The exit animation only needs empty controls, including empty undo histories.
            editor.private_key = cx.new(|cx| TextareaState::new(window, cx));
            editor.passphrase = cx.new(|cx| InputState::new(window, cx).masked(true));
            editor.imported = None;
            #[cfg(all(windows, feature = "fido2"))]
            {
                editor.fido2.generated_key = None;
            }
            Some(ClosingEditor::Key(Box::new(editor)))
        } else {
            identity.map(|mut editor| {
                editor.clear_secret(window, cx);
                ClosingEditor::Identity(Box::new(editor))
            })
        };
        if let Some(editor) = closing {
            let clock = cx.background_executor().clone();
            self.closing_editor = Some((
                editor,
                cx.spawn(async move |this, cx| {
                    clock.timer(PanelMotion::EXIT_DURATION).await;
                    let _ = this.update(cx, |this, cx| {
                        this.closing_editor = None;
                        cx.notify();
                    });
                }),
            ));
        }
        cx.notify();
    }

    pub fn flush(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.error.is_none() {
            self.save_current_editor(window, cx);
        }
    }

    pub(super) fn save_current_editor(&mut self, window: &Window, cx: &mut Context<Self>) -> bool {
        if self.identity_editor.is_some() {
            self.save_identity(window, cx)
        } else {
            self.save(SaveIntent::Auto, window, cx)
        }
    }

    pub(super) fn finish_editor_save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(action) = self.after_save.take() {
            self.apply_editor_change(action, window, cx);
        }
    }

    pub(super) fn request_editor_change(
        &mut self,
        action: AfterSave,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(draft) = self.incomplete_draft(cx) {
            confirm_discard(
                window,
                cx,
                self.messages.clone(),
                move |keychain, window, cx| {
                    if !keychain.pending && keychain.incomplete_draft(cx) == Some(draft) {
                        keychain.apply_editor_change(action, window, cx);
                    }
                },
            );
        } else if self.error.is_none() && self.save_current_editor(window, cx) {
            self.after_save = Some(action);
        } else {
            self.apply_editor_change(action, window, cx);
        }
    }

    pub(super) fn apply_editor_change(
        &mut self,
        action: AfterSave,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            AfterSave::Edit(mode) => self.open_editor(mode, true, window, cx),
            AfterSave::Identity(opening) => self.open_identity(*opening, window, cx),
            AfterSave::Export(id) => {
                if let Some(entry) = self.entries.iter().find(|entry| entry.id == id) {
                    let location = self.key_location(id);
                    let connection = match location {
                        PrivateLocation::Local => None,
                        PrivateLocation::Personal(id) => Some(id),
                    };
                    cx.emit(ExportKeyRequested(
                        entry.clone(),
                        self.location_label(location),
                        connection,
                    ));
                }
            }
            AfterSave::Close => self.dismiss_editor(window, cx),
        }
    }

    pub(crate) fn show_export(&mut self, open: bool, cx: &mut Context<Self>) {
        self.export_open = open;
        cx.notify();
    }

    pub(super) fn export_key(&mut self, id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        if !self.pending && self.error.is_none() {
            self.request_editor_change(AfterSave::Export(id), window, cx);
        }
    }

    pub(crate) fn incomplete_draft(&self, cx: &App) -> Option<EntityId> {
        if let Some(editor) = &self.identity_editor {
            return editor.incomplete_draft(cx);
        }
        let editor = self.editor.as_ref()?;
        let label = editor.label.read(cx).value();
        let has_key =
            editor.imported.is_some() || !editor.private_key.read(cx).value().trim().is_empty();
        let has_passphrase = !editor.passphrase.read(cx).value().is_empty();
        let existing = match editor.mode {
            Mode::Edit(id) => self.entries.iter().find(|entry| entry.id == id),
            _ => None,
        };
        let needs_passphrase = editor.remember_passphrase
            && !has_passphrase
            && (has_key || !existing.is_some_and(|entry| entry.passphrase_saved));
        let incomplete = label.trim().is_empty()
            || (editor.mode == Mode::Import && !has_key)
            || (existing.is_some() && has_key)
            || needs_passphrase;
        let edited = existing.is_some()
            || !label.trim().is_empty()
            || has_key
            || has_passphrase
            || editor.remember_passphrase
            || editor.key_type != KeyType::Ed25519;
        (incomplete && edited).then(|| editor.label.entity_id())
    }

    pub fn busy(&self) -> bool {
        self.pending
    }

    pub fn writes_pending(&self) -> bool {
        self.pending || (self.identity_editor.is_some() && self.timer.is_some())
    }

    pub fn has_save_error(&self) -> bool {
        (self.editor.is_some() || self.identity_editor.is_some()) && self.error.is_some()
    }

    pub(super) fn open_editor(
        &mut self,
        mode: Mode,
        focus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.pending {
            return;
        }
        self.timer = None;
        if self.identity_editor.take().is_some() {
            self.dismiss_editor_unlock();
        }
        self.closing_editor = None;
        let existing = match mode {
            Mode::Edit(id) => self.entries.iter().find(|entry| entry.id == id),
            _ => None,
        };
        let label = if mode.is_biometric_generation() {
            self.text(tr!("windows_hello"))
        } else {
            existing
                .map(|entry| entry.label.clone())
                .unwrap_or_default()
        };
        let input = cx.new(|cx| InputState::new(window, cx).default_value(label));
        let private_key = cx.new(|cx| TextareaState::new(window, cx));
        let public_key = existing.map(|entry| {
            cx.new(|cx| TextareaState::new(window, cx).default_value(entry.public_key.clone()))
        });
        let comment = cx.new(|cx| {
            InputState::new(window, cx).default_value(
                existing
                    .map_or("", |entry| storage::public_comment(&entry.public_key))
                    .to_owned(),
            )
        });
        let passphrase = cx.new(|cx| InputState::new(window, cx).masked(true));
        let remember_passphrase = existing.is_some_and(|entry| entry.passphrase_saved);
        let location = if mode.is_biometric_generation() {
            PrivateLocation::Local
        } else {
            existing.map_or_else(
                || self.default_location(),
                |entry| self.key_location(entry.id),
            )
        };
        let storage_picker = Self::new_location_picker(window, cx, |this, location, window, cx| {
            if let Some(editor) = &mut this.editor {
                editor.location = location;
                this.schedule_save(window, cx);
            }
        });
        let observe =
            |this: &mut Self, event: &InputEvent, window: &mut Window, cx: &mut Context<Self>| {
                if matches!(event, InputEvent::Change) {
                    this.schedule_save(window, cx);
                }
            };
        let updates = [
            cx.subscribe_in(&input, window, move |this, _, event, window, cx| {
                observe(this, event, window, cx)
            }),
            cx.subscribe_in(&private_key, window, move |this, _, event, window, cx| {
                observe(this, event, window, cx)
            }),
            cx.subscribe_in(&comment, window, move |this, _, event, window, cx| {
                observe(this, event, window, cx)
            }),
            cx.subscribe_in(&passphrase, window, move |this, _, event, window, cx| {
                observe(this, event, window, cx)
            }),
        ];
        self.editor = Some(Editor {
            mode,
            label: input.clone(),
            private_key,
            public_key,
            comment,
            passphrase,
            remember_passphrase,
            key_type: KeyType::Ed25519,
            ecdsa_curve: EcdsaCurve::NistP521,
            rsa_bits: 4096,
            mldsa_parameters: MlDsaParameterSet::MlDsa87P384,
            imported: None,
            location,
            storage_picker,
            #[cfg(all(windows, feature = "fido2"))]
            fido2: webauthn::Fido2Form::default(),
            _updates: updates,
        });
        self.error = None;
        self.copy_feedback = None;
        if focus
            && !self.unlock_editor_location(location, window, cx)
            && !mode.is_fido2_generation()
        {
            cx.focus_view(&input, window);
        }
        cx.notify();
    }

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
    pub(super) fn delete(&mut self, id: Uuid, cx: &mut Context<Self>) -> bool {
        if self.pending
            || self.remove_target != Some(id)
            || !self.entries.iter().any(|entry| entry.id == id)
        {
            return false;
        }
        let Some(vault) = self.vault() else {
            return false;
        };
        let source = self.private.key_source(id);
        let cloud_changed = source.is_some();
        self.remove_target = None;
        self.pending = true;
        self.error = None;
        let job = self.runtime.spawn(async move {
            match source {
                Some((destination, document)) => destination
                    .vault
                    .delete(document)
                    .await
                    .map_err(Error::from),
                None => vault.delete(id).await,
            }
        });
        cx.spawn(async move |this, cx| {
            let result = job.await.map_err(Error::from).and_then(|result| result);
            let _ = this.update(cx, |this, cx| {
                this.pending = false;
                match result {
                    Ok(()) => {
                        this.private.replace_key(id, None);
                        this.entries.retain(|entry| entry.id != id);
                        if this
                            .editor
                            .as_ref()
                            .is_some_and(|editor| editor.mode == Mode::Edit(id))
                        {
                            this.editor = None;
                        }
                        if cloud_changed {
                            this.sync_private(None, cx);
                        }
                    }
                    Err(error) => this.set_error(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
        true
    }
}
