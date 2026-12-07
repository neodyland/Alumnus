use super::*;

#[derive(Default)]
pub(in crate::hosts) struct ProxyField {
    pub(in crate::hosts) saved: Option<ProxySettings>,
    pub(super) form: Option<ProxyForm>,
}

pub(super) struct ProxyForm {
    pub(super) token: Uuid,
    pub(super) kind: ProxyKind,
    pub(super) host: Entity<InputState>,
    pub(super) port: Entity<InputState>,
    pub(super) username: Entity<InputState>,
    pub(super) password: Entity<InputState>,
    pub(super) identity: Option<Uuid>,
    pub(super) identity_search: Entity<InputState>,
    pub(super) show_identities: bool,
    pub(super) identities_ascending: bool,
    pub(super) scroll: ScrollHandle,
    pub(super) identity_scroll: ScrollHandle,
    pub(super) loading: bool,
    pub(super) load_failed: bool,
    pub(super) missing_login: bool,
    pub(super) saving: bool,
    pub(super) error: Option<String>,
    pub(super) task: Option<Task<()>>,
    pub(super) _updates: [Subscription; 5],
}

impl ProxyField {
    pub(in crate::hosts) fn new(saved: Option<ProxySettings>) -> Self {
        Self { saved, form: None }
    }

    pub(in crate::hosts) fn is_open(&self) -> bool {
        self.form.is_some()
    }

    pub(in crate::hosts) fn close(&mut self) {
        self.form = None;
    }
}

impl ProxyForm {
    pub(super) fn new(
        saved: Option<&ProxySettings>,
        messages: &NativeI18n,
        window: &mut Window,
        cx: &mut Context<Hosts>,
    ) -> Self {
        let kind = saved.map_or(ProxyKind::Http, |proxy| proxy.kind);
        let host = cx.new(|cx| {
            InputState::new(window, cx).default_value(saved.map_or("", |proxy| proxy.host.as_str()))
        });
        let port = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(kind.default_port().to_string())
                .default_value(
                    saved
                        .map_or(kind.default_port(), |proxy| proxy.port)
                        .to_string(),
                )
        });
        let username = cx.new(|cx| InputState::new(window, cx));
        let password = cx.new(|cx| InputState::new(window, cx).masked(true));
        let identity_search = cx.new(|cx| {
            InputState::new(window, cx).placeholder(messages.format(&tr!("search_identities")))
        });
        let updates = [&host, &port, &username, &password, &identity_search]
            .map(|input| cx.observe(input, |_, _, cx| cx.notify()));
        Self {
            token: Uuid::new_v4(),
            kind,
            host,
            port,
            username,
            password,
            identity: None,
            identity_search,
            show_identities: false,
            identities_ascending: true,
            scroll: ScrollHandle::new(),
            identity_scroll: ScrollHandle::new(),
            loading: saved.is_some_and(|proxy| proxy.requires_authentication),
            load_failed: false,
            missing_login: false,
            saving: false,
            error: None,
            task: None,
            _updates: updates,
        }
    }

    pub(super) fn settings(&self, cx: &App) -> Option<ProxySettings> {
        let port = self.port.read(cx).value();
        let port = match port.trim() {
            "" => self.kind.default_port(),
            port => port.parse().ok()?,
        };
        let settings = ProxySettings {
            kind: self.kind,
            host: self.host.read(cx).value().trim().to_owned(),
            port,
            requires_authentication: self.identity.is_some()
                || !self.username.read(cx).value().is_empty()
                || !self.password.read(cx).value().is_empty(),
        };
        settings.is_valid().then_some(settings)
    }

    pub(super) fn login_is_valid(&self, cx: &App) -> bool {
        if self.identity.is_some() {
            return true;
        }
        let username = self.username.read(cx).value();
        let password = self.password.read(cx).value();
        if username.is_empty() && password.is_empty() {
            return !self.missing_login;
        }
        ProxyCredentials::valid_fields(self.kind, username.as_str(), password.as_str())
    }

    pub(super) fn login(&self, cx: &App) -> Option<ProxyLogin> {
        if let Some(id) = self.identity {
            return Some(ProxyLogin::Identity(id));
        }
        let username = self.username.read(cx).value();
        let password = self.password.read(cx).value();
        if username.is_empty() && password.is_empty() {
            return None;
        }
        Some(ProxyLogin::Direct(ProxyCredentials {
            username: username.to_string(),
            password: Zeroizing::new(password.to_string()),
        }))
    }

    pub(super) fn set_login(
        &mut self,
        login: Option<ProxyLogin>,
        window: &mut Window,
        cx: &mut App,
    ) {
        match login {
            Some(ProxyLogin::Direct(credentials)) => {
                self.username.update(cx, |input, cx| {
                    input.set_value(credentials.username, window, cx);
                });
                self.password.update(cx, |input, cx| {
                    input.set_value(credentials.password.as_str(), window, cx);
                });
            }
            Some(ProxyLogin::Identity(id)) => self.identity = Some(id),
            None => self.missing_login = true,
        }
    }
}

impl Hosts {
    pub(in crate::hosts) fn proxy_profile(
        &self,
        library: Library,
        id: Uuid,
        settings: ProxySettings,
    ) -> ProxyProfile {
        ProxyProfile {
            login_id: self
                .credential_scope(library)
                .map(|scope| ProxyLogin::lookup_id(&scope, id, &settings)),
            personal_vault: library.personal_connection(),
            settings,
        }
    }

    pub(super) fn proxy_form(&self) -> Option<&ProxyForm> {
        self.editor.as_ref()?.profile.as_ref()?.proxy.form.as_ref()
    }

    pub(super) fn proxy_form_mut(&mut self) -> Option<&mut ProxyForm> {
        self.editor.as_mut()?.profile.as_mut()?.proxy.form.as_mut()
    }

    pub(in crate::hosts) fn proxy_saving(&self) -> bool {
        self.proxy_form().is_some_and(|form| form.saving)
    }

    pub(in crate::hosts) fn returning_to_proxy(&self) -> bool {
        self.shell.workspace == Workspace::Keychain
            && self.proxy_form().is_some_and(|form| form.show_identities)
    }

    pub(super) fn open_proxy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_edit_draft() {
            return;
        }
        let Some(editor) = &self.editor else { return };
        let Some(profile) = &editor.profile else {
            return;
        };
        if !self.cloud.can_write(editor.library) && profile.proxy.saved.is_none() {
            return;
        }
        let saved = profile.proxy.saved.as_ref();
        let lookup = saved
            .filter(|settings| settings.requires_authentication)
            .and_then(|settings| {
                self.credential_scope(editor.library)
                    .map(|scope| ProxyLogin::lookup_id(&scope, editor.key.id, settings))
            });
        let mut form = ProxyForm::new(saved, &self.messages, window, cx);
        let token = form.token;
        if let Some(lookup) = lookup {
            let work = self
                .runtime
                .spawn_blocking(move || ProxyLogin::load(&lookup));
            form.task = Some(cx.spawn_in(window, async move |hosts, cx| {
                let result = work.await;
                let _ = hosts.update_in(cx, |hosts, window, cx| {
                    let error = hosts.text(tr!("proxy_credentials_load_failed"));
                    if let Some(form) = hosts.proxy_form_mut().filter(|form| form.token == token) {
                        form.loading = false;
                        form.task = None;
                        match result {
                            Ok(Ok(login)) => form.set_login(login, window, cx),
                            _ => {
                                form.load_failed = true;
                                form.error = Some(error);
                            }
                        }
                        cx.notify();
                    }
                });
            }));
        } else if form.loading {
            form.loading = false;
            form.load_failed = true;
            form.error = Some(self.text(tr!("proxy_credentials_load_failed")));
        }
        if saved.is_none() {
            cx.focus_view(&form.host, window);
        } else {
            self.focus.focus(window, cx);
        }
        if let Some(profile) = self
            .editor
            .as_mut()
            .and_then(|editor| editor.profile.as_mut())
        {
            profile.proxy.form = Some(form);
        }
        cx.notify();
    }

    pub(super) fn proxy_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.proxy_saving() {
            return;
        }
        if let Some(profile) = self
            .editor
            .as_mut()
            .and_then(|editor| editor.profile.as_mut())
        {
            if let Some(form) = &mut profile.proxy.form
                && form.show_identities
            {
                form.show_identities = false;
            } else {
                profile.proxy.close();
            }
            self.focus.focus(window, cx);
            cx.notify();
        }
    }

    pub(super) fn save_proxy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self.proxy_form() else {
            return;
        };
        if form.loading || form.load_failed || form.saving {
            return;
        }
        let Some(settings) = form.settings(cx) else {
            return;
        };
        if !form.login_is_valid(cx) {
            return;
        }
        let login = form.login(cx);
        let Some(editor) = &self.editor else { return };
        if let Some(ProxyLogin::Identity(id)) = &login
            && !self.proxy_identity_is_valid(editor.library, *id, settings.kind, cx)
        {
            return;
        }
        self.persist_proxy(Some(settings), login, window, cx);
    }

    pub(super) fn remove_proxy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.persist_proxy(None, None, window, cx);
    }

    pub(super) fn persist_proxy(
        &mut self,
        settings: Option<ProxySettings>,
        login: Option<ProxyLogin>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_edit_draft() || self.proxy_saving() {
            return;
        }
        let Some(editor) = &self.editor else { return };
        let Some(profile) = &editor.profile else {
            return;
        };
        let Some(form) = &profile.proxy.form else {
            return;
        };
        let token = form.token;
        let library = editor.library;
        let previous = profile.proxy.saved.as_ref();
        if !self.cloud.can_write(library) && previous != settings.as_ref() {
            return;
        }
        let login_endpoint = settings.as_ref().filter(|_| login.is_some());
        let Some(login_endpoint) = login_endpoint else {
            self.apply_proxy(settings, window, cx);
            return;
        };
        let Some(store) = self.library_store.database.clone() else {
            return;
        };
        let Some(scope) = self.credential_scope(library) else {
            return;
        };
        let key = ProxyLogin::lookup_id(&scope, editor.key.id, login_endpoint);
        let task = self.runtime.spawn(async move {
            ProxyLogin::save_for_connection(&store, library.connection(), key, login).await
        });
        let Some(form) = self.proxy_form_mut() else {
            return;
        };
        form.saving = true;
        form.error = None;
        form.task = Some(cx.spawn_in(window, async move |hosts, cx| {
            let result = task.await;
            let _ = hosts.update_in(cx, |hosts, window, cx| {
                let failure = hosts.text(tr!("proxy_credentials_save_failed"));
                let Some(form) = hosts.proxy_form_mut().filter(|form| form.token == token) else {
                    hosts.finish_deferred_close(cx);
                    return;
                };
                if matches!(result, Ok(Ok(()))) {
                    hosts.apply_proxy(settings, window, cx);
                } else {
                    form.saving = false;
                    form.task = None;
                    form.error = Some(failure);
                    hosts.cancel_deferred_close();
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }

    pub(super) fn apply_proxy(
        &mut self,
        settings: Option<ProxySettings>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(profile) = self
            .editor
            .as_mut()
            .and_then(|editor| editor.profile.as_mut())
        {
            let changed = profile.proxy.saved != settings;
            profile.proxy.saved = settings;
            profile.proxy.close();
            if changed {
                self.flush_editor(cx);
            }
        }
        if self.shell.workspace == Workspace::Hosts && self.shell.active_tab.is_none() {
            self.focus.focus(window, cx);
        }
        self.finish_deferred_close(cx);
        cx.notify();
    }

    pub(super) fn proxy_identity_is_valid(
        &self,
        library: Library,
        id: Uuid,
        kind: ProxyKind,
        cx: &App,
    ) -> bool {
        let keychain = self.keychain.read(cx);
        keychain
            .identity_in_scope(library.personal_connection(), id)
            .is_some_and(|identity| {
                identity.password.as_ref().is_some_and(|password| {
                    ProxyCredentials::valid_fields(kind, &identity.username, password.as_str())
                })
            })
    }

    pub(super) fn open_proxy_identity_editor(
        &mut self,
        identity: Option<Uuid>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = &self.editor else { return };
        let location = editor
            .library
            .personal_connection()
            .map_or(PrivateLocation::Local, PrivateLocation::Personal);
        if self.pending
            || self.keychain.read(cx).busy()
            || !self.proxy_form().is_some_and(|form| form.show_identities)
        {
            return;
        }
        self.shell.workspace = Workspace::Keychain;
        self.switch_tab(None, window, cx);
        self.keychain.update(cx, |keychain, cx| {
            if let Some(identity) = identity {
                keychain.edit_identity(identity, window, cx);
            } else {
                keychain.new_identity_at(location, window, cx);
            }
        });
    }
}
