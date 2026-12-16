//! The JWKS id token verifier of per-user upstream tokens: the key set comes from a local JWKS
//! endpoint through the outbound OAuth client, and every claim check refuses with its own error.

use std::time::Duration;

use axum::Router;
use axum::http::{StatusCode, header};
use axum::routing::get;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use jiff::Timestamp;
use litellm_infra_http::{HttpClients, HttpConfig, TargetScope};
use litellm_infra_mcp::oauth::{JwksIdTokenVerifier, OAuthHttp, OAuthLimits};
use litellm_ports::oauth::{IdClaims, IdTokenVerifier, VerifyError};
use litellm_test_suite::mcp_fixture::ServedRouter;
use litellm_util::jws::{SigningKey, sign_compact};
use litellm_util::secret::SecretValue;
use serde_json::{Map, Value, json};
use url::Url;

use super::upstream::loopback;

const ISSUER: &str = "https://idp.example";
const AUDIENCE: &str = "gateway-client";
const NONCE: &str = "nonce-1";
const NOW: i64 = 1_800_000_000;

fn key(seed: u8) -> SigningKey {
    SigningKey::Ed25519(ed25519_dalek::SigningKey::from_bytes(&[seed; 32]))
}

fn jwks(key: &SigningKey) -> String {
    let secret = match key {
        SigningKey::Ed25519(secret) => Some(secret),
        _ => None,
    }
    .expect("the tests sign with Ed25519 keys");
    json!({"keys": [{
        "kty": "OKP", "crv": "Ed25519", "kid": "k1",
        "x": URL_SAFE_NO_PAD.encode(secret.verifying_key().as_bytes()),
    }]})
    .to_string()
}

/// A JWKS endpoint for `key` at `/jwks`, a failing one at `/broken` and an unreadable one at
/// `/garbage`.
async fn idp(key: &SigningKey) -> ServedRouter {
    let body = jwks(key);
    let router = Router::new()
        .route(
            "/jwks",
            get(move || {
                let body = body.clone();
                async move { ([(header::CONTENT_TYPE, "application/json")], body) }
            }),
        )
        .route(
            "/broken",
            get(|| async { StatusCode::INTERNAL_SERVER_ERROR }),
        )
        .route("/garbage", get(|| async { "this is not a key set" }));
    ServedRouter::start(router).await.unwrap()
}

fn verifier() -> JwksIdTokenVerifier {
    JwksIdTokenVerifier::new(OAuthHttp::new(
        HttpClients::new(HttpConfig::default()).unwrap(),
        TargetScope::Platform(loopback()),
        OAuthLimits {
            timeout: Duration::from_secs(3),
            connect_timeout: Duration::from_secs(2),
            max_body_bytes: 64 << 10,
        },
    ))
}

fn now() -> Timestamp {
    Timestamp::from_second(NOW).unwrap()
}

fn claims() -> Map<String, Value> {
    json!({
        "iss": ISSUER,
        "sub": "user-1",
        "aud": AUDIENCE,
        "exp": NOW + 600,
        "nbf": NOW - 10,
        "nonce": NONCE,
        "email": "user@example.com",
        "email_verified": true,
        "groups": ["admins"],
    })
    .as_object()
    .cloned()
    .expect("an object literal")
}

fn signed(key: &SigningKey, claims: &Map<String, Value>) -> SecretValue {
    SecretValue::new(sign_compact(key, Some("k1"), claims).unwrap())
}

/// `claims()` with `name` set to `value`, or removed when `value` is null.
fn with(name: &str, value: Value) -> Map<String, Value> {
    let mut claims = claims();
    if value.is_null() {
        claims.remove(name);
    } else {
        claims.insert(name.to_owned(), value);
    }
    claims
}

async fn verify(
    idp: &ServedRouter,
    token: &SecretValue,
    nonce: Option<&str>,
) -> Result<IdClaims, VerifyError> {
    verifier()
        .verify(
            token,
            ISSUER,
            &idp.url("/jwks").unwrap(),
            &["other-client".to_owned(), AUDIENCE.to_owned()],
            nonce,
            now(),
        )
        .await
}

#[tokio::test]
async fn a_valid_id_token_yields_its_identity_claims() {
    let key = key(21);
    let idp = idp(&key).await;
    let claims = verify(&idp, &signed(&key, &claims()), Some(NONCE))
        .await
        .unwrap();
    assert_eq!(claims.issuer, ISSUER);
    assert_eq!(claims.subject, "user-1");
    assert_eq!(claims.email.as_deref(), Some("user@example.com"));
    assert_eq!(claims.email_verified, Some(true));
    assert_eq!(claims.audience, vec![AUDIENCE.to_owned()]);
    assert_eq!(claims.nonce.as_deref(), Some(NONCE));
    assert_eq!(claims.exp, Timestamp::from_second(NOW + 600).unwrap());
    assert_eq!(claims.extra["groups"], json!(["admins"]));

    // An audience list passes when one of its strings is expected; a flow without a nonce takes
    // the token whatever nonce it carries, and the identity fields stay optional.
    let mut many = with("aud", json!([7, "someone-else", AUDIENCE]));
    many.remove("email");
    many.remove("email_verified");
    let claims = verify(&idp, &signed(&key, &many), None).await.unwrap();
    assert_eq!(
        claims.audience,
        vec!["someone-else".to_owned(), AUDIENCE.to_owned()]
    );
    assert_eq!(claims.email, None);
    assert_eq!(claims.email_verified, None);
}

#[tokio::test]
async fn each_failed_claim_check_has_its_own_refusal() {
    let key = key(22);
    let idp = idp(&key).await;
    let cases = [
        (
            "wrong issuer",
            with("iss", json!("https://evil.example")),
            VerifyError::WrongIssuer,
        ),
        (
            "no issuer",
            with("iss", Value::Null),
            VerifyError::WrongIssuer,
        ),
        (
            "wrong audience",
            with("aud", json!("someone-else")),
            VerifyError::WrongAudience,
        ),
        (
            "audience list without ours",
            with("aud", json!(["a", "b"])),
            VerifyError::WrongAudience,
        ),
        (
            "audience of another type",
            with("aud", json!(42)),
            VerifyError::WrongAudience,
        ),
        (
            "no audience",
            with("aud", Value::Null),
            VerifyError::WrongAudience,
        ),
        (
            "no expiry",
            with("exp", Value::Null),
            VerifyError::Malformed,
        ),
        (
            "expiry as text",
            with("exp", json!("tomorrow")),
            VerifyError::Malformed,
        ),
        ("expired", with("exp", json!(NOW - 1)), VerifyError::Expired),
        (
            "expiring now",
            with("exp", json!(NOW)),
            VerifyError::Expired,
        ),
        (
            "not yet valid",
            with("nbf", json!(NOW + 60)),
            VerifyError::NotYetValid,
        ),
        (
            "no nonce",
            with("nonce", Value::Null),
            VerifyError::NonceMismatch,
        ),
        (
            "another nonce",
            with("nonce", json!("nonce-2")),
            VerifyError::NonceMismatch,
        ),
        (
            "no subject",
            with("sub", Value::Null),
            VerifyError::Malformed,
        ),
        (
            "empty subject",
            with("sub", json!("")),
            VerifyError::Malformed,
        ),
    ];
    for (label, claims, expected) in cases {
        assert_eq!(
            verify(&idp, &signed(&key, &claims), Some(NONCE)).await,
            Err(expected),
            "{label}"
        );
    }
}

#[tokio::test]
async fn a_token_not_signed_by_the_issuer_keys_is_refused_before_its_claims_are_read() {
    let key = key(23);
    let idp = idp(&key).await;
    assert_eq!(
        verify(&idp, &signed(&self::key(24), &claims()), Some(NONCE)).await,
        Err(VerifyError::BadSignature)
    );
    let part = |value: Value| URL_SAFE_NO_PAD.encode(value.to_string());
    let payload = part(Value::Object(claims()));
    for alg in ["none", "HS256"] {
        let token = format!("{}.{payload}.c2ln", part(json!({"alg": alg, "kid": "k1"})));
        assert_eq!(
            verify(&idp, &SecretValue::new(token), Some(NONCE)).await,
            Err(VerifyError::AlgNotAllowed),
            "{alg}"
        );
    }
    for token in ["not-a-token", "a.b.c", ""] {
        assert_eq!(
            verify(&idp, &SecretValue::new(token), Some(NONCE)).await,
            Err(VerifyError::Malformed),
            "{token}"
        );
    }
}

#[tokio::test]
async fn an_unusable_key_set_makes_the_key_unavailable() {
    let key = key(25);
    let idp = idp(&key).await;
    let token = signed(&key, &claims());
    let refused = Url::parse("http://10.255.255.1/jwks").unwrap();
    for jwks_url in [
        idp.url("/broken").unwrap(),
        idp.url("/garbage").unwrap(),
        idp.url("/missing").unwrap(),
        refused,
    ] {
        assert_eq!(
            verifier()
                .verify(
                    &token,
                    ISSUER,
                    &jwks_url,
                    &[AUDIENCE.to_owned()],
                    Some(NONCE),
                    now()
                )
                .await,
            Err(VerifyError::KeyUnavailable),
            "{jwks_url}"
        );
    }
}
