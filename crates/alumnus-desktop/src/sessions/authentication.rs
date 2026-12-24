use alumnus_client_core::{
    keychain::{KeyEntry, KeyMaterial},
    ssh::{Authentication, MethodKind},
};
use alumnus_sync_protocol::TeamHostCredentials;
use gpui::{PathPromptOptions, Window, prelude::*};
use gpui_component::input::{InputEvent, InputState};
use tokio::sync::oneshot;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::{
    credentials::{self, ProfileCredentials, SSH_PASSWORD},
    tr,
};

use super::*;
use super::{mode::SessionMode, team_credentials::TeamAuthentication};

fn stored_key(
    entry: KeyEntry,
    material: KeyMaterial,
    host_fingerprint: Option<String>,
    fallback_password: Option<Zeroizing<String>>,
    owner: Option<isize>,
    #[cfg(all(target_os = "macos", feature = "touch-id"))] touch_id_reason: String,
) -> Option<Authentication> {
    #[cfg(not(all(windows, any(feature = "windows-hello", feature = "fido2"))))]
    let _ = owner;
    if entry.is_windows_hello() {
        #[cfg(all(windows, feature = "windows-hello"))]
        {
            let key = alumnus_client_core::ssh::webauthn::Key::new(
                &entry.public_key,
                material.secret,
                owner?,
            )
            .ok()?;
            return Some(Authentication::WindowsHello {
                key,
                host_fingerprint,
                fallback_password,
            });
        }
        #[cfg(not(all(windows, feature = "windows-hello")))]
        {
            return None;
        }
    }
    if entry.is_touch_id() {
        #[cfg(all(target_os = "macos", feature = "touch-id"))]
        {
            let key = alumnus_client_core::ssh::touch_id::Key::new(
                &entry.public_key,
                material.secret,
                touch_id_reason,
            )
            .ok()?;
            return Some(Authentication::TouchId {
                key,
                host_fingerprint,
                fallback_password,
            });
        }
        #[cfg(not(all(target_os = "macos", feature = "touch-id")))]
        {
            return None;
        }
    }
    Some(Authentication::StoredKey {
        label: entry.label,
        secret: material.secret,
        passphrase: material.passphrase,
        host_fingerprint,
        fallback_password,
        #[cfg(all(windows, feature = "fido2"))]
        window: owner,
    })
}

fn security_key_window(_window: &Window) -> Option<isize> {
    #[cfg(all(windows, any(feature = "windows-hello", feature = "fido2")))]
    {
        crate::keychain::webauthn::window_owner(_window)
    }
    #[cfg(not(all(windows, any(feature = "windows-hello", feature = "fido2"))))]
    {
        None
    }
}

fn shared_authentication(
    shared: &mut TeamHostCredentials<Zeroizing<String>>,
    methods: &[MethodKind],
    label: String,
    _window: Option<isize>,
) -> Option<Authentication> {
    if methods.contains(&MethodKind::PublicKey)
        && let Some(key) = shared.key.take()
    {
        return Some(Authentication::StoredKey {
            label,
            secret: key.secret,
            passphrase: key.passphrase,
            host_fingerprint: shared.host_fingerprint.clone(),
            // The server can offer password authentication after several other factors.
            fallback_password: None,
            #[cfg(all(windows, feature = "fido2"))]
            window: _window,
        });
    }
    if methods.contains(&MethodKind::Password) {
        return shared
            .password
            .take()
            .map(|password| Authentication::Password {
                password,
                host_fingerprint: shared.host_fingerprint.clone(),
            });
    }
    None
}

fn host_credentials_for_login(
    credentials: ProfileCredentials,
    username: &str,
) -> Option<(ProfileCredentials, bool)> {
    let password_matches = credentials
        .username
        .as_deref()
        .is_none_or(|saved| !saved.is_empty() && saved == username);
    let key_matches = password_matches || credentials.username.as_deref() == Some("");
    ((password_matches && credentials.password.is_some())
        || (key_matches && credentials.key.is_some()))
    .then_some((credentials, password_matches))
}

impl Session {
    pub(super) fn select_method(
        &mut self,
        method: MethodKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Phase::Choose(choice) = &mut self.phase
            && choice.methods.contains(&method)
            && self.auth_work.is_none()
        {
            choice.selected = method;
            self.focus_current(window, cx);
            cx.notify();
        }
    }

    pub(super) fn list_agent_keys(&mut self, cx: &mut Context<Self>) {
        let Phase::Choose(choice) = &mut self.phase else {
            return;
        };
        let Some(request) = choice.agent.clone() else {
            return;
        };
        if self.auth_work.is_some() || choice.selected != MethodKind::PublicKey {
            return;
        }
        self.notice = None;
        choice.agent_keys = None;
        if matches!(choice.key, Some(KeyChoice::Agent(_))) {
            choice.key = None;
        }
        let work = self.runtime.spawn(request.list());
        let task = cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.auth_work = None;
                if let Phase::Choose(choice) = &mut this.phase {
                    match result {
                        Ok(Ok(keys)) if keys.is_empty() => {
                            this.notice = Some(this.text(tr!("ssh_agent_empty")))
                        }
                        Ok(Ok(keys)) => choice.agent_keys = Some(keys),
                        _ => this.notice = Some(this.text(tr!("ssh_agent_failed"))),
                    }
                }
                cx.notify();
            });
        });
        self.auth_work = Some(AuthWork::ListingAgent { _task: task });
        cx.notify();
    }

    pub(super) fn choose_key(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.auth_work.is_some() || !matches!(self.phase, Phase::Choose(_)) {
            return;
        }
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(self.text(tr!("select_private_key")).into()),
        });
        let task = cx.spawn_in(window, async move |this, cx| {
            let result = picker.await;
            let _ = this.update_in(cx, |this, _, cx| {
                this.auth_work = None;
                if let Phase::Choose(choice) = &mut this.phase {
                    match result {
                        Ok(Ok(Some(paths))) => {
                            choice.key = paths.into_iter().next().map(KeyChoice::File);
                            this.notice = None;
                        }
                        Ok(Ok(None)) => {}
                        _ => this.notice = Some(this.text(tr!("select_private_key_failed"))),
                    }
                }
                cx.notify();
            });
        });
        self.auth_work = Some(AuthWork::PickingFile { _task: task });
        cx.notify();
    }

    pub(super) fn continue_authentication(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Phase::Choose(choice) = &mut self.phase else {
            return;
        };
        if self.auth_work.is_some() || !choice.can_continue(self.keychain.read(cx), cx) {
            return;
        }
        self.pending_key = None;
        let auth = match choice.selected {
            MethodKind::Password => {
                let Some((input, _)) = &choice.password else {
                    return;
                };
                let password = Zeroizing::new(input.read(cx).value().to_string());
                self.pending_password = choice
                    .password_key
                    .as_ref()
                    .filter(|_| choice.remember)
                    .map(|key| (key.clone(), password.clone()));
                Authentication::Password {
                    password,
                    host_fingerprint: None,
                }
            }
            MethodKind::PublicKey => match &choice.key {
                Some(KeyChoice::Agent(index)) => {
                    let Some(key) = choice
                        .agent_keys
                        .take()
                        .and_then(|keys| keys.select(*index))
                    else {
                        return;
                    };
                    Authentication::Agent(key)
                }
                Some(KeyChoice::Saved(id)) => {
                    let id = *id;
                    self.pending_key = self
                        .jumps
                        .get(self.active_hop)
                        .map_or(self.profile.as_ref(), |hop| hop.profile.as_ref())
                        .map(|(scope, profile)| {
                            let target = self.active_target();
                            (credentials::profile_id(scope, *profile, target), id)
                        });
                    self.open_saved_key(id, None, None, None, window, cx);
                    return;
                }
                Some(KeyChoice::File(path)) => Authentication::PrivateKey {
                    path: path.clone(),
                    #[cfg(all(windows, feature = "fido2"))]
                    window: security_key_window(window),
                },
                None => return,
            },
            MethodKind::KeyboardInteractive => Authentication::KeyboardInteractive,
            _ => return,
        };
        self.send_authentication(auth, cx);
    }

    pub(super) fn send_authentication(&mut self, auth: Authentication, cx: &mut Context<Self>) {
        if !matches!(self.phase, Phase::Choose(_)) {
            return;
        }
        let Phase::Choose(choice) = std::mem::replace(&mut self.phase, Phase::Authenticating)
        else {
            unreachable!()
        };
        self.last_method = Some(auth.method());
        self.notice = None;
        let _ = choice.answer.send(auth);
        self.history.push(self.status());
        cx.notify();
    }

    fn open_saved_key(
        &mut self,
        id: Uuid,
        identity: Option<crate::library_usage::Item>,
        host_fingerprint: Option<String>,
        fallback_password: Option<Zeroizing<String>>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let vault = self.keychain.read(cx).key_sources();
        let key = self.keychain.read(cx).key_usage(id);
        let read = self.runtime.spawn(async move { vault.material(id).await });
        let owner = security_key_window(window);
        #[cfg(all(target_os = "macos", feature = "touch-id"))]
        let touch_id_reason = self.text(tr!("touch_id_auth_reason"));
        self.notice = None;
        let task = cx.spawn_in(window, async move |this, cx| {
            let result = read.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.auth_work = None;
                if let Ok(Ok((entry, material))) = result
                    && let Some(auth) = stored_key(
                        entry,
                        material,
                        host_fingerprint,
                        fallback_password,
                        owner,
                        #[cfg(all(target_os = "macos", feature = "touch-id"))]
                        touch_id_reason,
                    )
                {
                    this.usage.trying(identity, Some(key));
                    this.send_authentication(auth, cx);
                } else {
                    this.pending_key = None;
                    this.notice = Some(this.text(tr!("keychain_open_error")));
                }
                this.refresh_after_auth_work(window, cx);
            });
        });
        self.auth_work = Some(AuthWork::Submitting { _task: task });
        cx.notify();
    }

    pub(super) fn try_configured(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Phase::Choose(choice) = &self.phase else {
            return;
        };
        if self.auth_work.is_some() {
            return;
        }
        if let Some(id) = self.identities.remove(&self.active_hop) {
            self.authenticate_with_identity(id, window, cx);
            return;
        }
        let mut configured = self.configured.take();
        if let Some(team) = self.team_credentials.get_mut(&self.active_hop) {
            if let Some(TeamAuthentication::Shared(shared)) = &mut team.authentication {
                let auth = shared_authentication(
                    shared,
                    &choice.methods,
                    self.messages.format(&tr!("credential_storage_team")),
                    security_key_window(window),
                );
                if let Some(auth) = auth {
                    self.send_authentication(auth, cx);
                }
                return;
            }
            let Some(TeamAuthentication::Device(credentials)) = team.authentication.take() else {
                return;
            };
            if let Some(configured) = &mut configured {
                configured.host = Some(credentials);
            }
        }
        if configured
            .as_ref()
            .is_some_and(|credentials| credentials.ambiguous_identity)
        {
            self.notice = Some(self.text(tr!("identity_links_ambiguous")));
            return;
        }
        let remembered = if self.last_method.is_none()
            && !configured
                .as_ref()
                .is_some_and(|credentials| credentials.prefer_group)
        {
            choice.password_key.clone()
        } else {
            None
        };
        if configured.is_none() && remembered.is_none() {
            return;
        }
        let vault = self.keychain.read(cx).key_sources();
        let allow_key = choice.methods.contains(&MethodKind::PublicKey);
        let allow_password = choice.methods.contains(&MethodKind::Password);
        let owner = security_key_window(window);
        #[cfg(all(target_os = "macos", feature = "touch-id"))]
        let touch_id_reason = self.text(tr!("touch_id_auth_reason"));
        let username = self.active_target().username.clone();
        let work = self.runtime.spawn(async move {
            if let Some(configured) = configured {
                let association = configured.association;
                let id = association.clone();
                let host = tokio::task::spawn_blocking(move || {
                    ProfileCredentials::resolve_host(&id, configured.prefer_group, configured.host)
                })
                .await
                .map_err(|_| "load")?
                .map_err(|_| "load")?
                .and_then(|value| host_credentials_for_login(value, &username));
                let from_host = host.is_some();
                let identity = configured
                    .identity
                    .filter(|_| !from_host || configured.inherited.is_none());
                let credentials = host.or_else(|| configured.inherited.map(|value| (value, true)));
                if let Some((credentials, password_matches)) = credentials {
                    let pin = (from_host && credentials.host_fingerprint.is_none())
                        .then(|| (association, credentials.clone()));
                    let password = credentials
                        .password
                        .filter(|_| allow_password && password_matches);
                    let fingerprint = credentials.host_fingerprint;
                    let mut key_failed = false;
                    if allow_key && let Some(id) = credentials.key {
                        if let Ok((entry, material)) = vault.material(id).await
                            && let Some(auth) = stored_key(
                                entry,
                                material,
                                fingerprint.clone(),
                                password.clone(),
                                owner,
                                #[cfg(all(target_os = "macos", feature = "touch-id"))]
                                touch_id_reason,
                            )
                        {
                            return Ok(Some((auth, pin, identity, Some(id))));
                        }
                        key_failed = true;
                    }
                    if let Some(password) = password {
                        return Ok(Some((
                            Authentication::Password {
                                password,
                                host_fingerprint: fingerprint,
                            },
                            pin,
                            identity,
                            None,
                        )));
                    }
                    if key_failed && remembered.is_none() {
                        return Err("key");
                    }
                }
            }
            let Some(key) = remembered else {
                return Ok(None);
            };
            let password =
                tokio::task::spawn_blocking(move || credentials::get_optional(SSH_PASSWORD, &key))
                    .await
                    .map_err(|_| "load")?
                    .map_err(|_| "load")?;
            Ok(password.map(|password| {
                (
                    Authentication::Password {
                        password,
                        host_fingerprint: None,
                    },
                    None,
                    None,
                    None,
                )
            }))
        });
        let task = cx.spawn_in(window, async move |this, cx| {
            let result = work.await.unwrap_or(Err("load"));
            let _ = this.update_in(cx, |this, window, cx| {
                this.auth_work = None;
                match result {
                    Ok(Some((method, pin, identity, key))) => {
                        if !matches!(this.mode, SessionMode::Probe { .. }) {
                            this.pin_after_connect = pin;
                            this.usage.trying(
                                identity,
                                key.map(|id| this.keychain.read(cx).key_usage(id)),
                            );
                        }
                        this.send_authentication(method, cx);
                    }
                    Ok(None) => {}
                    Err("load") => {
                        this.notice = Some(this.text(tr!("host_credentials_load_failed")))
                    }
                    Err(_) => this.notice = Some(this.text(tr!("keychain_open_error"))),
                }
                this.refresh_after_auth_work(window, cx);
            });
        });
        self.auth_work = Some(AuthWork::Submitting { _task: task });
    }

    pub(super) fn choose_connection_identity(
        &mut self,
        id: Uuid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Phase::Username(input) = &self.phase {
            if let Some((username, _)) =
                self.keychain
                    .read(cx)
                    .connection_identity(self.cloud_connection, id, None)
            {
                self.identities.insert(self.active_hop, id);
                self.notice = None;
                input.update(cx, |input, cx| input.set_value(username, window, cx));
                cx.focus_view(input, window);
                cx.notify();
            }
        } else {
            self.authenticate_with_identity(id, window, cx);
        }
    }

    fn authenticate_with_identity(&mut self, id: Uuid, window: &Window, cx: &mut Context<Self>) {
        let Phase::Choose(choice) = &self.phase else {
            return;
        };
        if self.auth_work.is_some() {
            return;
        }
        self.configured = None;
        let association = self
            .jumps
            .get(self.active_hop)
            .map_or(self.profile.as_ref(), |hop| hop.profile.as_ref())
            .map(|(scope, id)| credentials::profile_id(scope, *id, self.active_target()));
        let keychain = self.keychain.read(cx);
        let Some((_, credentials)) = keychain
            .connection_identity(self.cloud_connection, id, association.as_deref())
            .filter(|(username, _)| username == &self.active_target().username)
        else {
            self.notice = Some(self.text(tr!("identity_unavailable_for_auth")));
            cx.notify();
            return;
        };
        let identity = keychain.identity_usage(self.cloud_connection, id);
        let password = credentials
            .password
            .filter(|_| choice.methods.contains(&MethodKind::Password));
        if choice.methods.contains(&MethodKind::PublicKey)
            && let Some(key_id) = credentials.key
        {
            self.open_saved_key(
                key_id,
                identity,
                credentials.host_fingerprint,
                password,
                window,
                cx,
            );
        } else if let Some(password) = password {
            self.usage.trying(identity, None);
            self.send_authentication(
                Authentication::Password {
                    password,
                    host_fingerprint: credentials.host_fingerprint,
                },
                cx,
            );
        } else {
            self.notice = Some(self.text(tr!("identity_unavailable_for_auth")));
        }
        cx.notify();
    }

    pub(super) fn secret_prompt(
        &self,
        title: String,
        instructions: Option<String>,
        answer: oneshot::Sender<Zeroizing<String>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Phase {
        let input = cx.new(|cx| InputState::new(window, cx).masked(true));
        let submit = cx.subscribe_in(&input, window, |this, _, event, _, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.submit(cx);
            }
        });
        Phase::Credential(Credential {
            name: String::new(),
            instructions: instructions.unwrap_or_default(),
            fields: vec![(title, input)],
            answer: Answer::Secret(answer),
            _submit: Some(submit),
        })
    }

    pub(super) fn verify(&mut self, trust: bool, cx: &mut Context<Self>) {
        if let Phase::Verify(_, answer) = std::mem::replace(&mut self.phase, Phase::Authenticating)
        {
            let _ = answer.send(trust);
        }
        cx.notify();
    }

    pub(super) fn submit(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.phase, Phase::Credential(_)) {
            return;
        }
        if let Phase::Credential(Credential { fields, answer, .. }) =
            std::mem::replace(&mut self.phase, Phase::Authenticating)
        {
            let mut values = Zeroizing::new(
                fields
                    .into_iter()
                    .map(|(_, field)| field.read(cx).value().to_string())
                    .collect::<Vec<_>>(),
            );
            match answer {
                Answer::Secret(answer) => {
                    let value = Zeroizing::new(values.pop().unwrap_or_default());
                    let _ = answer.send(value);
                }
                Answer::Interactive(answer) => {
                    let _ = answer.send(values);
                }
            }
        }
        cx.notify();
    }

    pub(super) fn request_saved_password(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Phase::Choose(choice) = &self.phase else {
            return;
        };
        let Some(key) = &choice.password_key else {
            return;
        };
        if self.auth_work.is_some() {
            return;
        }
        let key = key.clone();
        let password = self
            .runtime
            .spawn_blocking(move || credentials::get(SSH_PASSWORD, &key));
        let task = cx.spawn_in(window, async move |this, cx| {
            let password = password.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.auth_work = None;
                if let Ok(Ok(password)) = password {
                    this.send_authentication(
                        Authentication::Password {
                            password,
                            host_fingerprint: None,
                        },
                        cx,
                    );
                } else {
                    this.notice = Some(this.text(tr!("saved_password_unavailable")));
                }
                this.refresh_after_auth_work(window, cx);
            });
        });
        self.auth_work = Some(AuthWork::Submitting { _task: task });
        cx.notify();
    }

    fn refresh_after_auth_work(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.active && matches!(self.phase, Phase::Choose(_)) {
            self.focus_current(window, cx);
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_prompted_login_can_use_the_saved_key_without_reusing_an_unbound_password() {
        let credentials = ProfileCredentials {
            username: Some(String::new()),
            key: Some(Uuid::new_v4()),
            password: Some(Zeroizing::new("saved password".into())),
            ..Default::default()
        };
        let (selected, password_matches) =
            host_credentials_for_login(credentials.clone(), "entered-user").unwrap();
        assert_eq!(selected.key, credentials.key);
        assert!(!password_matches);
        let bound = ProfileCredentials {
            username: Some("original-user".into()),
            ..credentials
        };
        assert!(host_credentials_for_login(bound, "entered-user").is_none());
    }

    fn shared_credentials() -> TeamHostCredentials<Zeroizing<String>> {
        TeamHostCredentials {
            host: "example.test".into(),
            port: 22,
            username: "shared".into(),
            password: Some(Zeroizing::new("second-factor".into())),
            key: Some(alumnus_sync_protocol::TeamPrivateKey {
                secret: Zeroizing::new("fixture".into()),
                passphrase: None,
            }),
            host_fingerprint: Some("host-key-fingerprint".into()),
        }
    }

    #[test]
    fn shared_password_is_used_after_the_key_and_keyboard_interactive_factors() {
        let mut shared = shared_credentials();
        assert!(matches!(
            shared_authentication(
                &mut shared,
                &[MethodKind::PublicKey],
                "Team Vault".into(),
                None
            ),
            Some(Authentication::StoredKey {
                fallback_password: None,
                ..
            })
        ));
        assert!(
            shared_authentication(
                &mut shared,
                &[MethodKind::KeyboardInteractive],
                "Team Vault".into(),
                None
            )
            .is_none()
        );
        assert!(matches!(
            shared_authentication(&mut shared, &[MethodKind::Password], "Team Vault".into(), None),
            Some(Authentication::Password { password, host_fingerprint: Some(pin) })
                if password.as_str() == "second-factor" && pin == "host-key-fingerprint"
        ));
        assert!(
            shared_authentication(
                &mut shared,
                &[MethodKind::Password],
                "Team Vault".into(),
                None
            )
            .is_none()
        );
    }

    #[test]
    fn shared_password_leaves_the_key_available_for_additional_authentication() {
        let mut shared = shared_credentials();
        assert!(matches!(
            shared_authentication(
                &mut shared,
                &[MethodKind::Password],
                "Team Vault".into(),
                None
            ),
            Some(Authentication::Password { .. })
        ));
        assert!(matches!(
            shared_authentication(&mut shared, &[MethodKind::PublicKey], "Team Vault".into(), None),
            Some(Authentication::StoredKey { fallback_password: None, host_fingerprint: Some(pin), .. })
                if pin == "host-key-fingerprint"
        ));
        assert!(
            shared_authentication(
                &mut shared,
                &[MethodKind::Password, MethodKind::PublicKey],
                "Team Vault".into(),
                None
            )
            .is_none()
        );
    }
}
