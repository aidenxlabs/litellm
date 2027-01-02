//! `/onboarding/get_token` and `/onboarding/claim_token` (plan Task 28; design §8.23.23; D21,
//! E-T27-2, E-T27-3, E-T26-1): the legacy field names, the error shapes, and the per-source
//! throttle of tokens that do not work.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use axum::Router;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use http::StatusCode;
use ipnet::IpNet;
use jiff::{SignedDuration, Timestamp};
use litellm_api_http::onboarding::{OnboardingState, router};
use litellm_app::admin::throttle::{AdminThrottle, AdminThrottleConfig};
use litellm_app::identity::onboarding::{InviteRequest, Onboarding};
use litellm_app::{SystemClock, UlidGen};
use litellm_domain::authz::Role;
use litellm_domain::identity::password::PasswordPolicy;
use litellm_domain::identity::provider::ProviderKind;
use litellm_domain::ids::{IdentityProviderId, InvitationId};
use litellm_infra_http::UrlPolicy;
use litellm_infra_identity::{Argon2Hasher, HibpClient};
use litellm_infra_postgres::invitations::PgInvitationRepo;
use litellm_infra_postgres::tenancy::PgTenancyRepo;
use litellm_infra_redis::{KeySpace, RedisLimiter};
use litellm_infra_secrets::{KeyRing, KeyRingSubkeys};
use litellm_ports::identity::{DeliveryError, InvitationDelivery};
use litellm_ports::secrets::{KekId, KekState, RewrapPhase};
use litellm_util::secret::SecretValue;
use rand::RngCore;
use rand::rngs::OsRng;
use serde_json::{Value, json};
use ulid::Ulid;
use url::Url;

use super::{
    BASE_URL, Base, PASSWORD, Req, body_json, cookie_named, ctx, edge, header, set_cookies,
};
use crate::support::bounded;

#[derive(Clone, Default)]
pub(super) struct Recording {
    sent: Arc<Mutex<Vec<(String, SecretValue)>>>,
    failing: Arc<AtomicBool>,
}

impl Recording {
    pub(super) fn link_to(&self, email: &str) -> SecretValue {
        let wanted = email.to_lowercase();
        self.sent
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .rev()
            .find(|(to, _)| *to == wanted)
            .map(|(_, link)| link.clone())
            .unwrap()
    }
}

impl Recording {
    pub(super) fn is_empty(&self) -> bool {
        self.sent
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_empty()
    }

    /// While `fail` holds, every delivery is refused by the transport.
    pub(super) fn failing(&self, fail: bool) {
        self.failing.store(fail, Ordering::SeqCst);
    }
}

impl InvitationDelivery for Recording {
    async fn deliver(&self, email: &str, link: SecretValue) -> Result<(), DeliveryError> {
        if self.failing.load(Ordering::SeqCst) {
            return Err(DeliveryError::Failed("mail relay down".to_owned()));
        }
        self.sent
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((email.to_owned(), link));
        Ok(())
    }
}

fn subkeys() -> KeyRingSubkeys {
    let mut bytes = [0_u8; 32];
    OsRng.fill_bytes(&mut bytes);
    let id = KekId("kek-a".to_owned());
    let ring =
        KeyRing::from_material(id.clone(), SecretValue::new(STANDARD.encode(bytes))).unwrap();
    let state = KekState {
        active: id,
        target: None,
        phase: RewrapPhase::Idle,
    };
    KeyRingSubkeys::new(Arc::new(ring), &state)
}

struct Rig {
    base: Base,
    delivery: Recording,
    app: Router,
    onboarding: Arc<TestOnboarding>,
}

pub(super) type TestOnboarding = Onboarding<
    PgInvitationRepo,
    PgTenancyRepo,
    litellm_infra_postgres::logins::PgLoginRepo,
    Argon2Hasher,
    HibpClient,
    litellm_infra_redis::RedisSessionStore,
    SystemClock,
    litellm_infra_postgres::identity::PgIdentityRepo,
    UlidGen,
    KeyRingSubkeys,
    Recording,
>;

/// The invitation use cases over `base` and the delivery that records every link sent.
pub(super) fn build_onboarding(base: &Base) -> (Arc<TestOnboarding>, Recording) {
    build_onboarding_checking(base, HibpClient::new(&base.http))
}

/// [`build_onboarding`] whose breached-password lookups go to `breached`.
fn build_onboarding_checking(
    base: &Base,
    breached: HibpClient,
) -> (Arc<TestOnboarding>, Recording) {
    let delivery = Recording::default();
    let onboarding = Arc::new(Onboarding {
        invitations: PgInvitationRepo::new(&base.pools),
        delivery: delivery.clone(),
        tenancy: PgTenancyRepo::new(&base.pools),
        hasher: Argon2Hasher::new(),
        breached,
        sessions: Arc::clone(&base.sessions),
        subkeys: subkeys(),
        clock: SystemClock,
        ids: UlidGen,
        invite_throttle: Arc::new(AdminThrottle::new(
            Arc::new(RedisLimiter::new(
                base.client.clone(),
                KeySpace::new(base.redis.prefix()),
                std::time::Duration::from_secs(30),
            )),
            AdminThrottleConfig {
                invitation_per_min: 1_000,
                ..AdminThrottleConfig::default()
            },
        )),
        public_base_url: Url::parse(BASE_URL).unwrap(),
    });
    (onboarding, delivery)
}

impl Rig {
    async fn new(case: &str) -> Rig {
        let base = Base::new(case).await;
        let breached = HibpClient::new(&base.http);
        Rig::over(base, breached)
    }

    /// A rig whose breached-password lookups go to `stub`.
    async fn checking_breaches(case: &str, stub: &HibpStub) -> Rig {
        let base = Base::new(case).await;
        let loopback: IpNet = "127.0.0.0/8".parse().unwrap();
        let breached = HibpClient::with_endpoint(
            &base.http,
            format!("http://{}/range/", stub.addr),
            UrlPolicy::with_allowed(vec![loopback]),
        );
        Rig::over(base, breached)
    }

    fn over(base: Base, breached: HibpClient) -> Rig {
        let (onboarding, delivery) = build_onboarding_checking(&base, breached);
        let app = router(OnboardingState {
            onboarding: Arc::clone(&onboarding),
            throttle: Arc::new(base.gate()),
            edge: edge(&[], true, None),
        });
        Rig {
            base,
            delivery,
            app,
            onboarding,
        }
    }

    /// The link token the invited address received.
    async fn invite(&self, email: &str) -> String {
        self.invitation(email).await.1
    }

    /// The invitation created for `email` and the link token the address received.
    async fn invitation(&self, email: &str) -> (InvitationId, String) {
        let created = self
            .onboarding
            .invite(
                &self.base.root,
                InviteRequest {
                    org: self.base.org,
                    team: Some(self.base.team),
                    email: email.to_owned(),
                    role: Role::Member,
                },
            )
            .await
            .unwrap();
        let link = self.delivery.link_to(email);
        let token = Url::parse(link.expose())
            .unwrap()
            .query_pairs()
            .find(|(k, _)| k == "invite")
            .unwrap()
            .1
            .into_owned();
        (created.invitation, token)
    }

    /// The onboarding token `get_token` trades for the link token `link`.
    async fn onboarding_token(&self, link: &str) -> String {
        let got = Req::get(&token_query(link)).send(&self.app).await;
        assert_eq!(got.status(), StatusCode::OK);
        body_json(got).await["token"].as_str().unwrap().to_owned()
    }
}

/// A Have I Been Pwned range endpoint on loopback that lists the suffix of `BREACHED`.
struct HibpStub {
    addr: std::net::SocketAddr,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for HibpStub {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// A password every breach corpus holds, and the SHA-1 suffix the range endpoint lists for it.
const BREACHED: &str = "password";
const BREACHED_SUFFIX: &str = "1E4C9B93F3F0682250B6CF8331B7EE68FD8";

async fn hibp_stub() -> HibpStub {
    let body = format!("0018A45C4D1DEF81644B54AB7F969B88D65:2\r\n{BREACHED_SUFFIX}:3861493");
    let app = Router::new().fallback(move || {
        let body = body.clone();
        async move { (StatusCode::OK, body) }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    HibpStub { addr, task }
}

fn token_query(link: &str) -> String {
    format!(
        "/onboarding/get_token?{}",
        url::form_urlencoded::Serializer::new(String::new())
            .append_pair("invite_link", link)
            .finish()
    )
}

#[tokio::test]
async fn legacy_field_names_round_trip() {
    bounded(async {
        let rig = Rig::new("http_onboarding_legacy").await;
        let link = rig.invite("new@example.test").await;

        let got = Req::get(&token_query(&link)).send(&rig.app).await;
        assert_eq!(got.status(), StatusCode::OK);
        assert_eq!(header(&got, "cache-control").as_deref(), Some("no-store"));
        let body = body_json(got).await;
        let token = body["token"].as_str().unwrap().to_owned();
        assert!(body["login_url"].is_string());
        assert!(body["expires_at"].is_string());

        let claimed = Req::post("/onboarding/claim_token")
            .json(&json!({
                "invitation_link": token,
                "user_id": "ignored-legacy-field",
                "password": PASSWORD,
            }))
            .send(&rig.app)
            .await;
        assert_eq!(claimed.status(), StatusCode::OK);
        let session = cookie_named(&claimed, "__Host-litellm_session");
        assert!(session.has("HttpOnly") && session.has("Secure"));
        assert!(!cookie_named(&claimed, "litellm_csrf").has("HttpOnly"));
        assert!(
            rig.base
                .sessions
                .authenticate(&SecretValue::new(session.value), None, None, false, &ctx())
                .await
                .is_ok(),
            "the claim signs the new account in"
        );

        let again = Req::post("/onboarding/claim_token")
            .json(&json!({"invitation_link": token, "password": PASSWORD}))
            .send(&rig.app)
            .await;
        assert!(again.status().is_client_error());
        assert!(set_cookies(&again).is_empty());
    })
    .await;
}

#[tokio::test]
async fn bad_requests_get_fixed_error_codes() {
    bounded(async {
        let rig = Rig::new("http_onboarding_errors").await;
        let link = rig.invite("new@example.test").await;

        let no_link = Req::get("/onboarding/get_token").send(&rig.app).await;
        assert_eq!(no_link.status(), StatusCode::BAD_REQUEST);
        let unknown = Req::get(&token_query("not-a-link")).send(&rig.app).await;
        assert_eq!(unknown.status(), StatusCode::BAD_REQUEST);
        assert_eq!(body_json(unknown).await, json!({"code": "invalid_token"}));

        let token = body_json(Req::get(&token_query(&link)).send(&rig.app).await).await["token"]
            .as_str()
            .unwrap()
            .to_owned();
        let weak = Req::post("/onboarding/claim_token")
            .json(&json!({"invitation_link": token, "password": "short"}))
            .send(&rig.app)
            .await;
        assert_eq!(weak.status(), StatusCode::BAD_REQUEST);
        let body: Value = body_json(weak).await;
        assert_eq!(body["code"], "password_rejected");

        let form = Req::post("/onboarding/claim_token")
            .raw("application/x-www-form-urlencoded", b"password=x".to_vec())
            .send(&rig.app)
            .await;
        assert_eq!(form.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
        let forged = Req::post("/onboarding/claim_token")
            .json(&json!({"invitation_link": "forged", "password": PASSWORD}))
            .send(&rig.app)
            .await;
        assert_eq!(forged.status(), StatusCode::BAD_REQUEST);

        let still_valid = Req::post("/onboarding/claim_token")
            .json(&json!({"invitation_link": token, "password": PASSWORD}))
            .send(&rig.app)
            .await;
        assert_eq!(
            still_valid.status(),
            StatusCode::OK,
            "refused requests did not spend the token"
        );
    })
    .await;
}

#[tokio::test]
async fn a_source_presenting_bad_tokens_is_throttled() {
    bounded(async {
        let rig = Rig::new("http_onboarding_throttle").await;
        let link = rig.invite("new@example.test").await;

        for i in 0..10 {
            let bad = Req::get(&token_query(&format!("garbage-{i}")))
                .send(&rig.app)
                .await;
            assert!(
                matches!(
                    bad.status(),
                    StatusCode::BAD_REQUEST | StatusCode::TOO_MANY_REQUESTS
                ),
                "attempt {i}"
            );
        }
        let banned = Req::get(&token_query(&link)).send(&rig.app).await;
        assert_eq!(banned.status(), StatusCode::TOO_MANY_REQUESTS);
        assert!(header(&banned, "retry-after").is_some());
        let claim = Req::post("/onboarding/claim_token")
            .json(&json!({"invitation_link": "x", "password": PASSWORD}))
            .send(&rig.app)
            .await;
        assert_eq!(
            claim.status(),
            StatusCode::TOO_MANY_REQUESTS,
            "both routes share the source's count"
        );

        let elsewhere = Req::get(&token_query(&link))
            .from([203, 0, 113, 77])
            .send(&rig.app)
            .await;
        assert_eq!(elsewhere.status(), StatusCode::OK);
    })
    .await;
}

#[tokio::test]
async fn a_revoked_invitation_is_refused_as_invitation_revoked() {
    bounded(async {
        let rig = Rig::new("http_onboarding_revoked").await;
        let (invitation, link) = rig.invitation("gone@example.test").await;
        rig.onboarding
            .revoke(&rig.base.root, invitation)
            .await
            .unwrap();

        let refused = Req::get(&token_query(&link)).send(&rig.app).await;
        assert_eq!(refused.status(), StatusCode::GONE);
        assert_eq!(
            body_json(refused).await,
            json!({"code": "invitation_revoked"})
        );
    })
    .await;
}

#[tokio::test]
async fn an_invitation_past_its_expiry_is_refused_as_invitation_expired() {
    bounded(async {
        let rig = Rig::new("http_onboarding_expired").await;
        let (invitation, link) = rig.invitation("late@example.test").await;
        let soon = Timestamp::now() + SignedDuration::from_millis(1_500);
        rig.onboarding
            .update(&rig.base.root, invitation, soon, Role::Member)
            .await
            .unwrap();
        let past_expiry = std::time::Duration::from_millis(2_000);
        tokio::time::sleep(past_expiry).await; // scenario sleep: expiry on the system clock

        let refused = Req::get(&token_query(&link)).send(&rig.app).await;
        assert_eq!(refused.status(), StatusCode::GONE);
        assert_eq!(
            body_json(refused).await,
            json!({"code": "invitation_expired"})
        );
    })
    .await;
}

#[tokio::test]
async fn a_claimed_invitation_is_refused_as_already_accepted() {
    bounded(async {
        let rig = Rig::new("http_onboarding_accepted").await;
        let link = rig.invite("once@example.test").await;
        let token = rig.onboarding_token(&link).await;
        let claimed = Req::post("/onboarding/claim_token")
            .json(&json!({"invitation_link": token, "password": PASSWORD}))
            .send(&rig.app)
            .await;
        assert_eq!(claimed.status(), StatusCode::OK);

        let refused = Req::get(&token_query(&link)).send(&rig.app).await;
        assert_eq!(refused.status(), StatusCode::CONFLICT);
        assert_eq!(
            body_json(refused).await,
            json!({"code": "already_accepted"})
        );
    })
    .await;
}

#[tokio::test]
async fn a_claim_for_an_address_that_has_an_account_is_refused_as_account_exists() {
    bounded(async {
        let rig = Rig::new("http_onboarding_account_exists").await;
        rig.base
            .user_with_password("taken@example.test", PASSWORD)
            .await;
        let link = rig.invite("taken@example.test").await;
        let token = rig.onboarding_token(&link).await;

        let refused = Req::post("/onboarding/claim_token")
            .json(&json!({"invitation_link": token, "password": PASSWORD}))
            .send(&rig.app)
            .await;
        assert_eq!(refused.status(), StatusCode::CONFLICT);
        assert_eq!(body_json(refused).await, json!({"code": "account_exists"}));
    })
    .await;
}

#[tokio::test]
async fn an_organization_that_enforces_single_sign_on_is_refused_as_sso_required() {
    bounded(async {
        let rig = Rig::new("http_onboarding_sso_required").await;
        let link = rig.invite("sso@example.test").await;
        rig.base.set_sso_enforced(true).await;

        let refused = Req::get(&token_query(&link)).send(&rig.app).await;
        assert_eq!(refused.status(), StatusCode::FORBIDDEN);
        assert_eq!(body_json(refused).await, json!({"code": "sso_required"}));
    })
    .await;
}

#[tokio::test]
async fn an_invited_person_is_told_the_provider_of_the_organization_and_nobody_else_is() {
    bounded(async {
        let rig = Rig::new("http_onboarding_own_provider").await;
        let link = rig.invite("own@example.test").await;
        let token = rig.onboarding_token(&link).await;
        let own = IdentityProviderId::new(Ulid::new());
        let config = json!({
            "template": "generic", "issuer": "https://idp.example.test", "client_id": "cid",
            "scopes": ["openid", "email"], "email_trust": "verified_claim",
        });
        rig.base
            .provider(own, Some(rig.base.org), ProviderKind::Oidc, config)
            .await;
        rig.base.set_sso_enforced(true).await;

        let told = json!({"code": "sso_required", "details": {"provider": {
            "id": own.to_string(), "kind": "oidc", "name": format!("provider-{own}"),
        }}});
        let asked = Req::get(&token_query(&link)).send(&rig.app).await;
        assert_eq!(asked.status(), StatusCode::FORBIDDEN);
        assert_eq!(body_json(asked).await, told);
        let claimed = Req::post("/onboarding/claim_token")
            .json(&json!({"invitation_link": token, "password": PASSWORD}))
            .send(&rig.app)
            .await;
        assert_eq!(claimed.status(), StatusCode::FORBIDDEN);
        assert_eq!(body_json(claimed).await, told);

        let stranger = Req::get(&token_query("not-a-link")).send(&rig.app).await;
        assert_eq!(stranger.status(), StatusCode::BAD_REQUEST);
        assert_eq!(body_json(stranger).await, json!({"code": "invalid_token"}));
        let sign_in = super::auth_v1::app(&rig.base, edge(&[], true, None));
        let public = Req::get("/auth/v1/providers").send(&sign_in).await;
        assert_eq!(body_json(public).await, json!({"providers": []}));
    })
    .await;
}

#[tokio::test]
async fn a_breached_password_is_refused_as_password_breached() {
    bounded(async {
        let stub = hibp_stub().await;
        let rig = Rig::checking_breaches("http_onboarding_breached", &stub).await;
        rig.base
            .change_auth_settings(|s| {
                s.password_policy = PasswordPolicy {
                    min_len: 8,
                    hibp: true,
                    ..PasswordPolicy::default()
                }
            })
            .await;
        let link = rig.invite("breach@example.test").await;
        let token = rig.onboarding_token(&link).await;

        let refused = Req::post("/onboarding/claim_token")
            .json(&json!({"invitation_link": token, "password": BREACHED}))
            .send(&rig.app)
            .await;
        assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            body_json(refused).await,
            json!({"code": "password_breached"})
        );
    })
    .await;
}
