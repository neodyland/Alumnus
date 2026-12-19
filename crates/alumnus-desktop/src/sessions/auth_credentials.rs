use super::*;
use crate::credentials::{self, ProfileCredentials};
use crate::tr;
use alumnus_client_core::{
    ssh::{Authentication, MethodKind},
    store::HostKey,
};
use gpui::{Window, prelude::*};
use gpui_component::input::{InputEvent, InputState};
use tokio::sync::oneshot;
impl Session {
    pub(super) fn auth_choice(
        &self,
        methods: Vec<MethodKind>,
        host_key: HostKey,
        answer: oneshot::Sender<Authentication>,
        more_required: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AuthChoice {
        let supports_password = methods.contains(&MethodKind::Password);
        let selected = self
            .last_method
            .filter(|method| methods.contains(method))
            .unwrap_or(if supports_password {
                MethodKind::Password
            } else {
                methods.first().copied().unwrap_or(MethodKind::PublicKey)
            });
        let password = supports_password.then(|| {
            let input = cx.new(|cx| InputState::new(window, cx).masked(true));
            let events =
                cx.subscribe_in(&input, window, |this, _, event, window, cx| match event {
                    InputEvent::PressEnter { .. } => this.continue_authentication(window, cx),
                    InputEvent::Change => cx.notify(),
                    _ => {}
                });
            (input, events)
        });
        let password_key = self
            .jumps
            .get(self.active_hop)
            .map_or(self.profile.as_ref(), |hop| hop.profile.as_ref())
            .filter(|_| supports_password)
            .map(|(scope, id)| {
                let association = credentials::profile_id(scope, *id, self.active_target());
                credentials::session_password_id(&association, &host_key.fingerprint)
            });
        AuthChoice {
            methods,
            selected,
            answer,
            password,
            password_key,
            remember: false,
            key: None,
            agent: None,
            agent_keys: None,
            more_required,
        }
    }

    pub(super) fn save_authenticated_credentials(
        &mut self,
        verified: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.record_connection(cx);
        if let Some(team) = self.team_credentials.get_mut(&self.active_hop) {
            team.authentication = None;
        }
        if let Some((association, key)) = self.pending_key.take() {
            let connection = self.cloud_connection;
            let store = self.store.clone();
            let target = self.active_target().clone();
            let verified = verified.clone();
            let save = self.runtime.spawn(async move {
                let fingerprint = match verified {
                    Some(fingerprint) => Some(fingerprint),
                    None => store
                        .saved_host_key(&target.host, target.port)
                        .await
                        .ok()
                        .flatten()
                        .map(|key| key.fingerprint),
                };
                ProfileCredentials::save_key_for_connection(
                    &store,
                    connection,
                    association,
                    key,
                    fingerprint,
                )
                .await
            });
            cx.spawn(async move |this, cx| {
                if !matches!(save.await, Ok(Ok(()))) {
                    let _ = this.update(cx, |this, cx| {
                        this.notice = Some(this.text(tr!("login_key_save_failed")));
                        cx.notify();
                    });
                }
            })
            .detach();
        }
        if let Some((id, value)) = self.pin_after_connect.take() {
            let store = self.store.clone();
            let target = self.active_target().clone();
            let identity = self.keychain.read(cx).identity_for(&id).is_some();
            let fingerprint = self.runtime.spawn(async move {
                match verified {
                    Some(fingerprint) => Some(fingerprint),
                    None => store
                        .saved_host_key(&target.host, target.port)
                        .await
                        .ok()
                        .flatten()
                        .map(|key| key.fingerprint),
                }
            });
            if identity {
                let keychain = self.keychain.clone();
                cx.spawn(async move |_, cx| {
                    if let Ok(Some(fingerprint)) = fingerprint.await {
                        keychain.update(cx, |keychain, cx| {
                            keychain.pin_identity_if_unchanged(&id, &value, fingerprint, cx)
                        });
                    }
                })
                .detach();
            } else {
                self.runtime.spawn(async move {
                    if let Ok(Some(fingerprint)) = fingerprint.await {
                        let _ = tokio::task::spawn_blocking(move || {
                            value.pin_if_unchanged(&id, fingerprint)
                        })
                        .await;
                    }
                });
            }
        }
        if let Some((key, password)) = self.pending_password.take() {
            let connection = self.cloud_connection;
            let store = self.store.clone();
            let save = self.runtime.spawn(async move {
                credentials::save_session_password(&store, connection, key, password).await
            });
            cx.spawn(async move |this, cx| {
                if !matches!(save.await, Ok(Ok(()))) {
                    let _ = this.update(cx, |this, cx| {
                        this.notice = Some(this.text(tr!("password_save_failed")));
                        cx.notify();
                    });
                }
            })
            .detach();
        }
    }
}
