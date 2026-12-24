use super::*;

pub(super) async fn authenticate(
    session: &mut client::Handle<HostVerifier>,
    username: &str,
    host_key: &HostKey,
    events: &mpsc::Sender<Event>,
) -> Result<(), Error> {
    // RFC 4252 defines "none" as the way to discover methods without sending credentials.
    let initial = session.authenticate_none(username).await?;
    let AuthResult::Failure {
        remaining_methods, ..
    } = initial
    else {
        return Ok(());
    };
    let mut methods = remaining_methods;
    let mut notice = None;
    loop {
        let offered: Vec<_> = methods
            .iter()
            .copied()
            .filter(|method| {
                matches!(
                    method,
                    MethodKind::Password | MethodKind::PublicKey | MethodKind::KeyboardInteractive
                )
            })
            .collect();
        if session.is_closed() {
            return Err(russh::Error::Disconnect.into());
        }
        if offered.is_empty() {
            return Err(Error::UnsupportedAuthentication);
        }
        let auth = if matches!(notice, Some(AuthNotice::MoreRequired))
            && offered == [MethodKind::KeyboardInteractive]
        {
            deliver(
                events,
                Event::AuthenticationContinues(MethodKind::KeyboardInteractive),
            )
            .await?;
            Authentication::KeyboardInteractive
        } else {
            let (answer, response) = oneshot::channel();
            deliver(
                events,
                Event::Authenticate {
                    agent: session.agent_session_binding().cloned().map(agent::Request),
                    methods: offered,
                    host_key: host_key.clone(),
                    notice,
                    answer,
                },
            )
            .await?;
            response.await.map_err(|_| Error::Cancelled)?
        };
        if !methods.contains(&auth.method()) {
            return Err(Error::UnsupportedAuthentication);
        }
        let agent = matches!(auth, Authentication::Agent(_));
        match authenticate_with(session, username, auth, host_key, events).await {
            Ok(AuthResult::Success) => return Ok(()),
            Ok(AuthResult::Failure {
                remaining_methods,
                partial_success,
            }) => {
                methods = remaining_methods;
                notice = Some(if partial_success {
                    AuthNotice::MoreRequired
                } else {
                    AuthNotice::Rejected
                });
            }
            Err(Error::Key(_)) if agent => notice = Some(AuthNotice::AgentUnavailable),
            Err(Error::Key(_)) => notice = Some(AuthNotice::KeyUnavailable),
            #[cfg(all(windows, any(feature = "windows-hello", feature = "fido2")))]
            Err(Error::WebAuthn(webauthn::Error::Cancelled)) => notice = None,
            #[cfg(all(windows, any(feature = "windows-hello", feature = "fido2")))]
            Err(Error::WebAuthn(error)) => {
                tracing::warn!(%error, "The security key could not authenticate");
                notice = Some(AuthNotice::SecurityKeyUnavailable);
            }
            #[cfg(all(target_os = "macos", feature = "touch-id"))]
            Err(Error::TouchId(touch_id::Error::Cancelled)) => notice = None,
            #[cfg(all(target_os = "macos", feature = "touch-id"))]
            Err(Error::TouchId(error)) => {
                tracing::warn!(%error, "Touch ID could not authenticate");
                notice = Some(AuthNotice::SecurityKeyUnavailable);
            }
            Err(Error::CredentialsHostChanged) => notice = Some(AuthNotice::CredentialsHostChanged),
            Err(error) => return Err(error),
        }
    }
}

pub(super) async fn authenticate_with(
    session: &mut client::Handle<HostVerifier>,
    username: &str,
    auth: Authentication,
    host_key: &HostKey,
    events: &mpsc::Sender<Event>,
) -> Result<AuthResult, Error> {
    let fingerprint = match &auth {
        Authentication::Password {
            host_fingerprint, ..
        }
        | Authentication::StoredKey {
            host_fingerprint, ..
        } => host_fingerprint.as_deref(),
        #[cfg(all(windows, feature = "windows-hello"))]
        Authentication::WindowsHello {
            host_fingerprint, ..
        } => host_fingerprint.as_deref(),
        #[cfg(all(target_os = "macos", feature = "touch-id"))]
        Authentication::TouchId {
            host_fingerprint, ..
        } => host_fingerprint.as_deref(),
        _ => None,
    };
    if fingerprint.is_some_and(|fingerprint| fingerprint != host_key.fingerprint) {
        return Err(Error::CredentialsHostChanged);
    }
    let result = match auth {
        Authentication::Agent(login) => login.authenticate(session, username).await?,
        Authentication::Password { password, .. } => {
            session
                .authenticate_password(username, password.as_str())
                .await?
        }
        auth @ (Authentication::PrivateKey { .. } | Authentication::StoredKey { .. }) => {
            #[cfg(all(windows, feature = "fido2"))]
            let window = match &auth {
                Authentication::PrivateKey { window, .. }
                | Authentication::StoredKey { window, .. } => *window,
                _ => None,
            };
            let (label, secret, passphrase, fallback_password) = match auth {
                Authentication::PrivateKey { path, .. } => {
                    let label = path.display().to_string();
                    let secret =
                        tokio::task::spawn_blocking(move || crate::keychain::read_import(&path))
                            .await?
                            .map_err(Error::KeyFile)?;
                    (label, secret, None, None)
                }
                Authentication::StoredKey {
                    label,
                    secret,
                    passphrase,
                    fallback_password,
                    ..
                } => (label, secret, passphrase, fallback_password),
                _ => unreachable!(),
            };
            let key = if let Some(passphrase) = passphrase {
                tokio::task::spawn_blocking(move || {
                    keys::decode_secret_key(&secret, Some(&passphrase))
                })
                .await??
            } else {
                match keys::decode_secret_key(&secret, None) {
                    Err(keys::Error::KeyIsEncrypted) => {
                        let (answer, response) = oneshot::channel();
                        deliver(events, Event::KeyPassphrase { label, answer }).await?;
                        let password = response.await.map_err(|_| Error::Cancelled)?;
                        tokio::task::spawn_blocking(move || {
                            keys::decode_secret_key(&secret, Some(&password))
                        })
                        .await??
                    }
                    result => result?,
                }
            };
            #[cfg(all(windows, feature = "fido2"))]
            if let Some(security_key) = key.key_data().sk_ecdsa_p256() {
                let mut signer = webauthn::Key::from_fido2(
                    key.public_key().clone(),
                    security_key,
                    window.ok_or(webauthn::Error::Unavailable)?,
                )?;
                let result = session
                    .authenticate_publickey_with(username, signer.public.clone(), None, &mut signer)
                    .await?;
                return password_after_key(session, username, result, fallback_password).await;
            }
            let hash = session
                .best_supported_rsa_hash()
                .await?
                .flatten()
                .or(Some(HashAlg::Sha256));
            let result = session
                .authenticate_publickey(username, PrivateKeyWithHashAlg::new(Arc::new(key), hash))
                .await?;
            password_after_key(session, username, result, fallback_password).await?
        }
        #[cfg(all(windows, feature = "windows-hello"))]
        Authentication::WindowsHello {
            mut key,
            fallback_password,
            ..
        } => {
            let result = session
                .authenticate_publickey_with(username, key.public.clone(), None, &mut key)
                .await?;
            password_after_key(session, username, result, fallback_password).await?
        }
        #[cfg(all(target_os = "macos", feature = "touch-id"))]
        Authentication::TouchId {
            mut key,
            fallback_password,
            ..
        } => {
            let result = session
                .authenticate_publickey_with(username, key.public.clone(), None, &mut key)
                .await?;
            password_after_key(session, username, result, fallback_password).await?
        }
        Authentication::KeyboardInteractive => {
            return keyboard_interactive(session, username, events).await;
        }
    };
    Ok(result)
}

pub(super) async fn password_after_key(
    session: &mut client::Handle<HostVerifier>,
    username: &str,
    result: AuthResult,
    fallback: Option<Zeroizing<String>>,
) -> Result<AuthResult, Error> {
    if let AuthResult::Failure {
        remaining_methods, ..
    } = &result
        && remaining_methods.contains(&MethodKind::Password)
        && let Some(password) = fallback
    {
        return Ok(session
            .authenticate_password(username, password.as_str())
            .await?);
    }
    Ok(result)
}

pub(super) async fn keyboard_interactive(
    session: &mut client::Handle<HostVerifier>,
    username: &str,
    events: &mpsc::Sender<Event>,
) -> Result<AuthResult, Error> {
    let mut step = session
        .authenticate_keyboard_interactive_start(username, None::<String>)
        .await?;
    let mut rounds = 0;
    loop {
        match step {
            KeyboardInteractiveAuthResponse::Success => return Ok(AuthResult::Success),
            KeyboardInteractiveAuthResponse::Failure {
                remaining_methods,
                partial_success,
            } => {
                return Ok(AuthResult::Failure {
                    remaining_methods,
                    partial_success,
                });
            }
            KeyboardInteractiveAuthResponse::InfoRequest {
                name,
                instructions,
                prompts,
            } => {
                rounds += 1;
                if rounds > 16
                    || prompts.len() > 16
                    || name.len() > 256
                    || instructions.len() > 4096
                    || prompts.iter().any(|prompt| prompt.prompt.len() > 1024)
                {
                    return Err(Error::InteractiveLimit);
                }
                let expected = prompts.len();
                let (answer, response) = oneshot::channel();
                deliver(
                    events,
                    Event::KeyboardInteractive {
                        name,
                        instructions,
                        prompts,
                        answer,
                    },
                )
                .await?;
                let mut responses = response.await.map_err(|_| Error::Cancelled)?;
                if responses.len() != expected {
                    return Err(Error::Cancelled);
                }
                step = session
                    .authenticate_keyboard_interactive_respond(std::mem::take(&mut *responses))
                    .await?;
            }
        }
    }
}
