use std::sync::Arc;

use alumnus_client_core::{
    replica::{self},
    store::CloudSettings,
    sync_api::SyncApi,
};
use tokio::sync::Mutex;

use gpui::px;
use gpui_component::{Disableable as _, button::ButtonVariants as _};

use crate::{
    cloud::{Authorization, Status},
    ui::{self},
};

use crate::hosts::*;

use alumnus_client_core::{
    Tokens,
    oidc::{BrowserMessages, Provider, Settings},
};
use zeroize::Zeroizing;

use super::*;

pub(super) struct PasswordForm {
    api: SyncApi,
    oidc: Option<Settings>,
    username: Entity<InputState>,
    password: Entity<InputState>,
    _updates: [Subscription; 2],
}

enum Method {
    Oidc(Settings),
    Password {
        username: String,
        password: Zeroizing<String>,
    },
}

enum Failure {
    ServerConfiguration,
    Provider,
    PasswordRejected,
}

struct SignedIn {
    identity: Option<Settings>,
    provider: Option<Provider>,
    tokens: Tokens,
    display_name: Option<String>,
}

impl Hosts {
    pub(super) fn discover_sign_in(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.storage_busy()
            || self.cloud.password_form.is_some()
            || self.library_store.database.is_none()
        {
            return;
        }
        let server = if let Some(server) = SyncApi::restricted_server() {
            server.to_string()
        } else if let Some(input) = &self.cloud.server_input {
            input.read(cx).value().trim().to_owned()
        } else {
            return;
        };
        let Ok(api) = SyncApi::new(&server) else {
            self.error = Some(self.text(tr!("sync_server_url_invalid")));
            cx.notify();
            return;
        };
        let discovery = api.clone();
        let work = self
            .runtime
            .spawn(async move { discovery.sign_in_configuration().await });
        let id = Uuid::new_v4();
        self.cloud.login_attempt = Some(id);
        self.cloud.login_task = Some(work.abort_handle());
        self.cloud.login_in_browser = false;
        self.error = None;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let config = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.cloud.login_attempt != Some(id) {
                    return;
                }
                this.cloud.login_attempt = None;
                this.cloud.login_task = None;
                match config {
                    Ok(Ok(config)) if config.password => {
                        let suggested = this
                            .cloud
                            .selected()
                            .map(|connection| &connection.settings)
                            .filter(|settings| settings.server == api.server().as_str())
                            .and_then(|settings| settings.display_name.clone())
                            .unwrap_or_default();
                        let username =
                            cx.new(|cx| InputState::new(window, cx).default_value(suggested));
                        let password = cx.new(|cx| InputState::new(window, cx).masked(true));
                        let updates = [
                            cx.subscribe(&username, |_, _, event, cx| {
                                if matches!(event, InputEvent::Change) {
                                    cx.notify();
                                }
                            }),
                            cx.subscribe_in(&password, window, |this, _, event, window, cx| {
                                match event {
                                    InputEvent::Change => cx.notify(),
                                    InputEvent::PressEnter { .. } => {
                                        this.submit_sync_password(window, cx)
                                    }
                                    _ => {}
                                }
                            }),
                        ];
                        cx.focus_view(&username, window);
                        this.cloud.password_form = Some(PasswordForm {
                            api,
                            oidc: config.oidc,
                            username,
                            password,
                            _updates: updates,
                        });
                    }
                    Ok(Ok(alumnus_sync_protocol::SignInConfiguration {
                        oidc: Some(identity),
                        ..
                    })) => {
                        this.begin_login(api, Method::Oidc(identity), cx);
                    }
                    _ => this.error = Some(this.text(tr!("sync_server_configuration_failed"))),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn password_form(
        &self,
        form: &PasswordForm,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let local_password = self.text(tr!("password"));
        let busy = self.pending
            || self.autosave.busy()
            || self.cloud.signing_in()
            || self.library_store.database.is_none();
        let missing_password = form.username.read(cx).value().trim().is_empty()
            || form.password.read(cx).value().is_empty();
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(MUTED.rgb())
                            .child(form.api.server().to_string()),
                    )
                    .child(
                        Button::new("change-sign-in-server")
                            .ghost()
                            .label(self.text(tr!("change_sign_in_server")))
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.cloud.password_form = None;
                                this.error = None;
                                cx.notify();
                            })),
                    ),
            )
            .child(field(self.text(tr!("username")), &form.username))
            .child(ui::labeled_field(
                local_password.clone(),
                Input::new(&form.password)
                    .aria_label(local_password)
                    .mask_toggle()
                    .h(px(crate::ui::FIELD_HEIGHT)),
            ))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        Button::new("password-sign-in")
                            .primary()
                            .label(self.text(tr!("sign_in")))
                            .disabled(busy || missing_password)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.submit_sync_password(window, cx);
                            })),
                    )
                    .when_some(form.oidc.clone(), |buttons, settings| {
                        let api = form.api.clone();
                        buttons.child(
                            Button::new("oidc-sign-in")
                                .secondary()
                                .label(self.text(tr!("sign_in_with_oidc")))
                                .disabled(busy)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.begin_login(
                                        api.clone(),
                                        Method::Oidc(settings.clone()),
                                        cx,
                                    );
                                })),
                        )
                    }),
            )
    }

    fn submit_sync_password(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pending || self.autosave.busy() || self.cloud.signing_in() {
            return;
        }
        let Some(form) = &self.cloud.password_form else {
            return;
        };
        let api = form.api.clone();
        let username = form.username.read(cx).value().trim().to_owned();
        let password = Zeroizing::new(form.password.read(cx).value().to_string());
        if username.is_empty() || password.is_empty() {
            self.error = Some(self.text(tr!("sync_password_required")));
            cx.notify();
            return;
        }
        form.password
            .update(cx, |field, cx| field.set_value("", window, cx));
        self.begin_login(api, Method::Password { username, password }, cx);
    }

    fn begin_login(&mut self, api: SyncApi, method: Method, cx: &mut Context<Self>) {
        if self.pending || self.autosave.busy() || self.cloud.signing_in() {
            return;
        }
        let Some(store) = self.library_store.database.clone() else {
            return;
        };
        let messages = BrowserMessages {
            returned: self.text(tr!("browser_return")),
            rejected: self.text(tr!("browser_rejected")),
        };
        let id = Uuid::new_v4();
        let (browser, open) = tokio::sync::oneshot::channel();
        self.cloud.login_attempt = Some(id);
        self.cloud.login_in_browser = matches!(&method, Method::Oidc(_));
        self.error = None;
        let sign_in = api.clone();
        let login = self.runtime.spawn(async move {
            match method {
                Method::Oidc(identity) => {
                    let provider = Provider::discover(identity.clone())
                        .await
                        .map_err(|_| Failure::ServerConfiguration)?;
                    let login = provider
                        .begin_login()
                        .await
                        .map_err(|_| Failure::Provider)?;
                    browser
                        .send(login.url().as_str().to_owned())
                        .map_err(|_| Failure::Provider)?;
                    let tokens = login
                        .finish(messages)
                        .await
                        .map_err(|_| Failure::Provider)?;
                    Ok(SignedIn {
                        identity: Some(identity),
                        provider: Some(provider),
                        tokens,
                        display_name: None,
                    })
                }
                Method::Password { username, password } => {
                    drop(browser);
                    let result = sign_in
                        .password_sign_in(username, &password)
                        .await
                        .map_err(|error| {
                            if error.is_unauthorized() {
                                Failure::PasswordRejected
                            } else {
                                Failure::ServerConfiguration
                            }
                        })?;
                    Ok(SignedIn {
                        display_name: Some(result.username.clone()),
                        tokens: result.into(),
                        identity: None,
                        provider: None,
                    })
                }
            }
        });
        self.cloud.login_task = Some(login.abort_handle());
        cx.notify();
        cx.spawn(async move |this, cx| {
            if let Ok(url) = open.await {
                let _ = this.update(cx, |this, cx| {
                    if this.cloud.login_attempt == Some(id) {
                        cx.open_url(&url);
                    }
                });
            }
            let result = login.await;
            let save = this.update(cx, |this, cx| {
                if this.cloud.login_attempt != Some(id) {
                    return None;
                }
                this.cloud.login_task = None;
                let Ok(Ok(signed_in)) = result else {
                    this.cloud.login_attempt = None;
                    this.error = Some(match result {
                        Ok(Err(Failure::ServerConfiguration)) => {
                            this.text(tr!("sync_server_configuration_failed"))
                        }
                        Ok(Err(Failure::PasswordRejected)) => {
                            this.text(tr!("sync_password_rejected"))
                        }
                        _ => this.text(tr!("sign_in_failed")),
                    });
                    this.sync_now(cx);
                    cx.notify();
                    return None;
                };
                let account = signed_in.tokens.account.clone();
                let previous = this
                    .cloud
                    .connections
                    .iter_mut()
                    .find(|connection| {
                        connection.settings.server == api.server().as_str()
                            && connection.settings.account.as_ref() == Some(&account)
                    })
                    .map(|connection| {
                        connection.cancel_sync();
                        connection.authorization.clone()
                    });
                cx.notify();
                Some(this.runtime.spawn(async move {
                    let settings = CloudSettings {
                        server: api.server().to_string(),
                        identity: signed_in.identity,
                        display_name: signed_in.display_name,
                        account: Some(account.clone()),
                        teams: Vec::new(),
                    };
                    let replica = Self::personal_replica(store.clone(), api, account);
                    let view = match read_replica(&replica).await {
                        Ok(view) => view,
                        Err(replica::Error::Locked) => ReplicaView::default(),
                        Err(_) => return None,
                    };
                    let _previous = match &previous {
                        Some(previous) => Some(previous.lock().await),
                        None => None,
                    };
                    let connection = store.save_cloud_connection(settings).await.ok()?;
                    let authorization = Authorization::start(
                        connection.settings.clone(),
                        signed_in.provider,
                        signed_in.tokens,
                    )
                    .await;
                    Some((connection, replica, view, authorization))
                }))
            });
            let Ok(Some(save)) = save else { return };
            let result = save.await;
            let _ = this.update(cx, |this, cx| {
                this.cloud.login_attempt = None;
                match result {
                    Ok(Some((connection, replica, view, authorization))) => {
                        this.cloud.password_form = None;
                        this.cloud.import = None;
                        this.cloud.vault_controls.clear_feedback();
                        let id = connection.id;
                        if let Some(current) = this.cloud.connection_mut(id) {
                            current.settings = connection.settings;
                            current.authorization = Arc::new(Mutex::new(authorization));
                            current.status = Status::Offline;
                        } else {
                            let mut account = CloudAccount::new(connection, replica, authorization);
                            account.view = view;
                            this.cloud.connections.push(account);
                        }
                        this.cloud.selected = Some(id);
                        this.update_personal_credentials(cx);
                    }
                    _ => this.error = Some(this.text(tr!("sync_settings_failed"))),
                }
                this.sync_now(cx);
                cx.notify();
            });
        })
        .detach();
    }
}
