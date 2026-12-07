use std::net::TcpListener as StdListener;

use axum::{Form, Json, response::Redirect, routing::post};
use jsonwebtoken::{
    Algorithm, EncodingKey, Header, encode, get_current_timestamp,
    jwk::{Jwk, JwkSet},
};
use reqwest::Certificate;
use rsa::{PrivateKey, pkcs1::EncodeRsaPrivateKey as _};
use serde_json::{Value, json};

use super::*;

const DESKTOP: &str = "alumnus-desktop";
const CODE: &str = "authorization-code";
const KEY_ID: &str = "test-provider";
const REFRESH_TOKEN: &str = "refresh-token";
const RESOURCE: &str = "https://sync.example.com";

struct Issuer {
    url: Url,
    signing_key: EncodingKey,
    keys: JwkSet,
    pending: Mutex<Option<Authorization>>,
    parameters: RequestParameters,
}

#[derive(Deserialize)]
struct Authorization {
    response_type: String,
    client_id: String,
    redirect_uri: Url,
    scope: String,
    state: String,
    nonce: String,
    code_challenge: String,
    code_challenge_method: String,
    audience: Option<String>,
    resource: Option<String>,
}

async fn authorize(
    State(issuer): State<Arc<Issuer>>,
    Query(request): Query<Authorization>,
) -> Redirect {
    assert_eq!(request.response_type, "code");
    assert_eq!(request.client_id, DESKTOP);
    assert_eq!(request.audience, issuer.parameters.audience);
    assert_eq!(request.resource, issuer.parameters.resource);
    assert!(
        request
            .scope
            .split_whitespace()
            .any(|scope| scope == "openid")
    );
    assert_eq!(request.code_challenge_method, "S256");
    assert_eq!(request.redirect_uri.scheme(), "http");
    assert_eq!(request.redirect_uri.host_str(), Some("127.0.0.1"));
    assert!(request.redirect_uri.port().is_some_and(|port| port != 0));
    assert_eq!(request.redirect_uri.path(), "/callback");
    let mut redirect = request.redirect_uri.clone();
    redirect
        .query_pairs_mut()
        .append_pair("code", CODE)
        .append_pair("state", &request.state);
    *issuer.pending.lock().await = Some(request);
    Redirect::temporary(redirect.as_str())
}

#[derive(Deserialize)]
struct Exchange {
    grant_type: String,
    client_id: String,
    code: Option<String>,
    redirect_uri: Option<Url>,
    code_verifier: Option<String>,
    refresh_token: Option<String>,
    audience: Option<String>,
    resource: Option<String>,
}

async fn exchange(State(issuer): State<Arc<Issuer>>, Form(request): Form<Exchange>) -> Json<Value> {
    assert_eq!(request.client_id, DESKTOP);
    assert_eq!(request.audience, issuer.parameters.audience);
    assert_eq!(request.resource, issuer.parameters.resource);
    if request.grant_type == "refresh_token" {
        assert_eq!(request.refresh_token.as_deref(), Some(REFRESH_TOKEN));
        return Json(json!({
            "token_type": "Bearer",
            "access_token": "renewed-api-token",
        }));
    }

    let authorization = issuer.pending.lock().await.take().unwrap();
    assert_eq!(request.grant_type, "authorization_code");
    assert_eq!(request.code.as_deref(), Some(CODE));
    assert_eq!(request.redirect_uri, Some(authorization.redirect_uri));
    let verifier = PkceCodeVerifier::new(request.code_verifier.unwrap());
    let challenge = PkceCodeChallenge::from_code_verifier_sha256(&verifier);
    assert_eq!(challenge.as_str(), authorization.code_challenge);

    let now = get_current_timestamp();
    let mut header = Header::new(Algorithm::RS256);
    header.kid = Some(KEY_ID.into());
    let id_token = encode(
        &header,
        &json!({
            "iss": issuer.url, "aud": DESKTOP, "sub": "alice",
            "iat": now, "exp": now + 300, "nonce": authorization.nonce,
        }),
        &issuer.signing_key,
    )
    .unwrap();
    Json(json!({
        "token_type": "Bearer",
        "access_token": "api-token",
        "refresh_token": REFRESH_TOKEN,
        "id_token": id_token,
    }))
}

async fn start_issuer(
    parameters: RequestParameters,
) -> (Url, Certificate, tokio::task::JoinHandle<()>) {
    let listener = StdListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let url: Url = format!("https://{}/test-issuer", listener.local_addr().unwrap())
        .parse()
        .unwrap();
    let key = PrivateKey::new(&mut rand::rng(), 2048)
        .unwrap()
        .to_pkcs1_der()
        .unwrap();
    let signing_key = EncodingKey::from_rsa_der(key.as_bytes());
    let mut public_key = Jwk::from_encoding_key(&signing_key, Algorithm::RS256).unwrap();
    public_key.common.key_id = Some(KEY_ID.into());
    let issuer = Arc::new(Issuer {
        url: url.clone(),
        signing_key,
        keys: JwkSet {
            keys: vec![public_key],
        },
        pending: Mutex::new(None),
        parameters,
    });
    let discovery = get(|State(issuer): State<Arc<Issuer>>| async move {
        Json(json!({
            "issuer": issuer.url,
            "authorization_endpoint": format!("{}/authorize", issuer.url),
            "token_endpoint": format!("{}/token", issuer.url),
            "jwks_uri": format!("{}/jwks", issuer.url),
            "response_types_supported": ["code"],
            "subject_types_supported": ["public"],
            "id_token_signing_alg_values_supported": ["RS256"],
            "token_endpoint_auth_methods_supported": ["none"],
        }))
    });
    let app = Router::new().nest(
        "/test-issuer",
        Router::new()
            .route("/.well-known/openid-configuration", discovery)
            .route("/authorize", get(authorize))
            .route("/token", post(exchange))
            .route(
                "/jwks",
                get(|State(issuer): State<Arc<Issuer>>| async move { Json(issuer.keys.clone()) }),
            )
            .with_state(issuer),
    );
    let cert = rcgen::generate_simple_self_signed(vec![Ipv4Addr::LOCALHOST.to_string()]).unwrap();
    let root = Certificate::from_der(cert.cert.der()).unwrap();
    let tls = axum_server::tls_rustls::RustlsConfig::from_pem(
        cert.cert.pem().into_bytes(),
        cert.signing_key.serialize_pem().into_bytes(),
    )
    .await
    .unwrap();
    let server = tokio::spawn(async move {
        axum_server::from_tcp_rustls(listener, tls)
            .unwrap()
            .serve(app.into_make_service())
            .await
            .unwrap();
    });
    (url, root, server)
}

#[tokio::test]
async fn sign_in_validates_loopback_state_and_exchanges_the_pkce_code() {
    sign_in_and_refresh(RequestParameters {
        audience: Some("alumnus-sync".into()),
        resource: None,
    })
    .await;
}

#[tokio::test]
async fn sign_in_and_refresh_send_the_configured_resource() {
    sign_in_and_refresh(RequestParameters {
        audience: None,
        resource: Some(RESOURCE.into()),
    })
    .await;
}

async fn sign_in_and_refresh(parameters: RequestParameters) {
    let (issuer, root, server) = start_issuer(parameters.clone()).await;
    let client = || {
        Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .tls_certs_merge([root.clone()])
    };
    let provider = Provider::discover_with(
        Settings {
            issuer: issuer.to_string(),
            client_id: DESKTOP.into(),
            scopes: vec![],
            audience: parameters.audience,
            resource: parameters.resource,
        },
        client(),
    )
    .await
    .unwrap();
    let login = provider.begin_login().await.unwrap();
    let authorization_url = login.url().clone();
    let browser = client().build().unwrap();
    let follow_redirect = async {
        let response = browser.get(authorization_url).send().await.unwrap();
        assert_eq!(response.status(), StatusCode::TEMPORARY_REDIRECT);
        let redirect: Url = response.headers()[header::LOCATION]
            .to_str()
            .unwrap()
            .parse()
            .unwrap();
        let mut bad_state = redirect.clone();
        bad_state.set_query(Some("state=wrong&code=wrong"));
        assert_eq!(
            browser.get(bad_state).send().await.unwrap().status(),
            StatusCode::BAD_REQUEST
        );

        let response = browser.get(redirect).send().await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.text().await.unwrap(), "Return to Alumnus");
    };
    let (tokens, ()) = time::timeout(Duration::from_secs(10), async {
        tokio::join!(
            login.finish(BrowserMessages {
                returned: "Return to Alumnus".into(),
                rejected: "Sign-in was rejected".into()
            }),
            follow_redirect
        )
    })
    .await
    .expect("the authorization redirect and token exchange should finish");
    let tokens = tokens.unwrap();
    assert_eq!(tokens.account.issuer, issuer.as_str());
    assert_eq!(tokens.account.subject, "alice");
    assert_eq!(tokens.access.as_str(), "api-token");
    let refresh = tokens.refresh.unwrap();
    let renewed = provider.refresh(tokens.account, &refresh).await.unwrap();
    assert_eq!(renewed.account.subject, "alice");
    assert_eq!(renewed.access.as_str(), "renewed-api-token");
    server.abort();
}
