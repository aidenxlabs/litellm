//! API JWT verification (design §8.21.8, plan Task 23): the claim rules on top of the shared
//! compact-JWS verification in [`litellm_util::jws`] and the JWK Set cache in [`crate::jwks_cache`].
//!
//! The header is judged before any key is looked up: an algorithm off the allow list (`none`, the
//! HMAC family, anything unknown) and a missing `kid` end the verification without a fetch. Then
//! the signature, then issuer, audience, the tenant pin and the time claims. Only a token that
//! passed all of them is sent to the provider's OIDC UserInfo endpoint, when the provider names
//! one (§8.21.8). Failures name the rule that failed and never carry a token or a claim value.

use std::time::Duration;

use jiff::Timestamp;
use litellm_domain::identity::jwt::{
    CLOCK_SKEW_S, JwtRejection, claims_acceptable, header_acceptable,
};
use litellm_domain::identity::provider::JwtConfig;
use litellm_infra_http::{HttpClients, UrlPolicy};
use litellm_ports::identity::{
    IdpError, JwksSource, JwtProbe, ProviderRow, UnverifiedJwt, VerifiedJwt,
};
use litellm_util::secret::SecretValue;
use moka::future::Cache;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use url::Url;

use crate::http_bridge::Bridge;
use crate::jwks_cache::{CachePolicy, JwksCache, KeysError};
use litellm_util::jws::{Jws, JwsError, unverified_payload};

const MAX_SUBJECT_CHARS: usize = 255;
const USERINFO_CAPACITY: u64 = 100_000;

/// Limits of the JWT verifier. The defaults are the production values (§8.21.8).
#[derive(Debug, Clone)]
pub struct JwtSettings {
    /// What platform-level providers may reach; organization-level providers are always held to
    /// public addresses.
    pub platform_policy: UrlPolicy,
    /// Connect and whole-request limit of a JWK Set fetch.
    pub request_timeout: Duration,
    /// Largest accepted JWK Set reply.
    pub max_body_bytes: usize,
    /// How long a fetched JWK Set is fresh (the old `public_key_ttl`).
    pub jwks_ttl: Duration,
    /// How long after the fetch a copy may still serve when the provider cannot be reached (the
    /// old `public_key_stale_ttl`).
    pub jwks_max_age: Duration,
    /// The shortest time between two fetches of one provider's JWK Set.
    pub jwks_refresh_cooldown: Duration,
    /// Connect and whole-request limit of a UserInfo call.
    pub userinfo_timeout: Duration,
    /// Largest accepted UserInfo reply.
    pub userinfo_max_body_bytes: usize,
    /// The longest a UserInfo answer is reused (the old `oidc_userinfo_cache_ttl`); never past
    /// the expiry of the token it was asked for.
    pub userinfo_cache_ttl: Duration,
}

impl Default for JwtSettings {
    fn default() -> JwtSettings {
        JwtSettings {
            platform_policy: UrlPolicy::public_only(),
            request_timeout: Duration::from_secs(10),
            max_body_bytes: 256 * 1024,
            jwks_ttl: Duration::from_secs(600),
            jwks_max_age: Duration::from_secs(3600),
            jwks_refresh_cooldown: Duration::from_secs(60),
            userinfo_timeout: Duration::from_secs(5),
            userinfo_max_body_bytes: 64 * 1024,
            userinfo_cache_ttl: Duration::from_secs(300),
        }
    }
}

/// [`JwksSource`] over the shared outbound client (D15, D16).
#[derive(Clone)]
pub struct JwtVerifier {
    jwks: JwksCache,
    userinfo: Userinfo,
}

impl JwtVerifier {
    pub fn new(http: HttpClients) -> JwtVerifier {
        JwtVerifier::with_settings(http, JwtSettings::default())
    }

    pub fn with_settings(http: HttpClients, settings: JwtSettings) -> JwtVerifier {
        let userinfo = Userinfo {
            bridge: Bridge::new(
                http.clone(),
                settings.platform_policy.clone(),
                settings.userinfo_timeout,
                settings.userinfo_max_body_bytes,
            ),
            ttl: settings.userinfo_cache_ttl,
            answers: Cache::builder()
                .time_to_live(settings.userinfo_cache_ttl)
                .max_capacity(USERINFO_CAPACITY)
                .build(),
        };
        let bridge = Bridge::new(
            http,
            settings.platform_policy,
            settings.request_timeout,
            settings.max_body_bytes,
        );
        JwtVerifier {
            jwks: JwksCache::new(
                bridge,
                CachePolicy {
                    ttl: settings.jwks_ttl,
                    max_age: settings.jwks_max_age,
                    cooldown: settings.jwks_refresh_cooldown,
                },
            ),
            userinfo,
        }
    }
}

/// The OIDC UserInfo calls of the providers that name an endpoint (§8.21.8, the old
/// `oidc_userinfo_enabled`): a GET with the verified token as bearer, through the provider's egress
/// policy, time- and size-bounded, redirects never followed.
#[derive(Clone)]
struct Userinfo {
    bridge: Bridge,
    ttl: Duration,
    answers: Cache<[u8; 32], Answer>,
}

/// A UserInfo answer and the instant it may no longer be used.
#[derive(Clone)]
struct Answer {
    claims: Map<String, Value>,
    until: Timestamp,
}

impl Userinfo {
    /// `claims` with the names that only the endpoint `url` answers for `token`: a verified
    /// claim is never replaced. The answer must be for the token's own `sub` (OIDC Core §5.3.2),
    /// else the token is refused; an endpoint that cannot answer with a JSON object refuses it
    /// too (fail closed).
    async fn enrich(
        &self,
        p: &ProviderRow,
        url: &Url,
        token: &SecretValue,
        mut claims: Map<String, Value>,
        expires_at: Timestamp,
        now: Timestamp,
    ) -> Result<Map<String, Value>, JwtRejection> {
        let answer = self.answer(p, url, token, expires_at, now).await?;
        let subject = text(&answer, "sub");
        if subject.is_none() || subject != text(&claims, "sub") {
            tracing::warn!(event = "userinfo_subject_mismatch", provider = %p.id);
            return Err(JwtRejection::UserinfoSubjectMismatch);
        }
        for (name, value) in answer {
            claims.entry(name).or_insert(value);
        }
        Ok(claims)
    }

    /// The endpoint's answer for `token`, reused under the sha256 of the provider, the endpoint and
    /// the token until the token expires, at most `ttl`.
    async fn answer(
        &self,
        p: &ProviderRow,
        url: &Url,
        token: &SecretValue,
        expires_at: Timestamp,
        now: Timestamp,
    ) -> Result<Map<String, Value>, JwtRejection> {
        let key = answer_key(p, url, token);
        if let Some(hit) = self.answers.get(&key).await
            && hit.until > now
        {
            return Ok(hit.claims);
        }
        let reply = self
            .bridge
            .get(p, url, Some(token))
            .await
            .map_err(|error| {
                tracing::warn!(provider = %p.id, ?error, "the userinfo endpoint did not answer");
                JwtRejection::UserinfoUnavailable
            })?;
        let claims: Map<String, Value> = serde_json::from_slice(&reply).map_err(|_| {
            tracing::warn!(provider = %p.id, "the userinfo reply is not a JSON object");
            JwtRejection::UserinfoUnavailable
        })?;
        let until = now
            .checked_add(self.ttl)
            .map_or(expires_at, |end| end.min(expires_at));
        self.answers
            .insert(
                key,
                Answer {
                    claims: claims.clone(),
                    until,
                },
            )
            .await;
        Ok(claims)
    }
}

fn answer_key(p: &ProviderRow, url: &Url, token: &SecretValue) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(p.id.to_string().as_bytes());
    hasher.update([0]);
    hasher.update(url.as_str().as_bytes());
    hasher.update([0]);
    hasher.update(token.expose().as_bytes());
    hasher.finalize().into()
}

impl JwtProbe for JwtVerifier {
    async fn refresh_jwks(&self, p: &ProviderRow, cfg: &JwtConfig) -> Result<(), IdpError> {
        self.jwks
            .refresh(p, &cfg.jwks_uri, Timestamp::now())
            .await
            .map_err(|error| match error {
                KeysError::Policy => IdpError::PolicyViolation,
                KeysError::UnknownKid | KeysError::Unavailable => IdpError::Jwks,
            })
    }
}

fn audiences(claims: &Map<String, Value>) -> Vec<String> {
    match claims.get("aud") {
        Some(Value::String(one)) => vec![one.clone()],
        Some(Value::Array(many)) => many
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
        _ => Vec::new(),
    }
}

fn numeric_date(claims: &Map<String, Value>, name: &str) -> Option<i64> {
    let value = claims.get(name)?;
    value
        .as_i64()
        .or_else(|| value.as_f64().map(|seconds| seconds.floor() as i64))
}

fn text<'a>(claims: &'a Map<String, Value>, name: &str) -> Option<&'a str> {
    claims.get(name).and_then(Value::as_str)
}

fn check_claims(
    cfg: &JwtConfig,
    claims: &Map<String, Value>,
    now: Timestamp,
) -> Result<(), JwtRejection> {
    if text(claims, "iss") != Some(cfg.issuer.as_str()) {
        return Err(JwtRejection::IssuerMismatch);
    }
    if !audiences(claims).contains(&cfg.audience) {
        return Err(JwtRejection::AudienceMismatch);
    }
    if let Some((claim, pinned)) = &cfg.tenant_claim
        && text(claims, claim) != Some(pinned.as_str())
    {
        return Err(JwtRejection::TenantMismatch);
    }
    claims_acceptable(
        numeric_date(claims, "iat"),
        numeric_date(claims, "exp"),
        numeric_date(claims, "nbf"),
        now.as_second(),
        cfg.max_token_lifetime_s,
        CLOCK_SKEW_S,
    )
}

impl JwksSource for JwtVerifier {
    fn peek(&self, token: &SecretValue) -> Option<UnverifiedJwt> {
        let claims = unverified_payload(token.expose())?;
        Some(UnverifiedJwt {
            issuer: text(&claims, "iss")?.to_owned(),
            audiences: audiences(&claims),
        })
    }

    async fn verify_jwt(
        &self,
        p: &ProviderRow,
        cfg: &JwtConfig,
        token: &SecretValue,
        now: Timestamp,
    ) -> Result<VerifiedJwt, JwtRejection> {
        let jws = Jws::parse(token.expose()).map_err(|error| match error {
            JwsError::Malformed => JwtRejection::Malformed,
            JwsError::Algorithm => JwtRejection::AlgNotAllowed,
            JwsError::Signature => JwtRejection::BadSignature,
        })?;
        header_acceptable(jws.alg.name(), jws.kid.as_deref())?;
        let keys = self
            .jwks
            .keys_for(p, &cfg.jwks_uri, jws.alg, jws.kid.as_deref(), now)
            .await
            .map_err(|error| match error {
                KeysError::UnknownKid => JwtRejection::UnknownKid,
                KeysError::Policy | KeysError::Unavailable => JwtRejection::JwksUnavailable,
            })?;
        jws.verify(&keys).map_err(|_| JwtRejection::BadSignature)?;
        check_claims(cfg, &jws.claims, now)?;
        let subject = text(&jws.claims, &cfg.claim_map.user_id)
            .filter(|s| !s.is_empty() && s.chars().count() <= MAX_SUBJECT_CHARS)
            .ok_or(JwtRejection::MissingClaim)?
            .to_owned();
        let expires_at = numeric_date(&jws.claims, "exp")
            .and_then(|exp| Timestamp::from_second(exp).ok())
            .ok_or(JwtRejection::MissingClaim)?;
        let claims = match &cfg.userinfo {
            Some(url) => {
                self.userinfo
                    .enrich(p, url, token, jws.claims, expires_at, now)
                    .await?
            }
            None => jws.claims,
        };
        Ok(VerifiedJwt {
            provider: p.id,
            subject,
            claims,
            expires_at,
        })
    }
}
