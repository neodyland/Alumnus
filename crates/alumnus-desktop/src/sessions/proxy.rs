use alumnus_client_core::ssh::{
    Event,
    proxy::{Error, Proxy, ProxyCredentials, ProxyLogin},
};
use alumnus_sync_protocol::ProxySettings;
use gpui::{Context, Window};
use uuid::Uuid;

use super::{Phase, Session};
use crate::tr;

#[derive(Clone)]
pub(crate) struct ProxyProfile {
    pub settings: ProxySettings,
    pub login_id: Option<String>,
    pub personal_vault: Option<Uuid>,
}

impl Session {
    pub(super) fn load_proxies(
        &mut self,
        profiles: Vec<Option<ProxyProfile>>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if !profiles
            .iter()
            .flatten()
            .any(|profile| profile.settings.requires_authentication)
        {
            self.start_ssh(
                profiles
                    .into_iter()
                    .map(|profile| {
                        profile.map(|profile| Proxy {
                            settings: profile.settings,
                            credentials: None,
                        })
                    })
                    .collect(),
                window,
                cx,
            );
            return;
        }
        let work = self.runtime.spawn_blocking(move || {
            profiles
                .into_iter()
                .map(|profile| {
                    profile
                        .map(|profile| {
                            let login = if profile.settings.requires_authentication {
                                let id = profile.login_id.as_deref().ok_or(Error::Credentials)?;
                                let login = ProxyLogin::load(id).map_err(|_| Error::Credentials)?;
                                Some(login.ok_or(Error::Credentials)?)
                            } else {
                                None
                            };
                            Ok((profile, login))
                        })
                        .transpose()
                })
                .collect::<Result<Vec<_>, Error>>()
        });
        self.task = Some(cx.spawn_in(window, async move |session, cx| {
            let loaded = work.await.unwrap_or(Err(Error::Credentials));
            let _ = session.update_in(cx, |session, window, cx| {
                if !matches!(session.phase, Phase::Connecting) {
                    return;
                }
                let proxies = loaded.and_then(|profiles| {
                    let keychain = session.keychain.read(cx);
                    profiles
                        .into_iter()
                        .map(|profile| {
                            profile
                                .map(|(profile, login)| {
                                    let credentials = match login {
                                        None => None,
                                        Some(ProxyLogin::Direct(credentials)) => Some(credentials),
                                        Some(ProxyLogin::Identity(id)) => {
                                            let identity = keychain
                                                .identity_in_scope(profile.personal_vault, id)
                                                .ok_or(Error::Credentials)?;
                                            Some(ProxyCredentials {
                                                username: identity.username.clone(),
                                                password: identity
                                                    .password
                                                    .clone()
                                                    .ok_or(Error::Credentials)?,
                                            })
                                        }
                                    };
                                    Ok(Proxy {
                                        settings: profile.settings,
                                        credentials,
                                    })
                                })
                                .transpose()
                        })
                        .collect()
                });
                match proxies {
                    Ok(proxies) => session.start_ssh(proxies, window, cx),
                    Err(error) => session.handle(Event::Closed(Err(error.into())), window, cx),
                }
                cx.notify();
            });
        }));
    }

    pub(super) fn proxy_error(&self, error: &Error) -> String {
        self.text(match error {
            Error::InvalidEndpoint => tr!("proxy_endpoint_invalid"),
            Error::Credentials => tr!("proxy_credentials_load_failed"),
            Error::Authentication => tr!("proxy_auth_rejected"),
            Error::Rejected => tr!("proxy_connection_rejected"),
            Error::InvalidResponse => tr!("proxy_invalid_response"),
            Error::Timeout => tr!("proxy_connection_timeout"),
            Error::Io(_) => tr!("proxy_connection_failed"),
        })
    }
}
