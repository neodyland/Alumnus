use super::*;

pub(super) type OidcClient = CoreClient<
    EndpointSet,
    EndpointNotSet,
    EndpointNotSet,
    EndpointNotSet,
    EndpointMaybeSet,
    EndpointMaybeSet,
>;

#[derive(Clone)]
pub(super) struct RequestParameters {
    pub(super) audience: Option<String>,
    pub(super) resource: Option<String>,
}

impl RequestParameters {
    pub(super) fn iter(&self) -> impl Iterator<Item = (&'static str, &str)> {
        [
            ("audience", self.audience.as_deref()),
            ("resource", self.resource.as_deref()),
        ]
        .into_iter()
        .filter_map(|(name, value)| Some((name, value?)))
    }
}

pub struct Provider {
    pub(super) client: OidcClient,
    pub(super) http: Client,
    pub(super) issuer: String,
    pub(super) scopes: Vec<String>,
    pub(super) parameters: RequestParameters,
}

pub struct BrowserLogin {
    pub(super) client: OidcClient,
    pub(super) http: Client,
    pub(super) listener: TcpListener,
    pub(super) url: Url,
    pub(super) csrf: CsrfToken,
    pub(super) verifier: PkceCodeVerifier,
    pub(super) nonce: Nonce,
    pub(super) issuer: String,
    pub(super) parameters: RequestParameters,
}

pub struct BrowserMessages {
    pub returned: String,
    pub rejected: String,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("The OpenID Connect configuration is invalid")]
    Configuration,
    #[error("The API resource must be an absolute URI without credentials or a fragment")]
    InvalidResource,
    #[error("Could not load OpenID Connect provider information")]
    Discovery,
    #[error("Could not open the local authentication callback")]
    Callback,
    #[error("The sign-in attempt timed out")]
    Timeout,
    #[error("The identity provider cancelled or denied sign-in")]
    Denied,
    #[error("Could not exchange the sign-in code or refresh token")]
    Exchange,
    #[error("Could not reach the identity provider")]
    Network,
    #[error("The identity provider returned an invalid ID token")]
    Identity,
}

impl Provider {
    pub async fn discover(settings: Settings) -> Result<Self, Error> {
        Self::discover_with(settings, Client::builder().tls_backend_native()).await
    }

    pub(super) async fn discover_with(
        settings: Settings,
        http: reqwest::ClientBuilder,
    ) -> Result<Self, Error> {
        if let Some(resource) = &settings.resource {
            let uri = Url::parse(resource).map_err(|_| Error::InvalidResource)?;
            if !alumnus_sync_protocol::valid_uri(&uri) || resource.contains(char::is_whitespace) {
                return Err(Error::InvalidResource);
            }
        }
        let issuer = IssuerUrl::new(settings.issuer).map_err(|_| Error::Configuration)?;
        if settings.client_id.trim().is_empty()
            || !https::valid_url(issuer.url())
            || issuer.url().query().is_some()
        {
            return Err(Error::Configuration);
        }
        let http = https::restrict(http)
            .timeout(Duration::from_secs(15))
            .build()
            .map_err(|_| Error::Configuration)?;
        let metadata = CoreProviderMetadata::discover_async(issuer.clone(), &|request| {
            send(http.clone(), request)
        })
        .await
        .map_err(|_| Error::Discovery)?;
        if !https::valid_url(metadata.authorization_endpoint().url())
            || metadata
                .token_endpoint()
                .is_none_or(|url| !https::valid_url(url.url()))
        {
            return Err(Error::Configuration);
        }
        // Without offline_access, a provider may revoke the refresh token when the browser
        // session ends.
        let offline_access = "offline_access";
        let mut scopes = settings.scopes;
        if !scopes.iter().any(|scope| scope == offline_access)
            && metadata.scopes_supported().is_some_and(|supported| {
                supported
                    .iter()
                    .any(|scope| scope.as_str() == offline_access)
            })
        {
            scopes.push(offline_access.into());
        }
        let client =
            CoreClient::from_provider_metadata(metadata, ClientId::new(settings.client_id), None)
                .set_auth_type(AuthType::RequestBody);
        Ok(Self {
            client,
            http,
            issuer: issuer.as_str().to_owned(),
            scopes,
            parameters: RequestParameters {
                audience: settings.audience,
                resource: settings.resource,
            },
        })
    }

    pub async fn begin_login(&self) -> Result<BrowserLogin, Error> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .map_err(|_| Error::Callback)?;
        let port = listener.local_addr().map_err(|_| Error::Callback)?.port();
        let redirect = RedirectUrl::new(format!("http://127.0.0.1:{port}/callback"))
            .map_err(|_| Error::Configuration)?;
        let client = self.client.clone().set_redirect_uri(redirect);
        let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
        let mut authorization = client
            .authorize_url(
                CoreAuthenticationFlow::AuthorizationCode,
                CsrfToken::new_random,
                Nonce::new_random,
            )
            .set_pkce_challenge(challenge)
            .add_scopes(
                self.scopes
                    .iter()
                    .filter(|scope| scope.as_str() != "openid")
                    .cloned()
                    .map(Scope::new),
            );
        for (name, value) in self.parameters.iter() {
            authorization = authorization.add_extra_param(name, value);
        }
        let (url, csrf, nonce) = authorization.url();
        Ok(BrowserLogin {
            client,
            http: self.http.clone(),
            listener,
            url,
            csrf,
            verifier,
            nonce,
            issuer: self.issuer.clone(),
            parameters: self.parameters.clone(),
        })
    }

    pub async fn refresh(&self, account: Account, token: &str) -> Result<Tokens, Error> {
        if self.issuer != account.issuer {
            return Err(Error::Configuration);
        }
        let token = RefreshToken::new(token.to_owned());
        let mut request = self
            .client
            .exchange_refresh_token(&token)
            .map_err(|_| Error::Configuration)?;
        for (name, value) in self.parameters.iter() {
            request = request.add_extra_param(name, value);
        }
        let response = request
            .request_async(&|request| send(self.http.clone(), request))
            .await
            .map_err(exchange_error)?;
        if let Some(id_token) = response.id_token() {
            let verifier = self.client.id_token_verifier();
            let claims = id_token
                .claims(&verifier, |_: Option<&Nonce>| Ok(()))
                .map_err(|_| Error::Identity)?;
            check_access_token_hash(&response, id_token, claims, &verifier)?;
            if claims.subject().as_str() != account.subject {
                return Err(Error::Identity);
            }
        }
        Ok(tokens(account, &response))
    }
}

impl BrowserLogin {
    pub fn url(&self) -> &Url {
        &self.url
    }

    pub async fn finish(self, messages: BrowserMessages) -> Result<Tokens, Error> {
        let Self {
            client,
            http,
            listener,
            csrf,
            verifier,
            nonce,
            issuer,
            parameters,
            ..
        } = self;
        let code = wait_for_callback(listener, csrf, messages).await?;
        let mut request = client
            .exchange_code(code)
            .map_err(|_| Error::Configuration)?
            .set_pkce_verifier(verifier);
        for (name, value) in parameters.iter() {
            request = request.add_extra_param(name, value);
        }
        let response = request
            .request_async(&|request| send(http.clone(), request))
            .await
            .map_err(exchange_error)?;
        let id_token = response.id_token().ok_or(Error::Identity)?;
        let verifier = client.id_token_verifier();
        let claims = id_token
            .claims(&verifier, &nonce)
            .map_err(|_| Error::Identity)?;
        check_access_token_hash(&response, id_token, claims, &verifier)?;
        Ok(tokens(
            Account {
                issuer,
                subject: claims.subject().as_str().to_owned(),
            },
            &response,
        ))
    }
}

#[derive(Deserialize)]
pub(super) struct Parameters {
    pub(super) state: Option<String>,
    pub(super) code: Option<String>,
    pub(super) error: Option<String>,
}

pub(super) struct Callback {
    pub(super) state: CsrfToken,
    pub(super) decision: Mutex<Option<oneshot::Sender<Result<AuthorizationCode, Error>>>>,
    pub(super) messages: BrowserMessages,
}

pub(super) async fn wait_for_callback(
    listener: TcpListener,
    state: CsrfToken,
    messages: BrowserMessages,
) -> Result<AuthorizationCode, Error> {
    let (send_decision, decision) = oneshot::channel();
    let state = Arc::new(Callback {
        state,
        decision: Mutex::new(Some(send_decision)),
        messages,
    });
    let router = Router::new()
        .route("/callback", get(callback))
        .with_state(state);
    let (stop, stopping) = oneshot::channel();
    let server = async move {
        axum::serve(listener, router)
            .with_graceful_shutdown(async {
                let _ = stopping.await;
            })
            .await
    };
    tokio::pin!(server);
    let result = tokio::select! {
        _ = &mut server => return Err(Error::Callback),
        result = time::timeout(Duration::from_secs(180), decision) => result,
    };
    let _ = stop.send(());
    let _ = time::timeout(Duration::from_millis(500), server).await;
    result
        .map_err(|_| Error::Timeout)?
        .map_err(|_| Error::Callback)?
}

pub(super) async fn callback(
    State(callback): State<Arc<Callback>>,
    Query(parameters): Query<Parameters>,
) -> impl IntoResponse {
    let matches = parameters.state.is_some_and(|state| {
        bool::from(state.as_bytes().ct_eq(callback.state.secret().as_bytes()))
    });
    let (status, message) = if !matches {
        (StatusCode::BAD_REQUEST, callback.messages.rejected.clone())
    } else if let Some(send) = callback.decision.lock().await.take() {
        let decision = match (parameters.code, parameters.error) {
            (Some(code), None) if !code.is_empty() => Ok(AuthorizationCode::new(code)),
            _ => Err(Error::Denied),
        };
        let success = decision.is_ok();
        let _ = send.send(decision);
        if success {
            (StatusCode::OK, callback.messages.returned.clone())
        } else {
            (StatusCode::BAD_REQUEST, callback.messages.rejected.clone())
        }
    } else {
        (StatusCode::GONE, callback.messages.rejected.clone())
    };
    (
        status,
        [
            (header::CACHE_CONTROL, "no-store"),
            (header::REFERRER_POLICY, "no-referrer"),
        ],
        message,
    )
}

pub(super) fn exchange_error(
    error: RequestTokenError<https::ResponseError, StandardErrorResponse<CoreErrorResponseType>>,
) -> Error {
    match error {
        RequestTokenError::Request(_) => Error::Network,
        _ => Error::Exchange,
    }
}

pub(super) fn check_access_token_hash(
    response: &CoreTokenResponse,
    id_token: &CoreIdToken,
    claims: &CoreIdTokenClaims,
    verifier: &CoreIdTokenVerifier<'_>,
) -> Result<(), Error> {
    if let Some(expected) = claims.access_token_hash() {
        let algorithm = id_token.signing_alg().map_err(|_| Error::Identity)?;
        let key = id_token
            .signing_key(verifier)
            .map_err(|_| Error::Identity)?;
        let actual = AccessTokenHash::from_token(response.access_token(), algorithm, key)
            .map_err(|_| Error::Identity)?;
        if actual != *expected {
            return Err(Error::Identity);
        }
    }
    Ok(())
}

pub(super) fn tokens(account: Account, response: &CoreTokenResponse) -> Tokens {
    Tokens {
        account,
        access: Zeroizing::new(response.access_token().secret().to_owned()),
        refresh: response
            .refresh_token()
            .map(|token| Zeroizing::new(token.secret().to_owned())),
        expires_in: response.expires_in(),
    }
}

pub(super) async fn send(
    http: Client,
    request: HttpRequest,
) -> Result<HttpResponse, https::ResponseError> {
    let (parts, body) = request.into_parts();
    let response = http
        .request(parts.method, parts.uri.to_string())
        .headers(parts.headers)
        .body(body)
        .send()
        .await
        .map_err(|error| https::ResponseError::Transport(error.without_url()))?;
    let mut message = HttpResponse::new(Vec::new());
    *message.status_mut() = response.status();
    *message.headers_mut() = response.headers().clone();
    *message.body_mut() = https::read(response, 256 * 1024).await?;
    Ok(message)
}
