use super::*;

pub(in crate::hosts) struct CredentialForm {
    pub(in crate::hosts) password: Entity<InputState>,
    pub(super) association: Option<String>,
    target: Option<Target>,
    changed: bool,
    edited_passwords: std::collections::HashSet<String>,
    pub(in crate::hosts) ready: bool,
    pub(super) password_allowed: bool,
    private_username: Option<String>,
    previous_login_credentials: Option<ProfileCredentials>,
    username_invalid: bool,
    pub(super) original: ProfileCredentials,
    pub(in crate::hosts) key: Option<Uuid>,
    pub(super) error: bool,
    pub(super) identity_matches: Vec<IdentityLink>,
    pub(super) identity_match_task: Option<gpui::Task<()>>,
    pub(super) team_storage: Option<super::team::TeamCredentialStorage>,
    pub(super) team_storage_request: Option<Uuid>,
    pub(in crate::hosts) key_picker: Picker,
    pub(super) username_placeholder: std::cell::RefCell<String>,
    pub(in crate::hosts) username_picker: identity_picker::UsernamePicker,
}

impl CredentialForm {
    pub(in crate::hosts) fn username_invalid(&self) -> bool {
        self.username_invalid
    }

    pub(in crate::hosts) fn new(
        draft: Uuid,
        messages: &NativeI18n,
        window: &mut Window,
        cx: &mut Context<Hosts>,
    ) -> Self {
        let password = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder(messages.format(&tr!("host_password_requires_username")))
        });
        Self {
            password,
            association: None,
            target: None,
            changed: false,
            edited_passwords: Default::default(),
            ready: false,
            password_allowed: false,
            private_username: None,
            previous_login_credentials: None,
            username_invalid: false,
            original: ProfileCredentials::default(),
            key: None,
            error: false,
            identity_matches: Vec::new(),
            identity_match_task: None,
            team_storage: None,
            team_storage_request: None,
            key_picker: Picker::new(Pick::Key, draft, messages, window, cx),
            username_placeholder: std::cell::RefCell::new(messages.format(&tr!("username"))),
            username_picker: identity_picker::UsernamePicker::new(cx),
        }
    }

    pub(super) fn snapshot(&self, cx: &App) -> ProfileCredentials {
        let password = self.password.read(cx).value();
        ProfileCredentials {
            username: self.private_username.clone(),
            password: (self.password_allowed && !password.is_empty())
                .then(|| Zeroizing::new(password.to_string())),
            key: self.key,
            host_fingerprint: self.original.host_fingerprint.clone(),
        }
    }

    pub(in crate::hosts) fn mark_password_edited(&mut self) {
        if self.ready
            && let Some(id) = &self.association
        {
            self.edited_passwords.insert(id.clone());
        }
    }

    pub(in crate::hosts) fn clear_identity_suggestion(&mut self) {
        self.identity_matches.clear();
        self.identity_match_task = None;
    }
}

pub(super) struct CredentialWrite {
    pub(super) association: String,
    pub(super) connection: Option<Uuid>,
    pub(super) target: Target,
    pub(super) value: ProfileCredentials,
    pub(super) previous: ProfileCredentials,
}

#[derive(Default)]
pub(in crate::hosts) struct CredentialWrites {
    pub(super) waiting: VecDeque<CredentialWrite>,
    pub(super) running: Option<CredentialWrite>,
}

impl CredentialWrites {
    pub(in crate::hosts) fn busy(&self) -> bool {
        self.running.is_some() || !self.waiting.is_empty()
    }

    pub(in crate::hosts) fn latest(&self, association: &str) -> Option<ProfileCredentials> {
        self.waiting
            .iter()
            .rev()
            .chain(self.running.iter())
            .find(|job| job.association == association)
            .map(|job| job.value.clone())
    }
}

impl Hosts {
    pub(in crate::hosts) fn association(
        &self,
        library: Library,
        id: Uuid,
        target: &Target,
    ) -> Option<String> {
        Some(credentials::profile_id(
            &self.credential_scope(library)?,
            id,
            target,
        ))
    }

    pub(in crate::hosts) fn credential_scope(&self, library: Library) -> Option<String> {
        match library {
            Library::Local => Some("local".to_owned()),
            _ => self.cloud_credential_scope(library),
        }
    }

    pub(in crate::hosts) fn retry_profile_credentials(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(form) = self
            .editor
            .as_mut()
            .and_then(|editor| editor.profile.as_mut())
            .map(|profile| &mut profile.credentials)
            .filter(|form| form.error && !form.ready)
        {
            form.association = None;
            self.refresh_profile_credentials(window, cx);
        }
    }

    pub(super) fn form_association(&self, cx: &App) -> Option<(String, Target)> {
        let (library, id, target) = self.editor_profile_target(cx)?;
        let association = self.association(library, id, &target)?;
        Some((association, target))
    }

    pub(in crate::hosts) fn editor_profile_target(
        &self,
        cx: &App,
    ) -> Option<(Library, Uuid, Target)> {
        let editor = self.editor.as_ref()?;
        let document = editor.document(cx).ok()?;
        let (id, target) = self.effective_profile_target(editor.library, &document)?;
        Some((editor.library, id, target))
    }

    pub(in crate::hosts) fn draft_credentials(
        &self,
        id: &str,
        cx: &App,
    ) -> Option<ProfileCredentials> {
        self.credentials_in_form(id, false, cx)
    }

    pub(in crate::hosts) fn credentials_for_move(
        &self,
        id: &str,
        same_target: bool,
        cx: &App,
    ) -> Option<ProfileCredentials> {
        self.credentials_in_form(id, !same_target, cx)
    }

    pub(in crate::hosts) fn password_edited_for_move(
        &self,
        from: &str,
        edited: &str,
        cx: &App,
    ) -> bool {
        self.editor
            .as_ref()
            .and_then(|editor| editor.profile.as_ref())
            .is_some_and(|profile| {
                let form = &profile.credentials;
                form.edited_passwords.contains(from)
                    || form.edited_passwords.contains(edited)
                    || (form.ready
                        && form.association.as_deref() == Some(edited)
                        && form.snapshot(cx).password != form.original.password)
            })
    }

    fn credentials_in_form(
        &self,
        id: &str,
        changed_only: bool,
        cx: &App,
    ) -> Option<ProfileCredentials> {
        self.editor
            .as_ref()
            .and_then(|editor| editor.profile.as_ref())
            .map(|profile| &profile.credentials)
            .filter(|form| form.ready && form.association.as_deref() == Some(id))
            .and_then(|form| {
                let current = form.snapshot(cx);
                (!changed_only || form.changed || current != form.original).then_some(current)
            })
            .or_else(|| self.credential_writes.latest(id))
    }

    pub(in crate::hosts) fn rebind_draft_credentials(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((association, target)) = self.form_association(cx)
            && let Some(editor) = self.editor.as_mut()
            && let Some(profile) = editor.profile.as_mut()
            && profile.credentials.ready
        {
            let form = &mut profile.credentials;
            form.association = Some(association);
            let username = profile.username.read(cx).value();
            form.private_username = (matches!(editor.library, Library::Team(..))
                && username.trim() != target.username)
                .then(|| username.trim().to_owned());
            form.target = Some(target);
            form.clear_identity_suggestion();
            form.previous_login_credentials = None;
            form.original = ProfileCredentials {
                host_fingerprint: form.original.host_fingerprint.clone(),
                ..ProfileCredentials::default()
            };
            form.error = false;
        } else {
            self.refresh_profile_credentials(window, cx);
        }
    }

    pub(in crate::hosts) fn refresh_profile_credentials(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(editor) = &self.editor {
            if let Some(group) = &editor.group {
                let port = self
                    .group_defaults(editor.library, group.parent)
                    .port
                    .unwrap_or(super::super::DEFAULT_PORT);
                group.port.update(cx, |field, cx| {
                    field.set_placeholder(port.to_string(), window, cx)
                });
            }
            let document = editor.document(cx).ok();
            if let Some(profile) = &editor.profile {
                let inherited = document.as_ref().and_then(|document| {
                    self.profile_group_defaults(editor.library, document).port
                });
                profile.port.update(cx, |port, cx| {
                    port.set_placeholder(
                        inherited.unwrap_or(super::super::DEFAULT_PORT).to_string(),
                        window,
                        cx,
                    )
                });
            }
        }
        let Some((id, target)) = self.form_association(cx) else {
            return;
        };
        if self
            .editor
            .as_ref()
            .is_some_and(|editor| editor.has_invalid_personal_username())
        {
            return;
        }
        if self
            .editor
            .as_ref()
            .and_then(|editor| editor.profile.as_ref())
            .is_some_and(|profile| profile.credentials.association.as_deref() != Some(id.as_str()))
        {
            self.flush_profile_credentials(cx);
        }
        let previous_association = self.editor.as_ref().and_then(|editor| {
            if !matches!(editor.library, Library::Team(..)) {
                return None;
            }
            let (host, previous) =
                self.effective_profile_target(editor.library, editor.original.as_ref()?)?;
            target.is_port_change_from(&previous).then_some(())?;
            self.association(editor.library, host, &previous)
        });
        let password_allowed = !target.username.is_empty();
        let placeholder = if password_allowed {
            self.text(tr!("password"))
        } else {
            self.text(tr!("host_password_requires_username"))
        };
        let Some(editor) = &mut self.editor else {
            return;
        };
        let Some(profile) = &mut editor.profile else {
            return;
        };
        let form = &mut profile.credentials;
        if form.association.as_deref() == Some(id.as_str()) {
            return;
        }
        let team = matches!(editor.library, Library::Team(..));
        let carries_username = team
            && form
                .target
                .as_ref()
                .is_some_and(|previous| target.is_port_change_from(previous))
            && (form.ready || form.private_username.is_some());
        let previous_username = if carries_username {
            form.private_username.take()
        } else {
            None
        };
        let previous_association = previous_association.filter(|_| !carries_username);
        form.association = Some(id.clone());
        form.target = Some(target);
        form.changed = false;
        form.ready = false;
        form.password_allowed = password_allowed;
        form.private_username = previous_username;
        form.previous_login_credentials = None;
        form.username_invalid = false;
        form.key = None;
        form.key_picker.set_display(String::new(), window, cx);
        form.original = ProfileCredentials::default();
        form.error = false;
        form.clear_identity_suggestion();
        form.password.update(cx, |input, cx| {
            input.set_value("", window, cx);
            input.set_placeholder(placeholder, window, cx);
        });
        let draft = editor.draft;
        let pending = self.credential_writes.latest(&id);
        let previous = previous_association.map(|id| {
            let pending = self.credential_writes.latest(&id);
            (id, pending)
        });
        let lookup = self.runtime.spawn_blocking({
            let id = id.clone();
            move || {
                let value = match pending {
                    Some(value) => Some(value),
                    None => ProfileCredentials::load(&id)?,
                };
                let previous_username = match previous {
                    Some((id, pending)) if value.is_none() => pending
                        .or_else(|| ProfileCredentials::load(&id).ok().flatten())
                        .and_then(|value| value.username),
                    _ => None,
                };
                Ok::<_, credentials::CredentialError>((value, previous_username))
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = lookup.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if let Some(editor) = &mut this.editor
                    && editor.draft == draft
                    && let Some(profile) = &mut editor.profile
                    && profile.credentials.association.as_deref() == Some(&id)
                    && !profile.credentials.ready
                {
                    let form = &mut profile.credentials;
                    let Ok(Ok((value, previous_username))) = result else {
                        form.error = true;
                        cx.notify();
                        return;
                    };
                    let mut value = value.unwrap_or_else(|| ProfileCredentials {
                        username: previous_username.or_else(|| form.private_username.clone()),
                        ..ProfileCredentials::default()
                    });
                    if team && let Some(target) = &form.target {
                        let username = value.username.as_deref().unwrap_or(&target.username);
                        form.private_username.clone_from(&value.username);
                        form.password_allowed = !username.is_empty();
                        let placeholder = this.messages.format(&if form.password_allowed {
                            tr!("password")
                        } else {
                            tr!("host_password_requires_username")
                        });
                        form.password.update(cx, |input, cx| {
                            input.set_placeholder(placeholder, window, cx);
                        });
                        profile
                            .username
                            .update(cx, |input, cx| input.set_value(username, window, cx));
                    } else {
                        value.username = None;
                    }
                    if !form.password_allowed {
                        value.password = None;
                    }
                    form.password.update(cx, |input, cx| {
                        input.set_value(
                            value.password.as_deref().map_or("", String::as_str),
                            window,
                            cx,
                        )
                    });
                    form.key = value.key;
                    form.original = value;
                    form.ready = true;
                    this.update_key_display(window, cx);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(in crate::hosts) fn update_team_username(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(profile) = self
            .editor
            .as_mut()
            .and_then(|editor| editor.profile.as_mut())
        else {
            return;
        };
        let form = &mut profile.credentials;
        let Some(target) = form.target.as_ref().filter(|_| form.ready) else {
            return;
        };
        let input = profile.username.read(cx).value();
        let username = input.trim();
        form.username_invalid =
            !username.is_empty() && !alumnus_sync_protocol::valid_text(username, 255);
        let current = form.private_username.as_deref().unwrap_or(&target.username);
        if form.username_invalid || username == current {
            return;
        }
        let draft = form.snapshot(cx);
        let credentials = change_personal_login(
            &target.username,
            username,
            &form.original,
            draft,
            &mut form.previous_login_credentials,
        );
        form.private_username = credentials.username;
        form.password_allowed = !username.is_empty();
        let placeholder = self.messages.format(&if form.password_allowed {
            tr!("password")
        } else {
            tr!("host_password_requires_username")
        });
        form.password.update(cx, |input, cx| {
            input.set_value(
                credentials.password.as_deref().map_or("", String::as_str),
                window,
                cx,
            );
            input.set_placeholder(placeholder, window, cx);
        });
        form.key = credentials.key;
        form.clear_identity_suggestion();
        self.update_key_display(window, cx);
    }

    pub(in crate::hosts) fn credentials_dirty(&self, cx: &App) -> bool {
        self.editor
            .as_ref()
            .and_then(|editor| editor.profile.as_ref())
            .is_some_and(|profile| {
                let form = &profile.credentials;
                form.ready && form.snapshot(cx) != form.original
            })
    }

    pub(in crate::hosts) fn flush_profile_credentials(&mut self, cx: &mut Context<Self>) {
        if !self.credentials_dirty(cx)
            || self
                .editor
                .as_ref()
                .is_some_and(|editor| editor.has_invalid_personal_username())
        {
            return;
        }
        let connection = self
            .editor
            .as_ref()
            .and_then(|editor| editor.library.connection());
        let Some(profile) = self
            .editor
            .as_mut()
            .and_then(|editor| editor.profile.as_mut())
        else {
            return;
        };
        let form = &mut profile.credentials;
        let (Some(association), Some(target)) = (form.association.clone(), form.target.clone())
        else {
            return;
        };
        let value = form.snapshot(cx);
        if value.password != form.original.password {
            form.mark_password_edited();
        }
        let previous = std::mem::replace(&mut form.original, value.clone());
        form.previous_login_credentials = None;
        form.changed = true;
        form.error = false;
        form.clear_identity_suggestion();
        self.credential_writes
            .waiting
            .retain(|job| job.association != association);
        self.credential_writes.waiting.push_back(CredentialWrite {
            association,
            connection,
            target,
            value,
            previous,
        });
        self.start_credential_write(cx);
    }

    pub(super) fn start_credential_write(&mut self, cx: &mut Context<Self>) {
        if self.credential_writes.running.is_some() {
            return;
        }
        let Some(job) = self.credential_writes.waiting.pop_front() else {
            return;
        };
        let store = self.library_store.database.clone();
        let mut value = job.value.clone();
        let association = job.association.clone();
        let connection = job.connection;
        let host = job.target.host.clone();
        let port = job.target.port;
        let work = self.runtime.spawn(async move {
            let store = store?;
            let fingerprint = store
                .saved_host_key(&host, port)
                .await
                .ok()?
                .map(|key| key.fingerprint);
            value.host_fingerprint = fingerprint.or(value.host_fingerprint);
            value
                .save_for_connection(&store, connection, association)
                .await
                .ok()?;
            Some(value)
        });
        self.credential_writes.running = Some(job);
        cx.spawn(async move |this, cx| {
            let result = work.await.ok().flatten();
            let _ = this.update(cx, |this, cx| {
                let job = this
                    .credential_writes
                    .running
                    .take()
                    .expect("credential write is active");
                let mut check_identity = false;
                if let Some(profile) = this
                    .editor
                    .as_mut()
                    .and_then(|editor| editor.profile.as_mut())
                    && profile.credentials.association.as_deref() == Some(&job.association)
                    && profile.credentials.original == job.value
                {
                    let form = &mut profile.credentials;
                    if let Some(value) = result.as_ref() {
                        form.original.host_fingerprint = value.host_fingerprint.clone();
                        check_identity = form.snapshot(cx) == form.original;
                    } else {
                        form.original = job.previous;
                        form.error = true;
                        this.show_details = true;
                    }
                } else if result.is_none() {
                    this.error = Some(this.text(tr!("host_credentials_save_failed")));
                }
                if result.is_none() {
                    this.cancel_deferred_close();
                }
                this.start_credential_write(cx);
                if check_identity && this.show_details && this.delete.is_none() {
                    this.refresh_identity_matches(cx);
                }
                this.finish_deferred_close(cx);
                cx.notify();
            });
        })
        .detach();
    }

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
                    .disabled(!form.ready || !form.password_allowed || form.username_invalid)
                    .bg(SURFACE.rgb()),
                px(crate::ui::FIELD_HEIGHT),
            ))
            .child(self.search_picker(
                &form.key_picker,
                form.ready && !form.username_invalid,
                form.key.map(|_| self.text(tr!("clear_assigned_key"))),
                window,
                cx,
            ))
            .when(form.username_invalid, |body| {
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
        if form.username_invalid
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

    fn current_identity_link(
        &self,
        cx: &App,
    ) -> Option<(IdentityLink, String, Library, ProfileCredentials)> {
        let editor = self.editor.as_ref()?;
        if editor.profile.as_ref()?.credentials.username_invalid {
            return None;
        }
        let (association, target) = self.form_association(cx)?;
        let mut credentials = self.draft_credentials(&association, cx)?;
        if credentials.host_fingerprint.as_deref() == Some("") {
            credentials.host_fingerprint = None;
        }
        let document = editor.document(cx).ok()?;
        let Document::Profile { name, .. } = document else {
            return None;
        };
        let link = IdentityLink {
            association,
            label: name,
            fingerprint: credentials.host_fingerprint.clone(),
        };
        let username = login_username(
            matches!(editor.library, Library::Team(..)),
            &target.username,
            &credentials,
        )
        .to_owned();
        Some((link, username, editor.library, credentials))
    }

    pub(super) fn create_host_identity(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pending
            || self.autosave.busy()
            || self.keychain.read(cx).busy()
            || self.credentials_dirty(cx)
        {
            return;
        }
        let Some((link, username, library, credentials)) = self.current_identity_link(cx) else {
            return;
        };
        let matches = self
            .editor
            .as_ref()
            .and_then(|editor| editor.profile.as_ref())
            .map(|profile| profile.credentials.identity_matches.clone())
            .unwrap_or_default();
        let keychain = self.keychain.read(cx);
        let links: Vec<_> = matches
            .into_iter()
            .filter(|matched| !keychain.has_identity_link(&matched.association))
            .map(|matched| {
                if matched.association == link.association {
                    link.clone()
                } else {
                    matched
                }
            })
            .collect();
        if links.len() < 2
            || !links
                .iter()
                .any(|matched| matched.association == link.association)
        {
            return;
        }
        let identity = Identity {
            label: String::new(),
            username,
            password: credentials.password,
            key: credentials.key,
            links,
        };
        self.switch_workspace_then(Workspace::Keychain, window, cx, move |hosts, window, cx| {
            hosts.keychain.update(cx, |keychain, cx| {
                keychain.new_identity(Some((identity, library.connection())), window, cx)
            });
        });
    }

    pub(super) fn refresh_identity_matches(&mut self, cx: &mut Context<Self>) {
        let current = self.current_identity_link(cx);
        let matching = current.as_ref().filter(|(link, username, _, credentials)| {
            !username.is_empty()
                && (credentials.password.is_some() || credentials.key.is_some())
                && !self.keychain.read(cx).has_identity_link(&link.association)
        });
        let Some((link, username, library, credentials)) = matching else {
            if let Some(profile) = self
                .editor
                .as_mut()
                .and_then(|editor| editor.profile.as_mut())
            {
                profile.credentials.clear_identity_suggestion();
            }
            return;
        };
        let Some(editor) = &self.editor else { return };
        let draft = editor.draft;
        let key = editor.key;
        let library = *library;
        let team = matches!(library, Library::Team(..));
        let candidates = self
            .library_documents(library)
            .iter()
            .filter_map(|document| {
                if document.key() == key {
                    return None;
                }
                let (id, other) = self.effective_profile_target(library, document)?;
                if !team && other.username != *username {
                    return None;
                }
                let association = self.association(library, id, &other)?;
                if association == link.association
                    || self.keychain.read(cx).has_identity_link(&association)
                {
                    return None;
                }
                let Document::Profile { name, .. } = document else {
                    return None;
                };
                let pending = self.draft_credentials(&association, cx);
                Some((association, name.clone(), other.username, pending))
            })
            .collect::<Vec<_>>();
        let sample = credentials.clone();
        let username = username.clone();
        let link = link.clone();
        let source = link.association.clone();
        let job = self.runtime.spawn_blocking(move || {
            let mut matches = vec![link];
            for (association, label, document_username, pending) in candidates {
                let candidate =
                    pending.or_else(|| ProfileCredentials::load(&association).ok().flatten());
                if let Some(candidate) = candidate
                    && matches_identity(team, &document_username, &candidate, &username, &sample)
                {
                    matches.push(IdentityLink {
                        association,
                        label,
                        fingerprint: candidate.host_fingerprint,
                    });
                }
            }
            matches
        });
        let task = cx.spawn(async move |this, cx| {
            let result = job.await;
            let _ = this.update(cx, |this, cx| {
                if let Ok(matches) = result
                    && this.show_details
                    && let Some(form) = this
                        .editor
                        .as_mut()
                        .filter(|editor| editor.draft == draft)
                        .and_then(|editor| editor.profile.as_mut())
                        .map(|profile| &mut profile.credentials)
                    && form.association.as_deref() == Some(&source)
                {
                    if matches.len() > 1 {
                        form.identity_matches = matches;
                    }
                    cx.notify();
                }
            });
        });
        if let Some(profile) = self
            .editor
            .as_mut()
            .and_then(|editor| editor.profile.as_mut())
        {
            profile.credentials.identity_matches.clear();
            profile.credentials.identity_match_task = Some(task);
        }
    }

    pub(in crate::hosts) fn update_key_display(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = self
            .editor
            .as_ref()
            .and_then(|editor| editor.profile.as_ref())
            .and_then(|profile| profile.credentials.key);
        let label = key
            .map(|id| {
                self.keychain
                    .read(cx)
                    .entries()
                    .iter()
                    .find(|entry| entry.id == id)
                    .map(|entry| entry.label.clone())
                    .unwrap_or_else(|| self.text(tr!("missing_assigned_key")))
            })
            .unwrap_or_default();
        if let Some(profile) = self
            .editor
            .as_mut()
            .and_then(|editor| editor.profile.as_mut())
        {
            profile
                .credentials
                .key_picker
                .set_display(label, window, cx);
        }
    }
    pub(in crate::hosts) fn credentials_saving(&self, profile: &ProfileFields) -> bool {
        profile
            .credentials
            .association
            .as_deref()
            .is_some_and(|id| {
                self.credential_writes
                    .waiting
                    .iter()
                    .chain(self.credential_writes.running.iter())
                    .any(|job| job.association == id)
            })
    }

    pub(in crate::hosts) fn credentials_save_failed(&self, profile: &ProfileFields) -> bool {
        profile.credentials.error
    }
}

fn login_username<'a>(
    team: bool,
    username: &'a str,
    credentials: &'a ProfileCredentials,
) -> &'a str {
    if team {
        credentials.username.as_deref().unwrap_or(username)
    } else {
        username
    }
}

fn change_personal_login(
    document_username: &str,
    username: &str,
    original: &ProfileCredentials,
    draft: ProfileCredentials,
    previous: &mut Option<ProfileCredentials>,
) -> ProfileCredentials {
    let original_username = login_username(true, document_username, original);
    if login_username(true, document_username, &draft) == original_username {
        *previous = Some(draft);
    }
    if username == original_username {
        previous.take().unwrap_or_else(|| original.clone())
    } else {
        ProfileCredentials {
            username: (username != document_username).then(|| username.to_owned()),
            ..Default::default()
        }
    }
}

fn matches_identity(
    team: bool,
    document_username: &str,
    candidate: &ProfileCredentials,
    username: &str,
    sample: &ProfileCredentials,
) -> bool {
    login_username(team, document_username, candidate) == username
        && candidate.password == sample.password
        && candidate.key == sample.key
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn undoing_a_personal_login_edit_restores_its_password_and_key() {
        let original = ProfileCredentials {
            username: Some("alice".into()),
            password: Some(Zeroizing::new("original password".into())),
            key: Some(Uuid::new_v4()),
            ..Default::default()
        };
        let draft = ProfileCredentials {
            password: Some(Zeroizing::new("edited password".into())),
            ..original.clone()
        };
        let mut previous = None;
        let changed = change_personal_login("", "alice1", &original, draft.clone(), &mut previous);
        assert!(changed.password.is_none());
        assert!(changed.key.is_none());
        let restored = change_personal_login("", "alice", &original, changed, &mut previous);
        assert!(restored == draft);
    }

    #[test]
    fn team_identity_candidates_must_match_the_personal_login() {
        let sample = ProfileCredentials {
            username: Some("alice".into()),
            key: Some(Uuid::new_v4()),
            ..Default::default()
        };
        let username = login_username(true, "shared", &sample);
        assert_eq!(username, "alice");
        let mut candidate = ProfileCredentials {
            username: Some("bob".into()),
            key: sample.key,
            ..Default::default()
        };
        assert!(!matches_identity(
            true, "shared", &candidate, username, &sample
        ));
        candidate.username = Some("alice".into());
        assert!(matches_identity(true, "", &candidate, username, &sample));
    }
}
