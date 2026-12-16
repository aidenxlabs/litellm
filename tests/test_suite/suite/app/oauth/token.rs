//! `POST /token` for a proxy API grant (design §8.10.12, ruling 262): a native client that names the
//! gateway's own base URL as its `resource` gets an `oauth_session` key of its user and team in
//! place of an access token, one live key per grant family, and every key dies with the family.

use std::sync::Arc;
use std::time::Duration;

use litellm_app::OsSecretRng;
use litellm_app::admin::keys::CLI_LOGIN_DEFAULT_TTL;
use litellm_app::oauth::OAuthErrorKind;
use litellm_app::oauth::authorize::{
    AuthorizeFailure, AuthorizeService, AuthorizeStep, TeamChoice,
};
use litellm_app::oauth::grants::{GrantService, GrantSessionKeys, IssuedTokens};
use litellm_app::oauth::registration::RegistrationService;
use litellm_app::oauth::token::{CodeExchange, TokenService};
use litellm_domain::ids::{ApiKeyId, McpServerId, OAuthGrantId, OrgId, TeamId, UserId};
use litellm_domain::keys::parse_key;
use litellm_domain::mcp::session::RouteScope;
use litellm_domain::oauth::client::RegistrationRequest;
use litellm_domain::oauth::grant::GrantKind;
use litellm_domain::oauth::pkce::challenge_s256;
use litellm_infra_identity::{GatewayTokenSigner, GatewayTokenVerifier};
use litellm_infra_postgres::ids::{from_uuid, to_uuid};
use litellm_infra_postgres::keys::PgKeyRepo;
use litellm_infra_postgres::oauth::{PgGrants, PgOAuthClients};
use litellm_infra_postgres::tenancy::PgTenancyRepo;
use litellm_util::secret::SecretValue;
use ulid::Ulid;
use url::Url;
use uuid::Uuid;

use super::flows::request;
use super::refresh::{Env, env};
use super::support::{
    BASE, Ids, MemFlows, NoFetch, REDIRECT, Resources, Teams, TestClock, Upstream, rig, shared_keys,
};
use crate::support::bounded;

const VERIFIER: &str = "proxy-api-verifier-0123456789-abcdefghijklmnopqrstuv";
/// The test clock's start (`TestClock::new`).
const START: i64 = 1_800_000_000;

type Registration = RegistrationService<PgOAuthClients, MemFlows>;

/// The authorization server over PostgreSQL grants and keys, with a member of one team.
struct ProxyApi {
    authorize: AuthorizeService<Registration, MemFlows, Teams, Upstream, Resources>,
    tokens: TokenService<Registration, MemFlows, PgGrants>,
    grants: Arc<GrantService<PgGrants>>,
    clock: TestClock,
    client: String,
    user: UserId,
    team: TeamId,
}

async fn member(e: &Env, org: OrgId, team: TeamId, user: UserId) {
    sqlx::query!(
        "INSERT INTO memberships (id, user_id, org_id, team_id, role) VALUES ($1, $2, $3, $4, 'member')",
        to_uuid(Ulid::new()),
        to_uuid(user.ulid()),
        to_uuid(org.ulid()),
        to_uuid(team.ulid())
    )
    .execute(&e.pool)
    .await
    .unwrap();
}

/// `max_duration` is the platform key lifetime cap (`[keys] max_duration`).
async fn proxy_api(e: &Env, max_duration: Option<Duration>) -> ProxyApi {
    let base = rig();
    let clock = TestClock::new();
    let flows = MemFlows::default();
    let org = e.org("acme").await;
    let (user, team) = (e.user().await, e.team(org, "core").await);
    member(e, org, team, user).await;
    let registration = Arc::new(RegistrationService::new(
        PgOAuthClients::new(&e.pools),
        flows.clone(),
        Arc::new(NoFetch),
        Arc::new(Ids),
        Arc::clone(&base.cfg),
    ));
    let client = registration
        .register(RegistrationRequest {
            redirect_uris: vec![REDIRECT.to_owned()],
            client_name: Some("lite login".to_owned()),
            software_id: None,
        })
        .await
        .unwrap()
        .client_id
        .to_string();
    let signer = GatewayTokenSigner::new(
        Arc::clone(&base.keys),
        base.cfg.issuer(),
        Arc::new(clock.clone()),
        Arc::new(OsSecretRng),
    );
    let verifier = GatewayTokenVerifier::new(Arc::clone(&base.keys), base.cfg.issuer());
    let grants = Arc::new(
        GrantService::new(
            PgGrants::new(&e.pools),
            Arc::new(signer),
            Arc::new(verifier),
            Arc::new(clock.clone()),
            Arc::new(OsSecretRng),
            Arc::new(Ids),
        )
        .with_session_keys(Arc::new(
            GrantSessionKeys::new(
                PgKeyRepo::new(&e.pools),
                PgTenancyRepo::new(&e.pools),
                OsSecretRng,
                Arc::new(Ids),
                Arc::new(clock.clone()),
                CLI_LOGIN_DEFAULT_TTL,
            )
            .with_max_duration(max_duration),
        )),
    );
    let authorize = AuthorizeService::new(
        Arc::clone(&registration),
        flows.clone(),
        Teams(vec![TeamChoice {
            id: team,
            name: "core".to_owned(),
        }]),
        Upstream::default(),
        Resources,
        shared_keys(),
        Arc::new(OsSecretRng),
        Arc::new(clock.clone()),
        Arc::clone(&base.cfg),
    );
    let tokens = TokenService::new(
        registration,
        flows,
        Arc::clone(&grants),
        shared_keys(),
        Arc::new(clock.clone()),
    );
    ProxyApi {
        authorize,
        tokens,
        grants,
        clock,
        client,
        user,
        team,
    }
}

/// Authorizes the proxy API (`resource` = the gateway's base URL) and redeems the code.
async fn redeem(p: &ProxyApi) -> IssuedTokens {
    let mut req = request(&p.client);
    req.resource = Some(BASE.to_owned());
    req.scope = None;
    req.code_challenge = Some(challenge_s256(VERIFIER));
    let AuthorizeStep::Flow { handle } = p.authorize.start(req, Some(p.user)).await.unwrap() else {
        panic!("a logged in user gets a flow");
    };
    let to = p.authorize.complete(&handle, p.user, None).await.unwrap();
    let code = Url::parse(&to)
        .unwrap()
        .query_pairs()
        .find(|(k, _)| k == "code")
        .unwrap()
        .1
        .into_owned();
    let verifier = SecretValue::new(VERIFIER);
    p.tokens
        .authorization_code(CodeExchange {
            client_id: &p.client,
            code: &SecretValue::new(code),
            redirect_uri: Some(REDIRECT),
            code_verifier: Some(&verifier),
        })
        .await
        .unwrap()
}

#[derive(Debug)]
struct KeyRow {
    id: Uuid,
    kind: String,
    state: String,
    owner: Option<Uuid>,
    team: Uuid,
    scopes: Vec<String>,
    hash: Option<Vec<u8>>,
    expires_s: i64,
}

/// The keys of a grant family, in issue order.
async fn keys_of(e: &Env, grant: OAuthGrantId) -> Vec<KeyRow> {
    sqlx::query!(
        r#"SELECT id, kind, state, owner_user_id, team_id, scopes, key_hash,
                      (extract(epoch from expires_at))::bigint AS "expires_s!"
                 FROM api_keys WHERE oauth_grant_id = $1 ORDER BY issued_at"#,
        to_uuid(grant.ulid())
    )
    .fetch_all(&e.pool)
    .await
    .unwrap()
    .into_iter()
    .map(|r| KeyRow {
        id: r.id,
        kind: r.kind,
        state: r.state,
        owner: r.owner_user_id,
        team: r.team_id,
        scopes: r.scopes,
        hash: r.key_hash,
        expires_s: r.expires_s,
    })
    .collect()
}

/// The `key_lifecycle` revocation events of `key`, which the key caches act on.
async fn revocations(e: &Env, key: Uuid) -> i64 {
    let key = ApiKeyId::new(from_uuid(key));
    sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM event_outbox
                WHERE kind = 'key_lifecycle' AND metadata->>'key_id' = $1 AND metadata->>'event' = 'revoke'"#,
        key.to_string()
    )
    .fetch_one(&e.pool)
    .await
    .unwrap()
}

fn hash_of(token: &SecretValue) -> Vec<u8> {
    parse_key(token.expose()).unwrap().hash.0.to_vec()
}

#[tokio::test]
async fn proxy_api_resource_issues_oauth_session_key_that_dies_with_the_grant() {
    bounded(async {
        let e = env("oauth_proxy_api_session_key").await;
        let p = proxy_api(&e, None).await;
        let issued = redeem(&p).await;
        assert_eq!(issued.scope, "litellm:llm");
        assert_eq!(issued.expires_in, CLI_LOGIN_DEFAULT_TTL);
        let first = keys_of(&e, issued.grant).await;
        assert_eq!(first.len(), 1, "the grant holds exactly the key it issued");
        let key = &first[0];
        assert_eq!(key.kind, "oauth_session");
        assert_eq!(key.state, "active");
        assert_eq!(key.owner, Some(to_uuid(p.user.ulid())));
        assert_eq!(key.team, to_uuid(p.team.ulid()));
        assert_eq!(key.scopes, vec!["inference".to_owned()]);
        assert_eq!(
            key.hash.as_deref(),
            Some(hash_of(&issued.access_token).as_slice()),
            "the access token is the key itself, not a signed token"
        );
        assert_eq!(
            key.expires_s,
            START + i64::try_from(CLI_LOGIN_DEFAULT_TTL.as_secs()).unwrap()
        );

        // A refresh rotates the family and replaces its key: the earlier one is revoked with an
        // event the key caches act on.
        p.clock.advance(Duration::from_secs(60));
        let refreshed = p
            .tokens
            .refresh_token(&p.client, &issued.refresh_token)
            .await
            .unwrap();
        assert_eq!(refreshed.grant, issued.grant);
        let second = keys_of(&e, issued.grant).await;
        assert_eq!(second.len(), 2);
        assert_eq!(
            (second[0].id, second[0].state.as_str()),
            (key.id, "revoked")
        );
        assert_eq!(second[1].state, "active");
        assert_eq!(
            second[1].hash.as_deref(),
            Some(hash_of(&refreshed.access_token).as_slice())
        );
        assert_eq!(revocations(&e, key.id).await, 1);

        // Revoking the family revokes its live key in the same transaction.
        p.grants
            .revoke_token(&refreshed.refresh_token)
            .await
            .unwrap();
        assert!(!p.grants.is_active(issued.grant).await.unwrap());
        let last = keys_of(&e, issued.grant).await;
        assert!(last.iter().all(|key| key.state == "revoked"), "{last:?}");
        assert_eq!(revocations(&e, second[1].id).await, 1);
        // A revoked family issues no key again.
        assert_eq!(
            p.tokens
                .refresh_token(&p.client, &refreshed.refresh_token)
                .await
                .unwrap_err()
                .kind,
            OAuthErrorKind::InvalidGrant
        );
        assert_eq!(keys_of(&e, issued.grant).await.len(), 2);
        e.close().await;
    })
    .await;
}

/// Ruling 262: the proxy API key is a member's key whose lifetime the gateway sets, so it lives the
/// shorter of `[keys] cli_login_ttl` and the key lifetime cap (`[keys] max_duration`, the team's
/// `member_key_max_duration`) instead of being refused.
#[tokio::test]
async fn proxy_api_session_key_lives_no_longer_than_the_key_lifetime_cap() {
    bounded(async {
        let e = env("oauth_proxy_api_lifetime_cap").await;
        let p = proxy_api(&e, Some(Duration::from_secs(10 * 86_400))).await;
        let platform = redeem(&p).await;
        assert_eq!(platform.expires_in, Duration::from_secs(10 * 86_400));
        sqlx::query!(
            "UPDATE teams SET member_key_max_duration = $2 WHERE id = $1",
            to_uuid(p.team.ulid()),
            1_800_i64
        )
        .execute(&e.pool)
        .await
        .unwrap();
        let team = redeem(&p).await;
        assert_eq!(team.expires_in, Duration::from_secs(1_800));
        let keys = keys_of(&e, team.grant).await;
        assert_eq!(keys.len(), 1);
        assert_eq!(keys[0].expires_s, START + 1_800);
        e.close().await;
    })
    .await;
}

#[tokio::test]
async fn revoking_every_grant_of_a_user_revokes_its_oauth_session_keys() {
    bounded(async {
        let e = env("oauth_proxy_api_logout").await;
        let p = proxy_api(&e, None).await;
        let issued = redeem(&p).await;
        assert_eq!(p.grants.revoke_for_user(p.user).await.unwrap(), 1);
        let keys = keys_of(&e, issued.grant).await;
        assert_eq!(keys.len(), 1);
        assert_eq!(keys[0].state, "revoked");
        assert_eq!(revocations(&e, keys[0].id).await, 1);
        e.close().await;
    })
    .await;
}

fn error_of(failure: AuthorizeFailure) -> String {
    let AuthorizeFailure::Redirect(to) = failure else {
        panic!("a trusted client's error goes back to its redirect: {failure:?}");
    };
    Url::parse(&to)
        .unwrap()
        .query_pairs()
        .find(|(k, _)| k == "error")
        .unwrap()
        .1
        .into_owned()
}

#[tokio::test]
async fn proxy_api_resource_needs_a_loopback_redirect_and_only_the_llm_scope() {
    let rig = rig();
    let hosted = "https://app.trusted.example.test/cb";
    let client = rig
        .registration
        .register(RegistrationRequest {
            redirect_uris: vec![REDIRECT.to_owned(), hosted.to_owned()],
            client_name: None,
            software_id: None,
        })
        .await
        .unwrap()
        .client_id
        .to_string();
    let user = UserId::new(Ulid::new());
    let proxy_api = |redirect: &str, scope: Option<&str>, route: RouteScope| {
        let mut req = request(&client);
        req.redirect_uri = Some(redirect.to_owned());
        req.resource = Some(format!("{BASE}/"));
        req.scope = scope.map(str::to_owned);
        req.route = route;
        req.code_challenge = Some(challenge_s256(VERIFIER));
        req
    };
    let hosted_req = proxy_api(hosted, None, RouteScope::Aggregate);
    let failure = rig
        .authorize
        .start(hosted_req, Some(user))
        .await
        .err()
        .unwrap();
    assert_eq!(error_of(failure), "invalid_request");
    for scope in ["mcp", "litellm:llm mcp", "admin:read"] {
        let req = proxy_api(REDIRECT, Some(scope), RouteScope::Aggregate);
        let failure = rig.authorize.start(req, Some(user)).await.err().unwrap();
        assert_eq!(error_of(failure), "invalid_scope", "{scope}");
    }
    let on_server = proxy_api(REDIRECT, None, RouteScope::Server("files".to_owned()));
    let failure = rig
        .authorize
        .start(on_server, Some(user))
        .await
        .err()
        .unwrap();
    assert_eq!(error_of(failure), "invalid_target");

    // The flow has no servers to connect, even when the user has some to authorize.
    rig.upstream
        .needs
        .lock()
        .unwrap()
        .push(McpServerId::new(Ulid::new()));
    let req = proxy_api(REDIRECT, Some("litellm:llm"), RouteScope::Aggregate);
    let AuthorizeStep::Flow { handle } = rig.authorize.start(req, Some(user)).await.unwrap() else {
        panic!("a logged in user gets a flow");
    };
    let page = rig.authorize.flow_page(&handle, user).await.unwrap();
    assert!(page.servers.is_empty());
    assert_eq!(page.scopes, vec!["litellm:llm".to_owned()]);
    let server = rig.upstream.needs.lock().unwrap()[0];
    assert_eq!(
        rig.authorize
            .connect(&handle, user, server)
            .await
            .unwrap_err()
            .kind,
        OAuthErrorKind::AccessDenied
    );

    // Without a key issuer the grant gets no credential at all, never a signed token, and the
    // family nobody holds a refresh token of does not stay standing.
    let to = rig.authorize.complete(&handle, user, None).await.unwrap();
    let code = Url::parse(&to)
        .unwrap()
        .query_pairs()
        .find(|(k, _)| k == "code")
        .unwrap()
        .1
        .into_owned();
    let tokens = TokenService::new(
        Arc::clone(&rig.registration),
        rig.flows.clone(),
        Arc::clone(&rig.grants),
        shared_keys(),
        Arc::new(rig.clock.clone()),
    );
    let verifier = SecretValue::new(VERIFIER);
    let error = tokens
        .authorization_code(CodeExchange {
            client_id: &client,
            code: &SecretValue::new(code),
            redirect_uri: Some(REDIRECT),
            code_verifier: Some(&verifier),
        })
        .await
        .unwrap_err();
    assert_eq!(error.kind, OAuthErrorKind::ServerError);
    let families = rig.grants_repo.families();
    assert_eq!(families.len(), 1);
    assert_eq!(families[0].kind, GrantKind::ProxyApi);
    assert!(
        families[0].row.revoked,
        "the failed issue revoked its family"
    );
}
