use jiff::{SignedDuration, Timestamp};
use litellm_domain::authz::{
    Role, RoleGrant, RoleScope, Target, may_manage_member, role_ceiling_allows,
};
use litellm_domain::ids::{OrgId, ProjectId, TeamId};
use litellm_domain::keys::{
    KEY_NAME_MAX_CHARS, KeyFacts, KeyFormatError, KeyHash, KeyNamePattern, KeyTimes, RefusalReason,
    RotationPolicy, hash_matches, lifecycle_due, parse_key, refusal_reason, render_key,
};
use litellm_domain::state::api_key::{ApiKeyEvent, ApiKeyState, BlockReason, BlockReasons};
use rstest::rstest;
use sha2::{Digest, Sha256};
use ulid::Ulid;

const PREFIX_BYTES: [u8; 12] = [0, 1, 2, 255, 3, 4, 248, 5, 6, 7, 250, 8];

/// 255 and 248 are rejected, 62 and 247 exercise `% 62`, then 10..=39 map to `A..Za..d`.
fn secret_bytes() -> Vec<u8> {
    let mut bytes = vec![255, 248, 62, 247];
    bytes.extend(10..=39);
    bytes
}

const EXPECTED_SECRET: &str = "0zABCDEFGHIJKLMNOPQRSTUVWXYZabcd";

#[test]
fn render_and_parse_round_trip() {
    let (token, prefix) = render_key(&PREFIX_BYTES, &secret_bytes()).unwrap();
    assert_eq!(token.expose(), format!("sk-01234567-{EXPECTED_SECRET}"));
    assert_eq!(prefix.to_string(), "01234567");
    let parsed = parse_key(token.expose()).unwrap();
    assert_eq!(parsed.prefix.as_bytes(), prefix.as_bytes());
    assert_eq!(parsed.prefix.as_bytes(), b"01234567");
    assert_eq!(
        parsed.hash.0.as_slice(),
        Sha256::digest(token.expose().as_bytes()).as_slice()
    );
}

#[test]
fn rendered_key_debug_hides_the_secret() {
    let (token, _) = render_key(&PREFIX_BYTES, &secret_bytes()).unwrap();
    assert!(!format!("{token:?}").contains(EXPECTED_SECRET));
}

#[rstest]
#[case::too_short("sk-abc")]
#[case::empty("")]
#[case::short_secret("sk-ABCDEFGH-0123456789012345678901234567890")]
#[case::long_secret("sk-ABCDEFGH-012345678901234567890123456789012")]
#[case::bad_prefix_char("sk-ABCDEFG!-01234567890123456789012345678901")]
#[case::bad_secret_char("sk-ABCDEFGH-0123456789012345678901234567890_")]
#[case::non_ascii_prefix("sk-ABCDEFGé-01234567890123456789012345678901")]
#[case::wrong_marker("sx-ABCDEFGH-01234567890123456789012345678901")]
#[case::underscore_separator("sk-ABCDEFGH_01234567890123456789012345678901")]
#[case::leading_space(" sk-ABCDEFGH-01234567890123456789012345678901")]
#[case::trailing_space("sk-ABCDEFGH-01234567890123456789012345678901 ")]
#[case::bearer("Bearer sk-ABCDEFGH-01234567890123456789012345678901")]
fn parse_rejects_wrong_shapes(#[case] token: &str) {
    assert_eq!(parse_key(token).unwrap_err(), KeyFormatError::WrongShape);
}

#[test]
fn parse_accepts_the_exact_shape() {
    let parsed = parse_key("sk-ABCDEFGH-01234567890123456789012345678901").unwrap();
    assert_eq!(parsed.prefix.to_string(), "ABCDEFGH");
}

#[test]
fn rejection_sampling_has_no_modulo_bias_inputs() {
    // 248..=255 never produce a character, so all-255 input yields nothing.
    assert_eq!(
        render_key(&[255; 64], &secret_bytes()).unwrap_err(),
        KeyFormatError::NotEnoughEntropy
    );
    assert_eq!(
        render_key(&PREFIX_BYTES, &[255; 64]).unwrap_err(),
        KeyFormatError::NotEnoughEntropy
    );
    let rejected: Vec<u8> = (248..=255).collect();
    assert_eq!(
        render_key(&rejected, &secret_bytes()).unwrap_err(),
        KeyFormatError::NotEnoughEntropy
    );
}

#[test]
fn render_with_too_few_bytes_asks_for_more() {
    assert_eq!(
        render_key(&PREFIX_BYTES[..4], &secret_bytes()).unwrap_err(),
        KeyFormatError::NotEnoughEntropy
    );
    assert_eq!(
        render_key(&PREFIX_BYTES, &secret_bytes()[..10]).unwrap_err(),
        KeyFormatError::NotEnoughEntropy
    );
}

#[test]
fn constant_time_match() {
    let a = KeyHash([7; 32]);
    let mut other = [7; 32];
    other[31] = 8;
    assert!(hash_matches(&a, &KeyHash([7; 32])));
    assert!(!hash_matches(&a, &KeyHash(other)));
}

fn now() -> Timestamp {
    "2026-11-01T00:00:00Z".parse().unwrap()
}
fn ago(secs: i64) -> Option<Timestamp> {
    now().checked_sub(SignedDuration::from_secs(secs)).ok()
}
fn blocked() -> ApiKeyState {
    ApiKeyState::Blocked(BlockReasons::single(BlockReason::Admin))
}
fn times() -> KeyTimes {
    KeyTimes {
        expires_at: None,
        grace_until: None,
        claim_expires_at: None,
        next_rotation_at: None,
    }
}

#[rstest]
#[case::rotating_grace_at_now(ApiKeyState::Rotating, KeyTimes { grace_until: ago(0), ..times() }, Some(ApiKeyEvent::GraceElapsed))]
#[case::rotating_grace_past(ApiKeyState::Rotating, KeyTimes { grace_until: ago(1), ..times() }, Some(ApiKeyEvent::GraceElapsed))]
#[case::rotating_in_grace(ApiKeyState::Rotating, KeyTimes { grace_until: ago(-1), ..times() }, None)]
#[case::rotating_without_grace(ApiKeyState::Rotating, times(), None)]
#[case::rotating_ignores_expires_at(ApiKeyState::Rotating, KeyTimes { expires_at: ago(5), grace_until: ago(-5), ..times() }, None)]
#[case::pending_claim_lapsed(ApiKeyState::PendingClaim, KeyTimes { claim_expires_at: ago(1), ..times() }, Some(ApiKeyEvent::ClaimExpired))]
#[case::pending_claim_at_now(ApiKeyState::PendingClaim, KeyTimes { claim_expires_at: ago(0), ..times() }, Some(ApiKeyEvent::ClaimExpired))]
#[case::pending_claim_open(ApiKeyState::PendingClaim, KeyTimes { claim_expires_at: ago(-1), ..times() }, None)]
#[case::pending_claim_ignores_expires_at(ApiKeyState::PendingClaim, KeyTimes { expires_at: ago(5), ..times() }, None)]
#[case::blocked_expired(blocked(), KeyTimes { expires_at: ago(1), ..times() }, Some(ApiKeyEvent::Expire))]
#[case::active_expired(ApiKeyState::Active, KeyTimes { expires_at: ago(0), ..times() }, Some(ApiKeyEvent::Expire))]
#[case::active_not_yet_expired(ApiKeyState::Active, KeyTimes { expires_at: ago(-1), ..times() }, None)]
#[case::active_no_expiry(ApiKeyState::Active, times(), None)]
#[case::active_rotation_due_is_not_a_transition(ApiKeyState::Active, KeyTimes { next_rotation_at: ago(5), ..times() }, None)]
#[case::expired_is_terminal(ApiKeyState::Expired, KeyTimes { expires_at: ago(5), ..times() }, None)]
#[case::revoked_is_terminal(ApiKeyState::Revoked, KeyTimes { expires_at: ago(5), ..times() }, None)]
fn lifecycle_due_priority(
    #[case] state: ApiKeyState,
    #[case] facts: KeyTimes,
    #[case] expected: Option<ApiKeyEvent>,
) {
    assert_eq!(lifecycle_due(&state, &facts, now()), expected);
}

#[test]
fn rotation_policy_defaults_follow_d27() {
    let policy = RotationPolicy::default();
    assert_eq!(policy.grace, SignedDuration::from_hours(24));
    assert_eq!(policy.claim_window, SignedDuration::from_hours(24 * 7));
}

fn u(n: u128) -> Ulid {
    Ulid::from_parts(1_793_491_200_000, n)
}
fn org(n: u128) -> RoleScope {
    RoleScope::Org(OrgId::new(u(n)))
}
fn team(n: u128) -> RoleScope {
    RoleScope::Team(TeamId::new(u(n)))
}
fn project(n: u128) -> RoleScope {
    RoleScope::Project(ProjectId::new(u(n)))
}
fn grant(role: Role, scope: RoleScope) -> RoleGrant {
    RoleGrant { role, scope }
}
const PLATFORM: RoleScope = RoleScope::Platform;

/// A DB-loaded target: `(org, team, project)` ids, `0` meaning unset.
fn at(o: u128, t: u128, p: u128) -> Target {
    let id = |n: u128| (n != 0).then(|| u(n));
    Target {
        org: id(o).map(OrgId::new),
        team: id(t).map(TeamId::new),
        project: id(p).map(ProjectId::new),
        ..Target::default()
    }
}

#[rstest]
#[case::team_admin_grants_member(Role::TeamAdmin, team(1), Role::Member, at(9, 1, 0), true)]
#[case::team_admin_grants_same_rank(Role::TeamAdmin, team(1), Role::TeamAdmin, at(9, 1, 0), true)]
#[case::team_admin_cannot_grant_org_admin(
    Role::TeamAdmin,
    team(1),
    Role::OrgAdmin,
    at(9, 0, 0),
    false
)]
#[case::team_admin_other_team(Role::TeamAdmin, team(1), Role::TeamAdmin, at(9, 2, 0), false)]
#[case::team_admin_other_team_member(Role::TeamAdmin, team(1), Role::Member, at(9, 2, 0), false)]
#[case::platform_admin_cannot_grant_team_role_globally(
    Role::PlatformAdmin,
    PLATFORM,
    Role::Member,
    at(0, 0, 0),
    false
)]
#[case::team_admin_cannot_grant_platform(
    Role::TeamAdmin,
    team(1),
    Role::PlatformAdmin,
    at(0, 0, 0),
    false
)]
#[case::org_admin_grants_team_admin(Role::OrgAdmin, org(9), Role::TeamAdmin, at(9, 1, 0), true)]
#[case::org_admin_other_orgs_team(Role::OrgAdmin, org(9), Role::TeamAdmin, at(8, 1, 0), false)]
#[case::org_admin_grants_org_admin(Role::OrgAdmin, org(9), Role::OrgAdmin, at(9, 0, 0), true)]
#[case::org_admin_other_org(Role::OrgAdmin, org(9), Role::OrgAdmin, at(8, 0, 0), false)]
#[case::org_admin_cannot_grant_platform_viewer(
    Role::OrgAdmin,
    org(9),
    Role::PlatformViewer,
    at(0, 0, 0),
    false
)]
#[case::org_admin_cannot_grant_billing_admin(
    Role::OrgAdmin,
    org(9),
    Role::BillingAdmin,
    at(0, 0, 0),
    false
)]
#[case::org_admin_cannot_grant_platform_admin(
    Role::OrgAdmin,
    org(9),
    Role::PlatformAdmin,
    at(0, 0, 0),
    false
)]
#[case::platform_admin_grants_billing_admin(
    Role::PlatformAdmin,
    PLATFORM,
    Role::BillingAdmin,
    at(0, 0, 0),
    true
)]
#[case::platform_admin_grants_platform_viewer(
    Role::PlatformAdmin,
    PLATFORM,
    Role::PlatformViewer,
    at(0, 0, 0),
    true
)]
#[case::platform_admin_grants_platform_admin(
    Role::PlatformAdmin,
    PLATFORM,
    Role::PlatformAdmin,
    at(0, 0, 0),
    true
)]
#[case::platform_admin_grants_org_admin(
    Role::PlatformAdmin,
    PLATFORM,
    Role::OrgAdmin,
    at(9, 0, 0),
    true
)]
#[case::platform_admin_grants_team_viewer(
    Role::PlatformAdmin,
    PLATFORM,
    Role::Viewer,
    at(9, 1, 0),
    true
)]
#[case::platform_admin_grants_project_admin(
    Role::PlatformAdmin,
    PLATFORM,
    Role::ProjectAdmin,
    at(9, 1, 5),
    true
)]
#[case::project_admin_cannot_grant_team_admin(
    Role::ProjectAdmin,
    project(5),
    Role::TeamAdmin,
    at(9, 1, 0),
    false
)]
#[case::project_admin_grants_project_admin(
    Role::ProjectAdmin,
    project(5),
    Role::ProjectAdmin,
    at(9, 1, 5),
    true
)]
#[case::project_admin_other_project(
    Role::ProjectAdmin,
    project(5),
    Role::ProjectAdmin,
    at(9, 1, 6),
    false
)]
#[case::member_cannot_grant_project_admin(
    Role::Member,
    team(1),
    Role::ProjectAdmin,
    at(9, 1, 5),
    false
)]
#[case::member_grants_member(Role::Member, team(1), Role::Member, at(9, 1, 0), true)]
#[case::viewer_cannot_grant_member(Role::Viewer, team(1), Role::Member, at(9, 1, 0), false)]
#[case::platform_viewer_grants_nothing(
    Role::PlatformViewer,
    PLATFORM,
    Role::Viewer,
    at(9, 1, 0),
    false
)]
#[case::billing_admin_grants_nothing(
    Role::BillingAdmin,
    PLATFORM,
    Role::Viewer,
    at(9, 1, 0),
    false
)]
#[case::platform_admin_cannot_grant_org_admin_at_team(
    Role::PlatformAdmin,
    PLATFORM,
    Role::OrgAdmin,
    at(9, 1, 0),
    false
)]
#[case::platform_admin_cannot_grant_platform_admin_at_org(
    Role::PlatformAdmin,
    PLATFORM,
    Role::PlatformAdmin,
    at(9, 0, 0),
    false
)]
#[case::platform_admin_cannot_grant_member_at_org(
    Role::PlatformAdmin,
    PLATFORM,
    Role::Member,
    at(9, 0, 0),
    false
)]
#[case::platform_admin_cannot_grant_team_admin_at_org(
    Role::PlatformAdmin,
    PLATFORM,
    Role::TeamAdmin,
    at(9, 0, 0),
    false
)]
#[case::platform_admin_cannot_grant_viewer_at_project(
    Role::PlatformAdmin,
    PLATFORM,
    Role::Viewer,
    at(9, 1, 5),
    false
)]
#[case::platform_admin_cannot_grant_billing_admin_at_org(
    Role::PlatformAdmin,
    PLATFORM,
    Role::BillingAdmin,
    at(9, 0, 0),
    false
)]
#[case::malformed_org_admin_at_team_scope(
    Role::OrgAdmin,
    team(1),
    Role::TeamAdmin,
    at(9, 1, 0),
    false
)]
#[case::malformed_platform_admin_at_org_scope(
    Role::PlatformAdmin,
    org(9),
    Role::OrgAdmin,
    at(9, 0, 0),
    false
)]
#[case::malformed_viewer_at_platform_scope(
    Role::Viewer,
    PLATFORM,
    Role::Viewer,
    at(9, 1, 0),
    false
)]
fn role_ceiling(
    #[case] actor_role: Role,
    #[case] actor_scope: RoleScope,
    #[case] granted: Role,
    #[case] target: Target,
    #[case] expected: bool,
) {
    let actor = [grant(actor_role, actor_scope)];
    assert_eq!(role_ceiling_allows(&actor, granted, &target), expected);
}

#[test]
fn role_ceiling_uses_the_best_applicable_grant() {
    let actor = [
        grant(Role::Viewer, team(1)),
        grant(Role::OrgAdmin, org(9)),
        grant(Role::TeamAdmin, team(2)),
    ];
    assert!(role_ceiling_allows(&actor, Role::TeamAdmin, &at(9, 3, 0)));
    assert!(!role_ceiling_allows(&actor, Role::TeamAdmin, &at(8, 3, 0)));
    assert!(!role_ceiling_allows(&[], Role::Viewer, &at(9, 3, 0)));
}

#[test]
fn role_names_round_trip() {
    for role in [
        Role::PlatformAdmin,
        Role::PlatformViewer,
        Role::OrgAdmin,
        Role::TeamAdmin,
        Role::ProjectAdmin,
        Role::Member,
        Role::Viewer,
        Role::BillingAdmin,
    ] {
        assert_eq!(role.name().parse::<Role>().unwrap(), role);
    }
    assert_eq!(Role::BillingAdmin.name(), "billing_admin");
    assert!("root".parse::<Role>().is_err());
}

#[test]
fn may_manage_member_requires_outranking_every_role_reaching_the_target() {
    let org_admin = [grant(Role::OrgAdmin, org(9))];
    let team_admin = [grant(Role::TeamAdmin, team(1))];
    let platform_admin = [grant(Role::PlatformAdmin, PLATFORM)];
    let at_team = at(9, 1, 0);

    // A platform role always reaches: only a platform admin may touch its holder.
    let platform_member = [grant(Role::PlatformAdmin, PLATFORM)];
    assert!(!may_manage_member(&org_admin, &platform_member, &at_team));
    assert!(may_manage_member(
        &platform_admin,
        &platform_member,
        &at_team
    ));
    let viewer_member = [grant(Role::PlatformViewer, PLATFORM)];
    assert!(!may_manage_member(&org_admin, &viewer_member, &at_team));

    // The org's admin is above a team admin, not above another org admin.
    let org_member = [grant(Role::OrgAdmin, org(9))];
    assert!(!may_manage_member(&team_admin, &org_member, &at_team));
    assert!(may_manage_member(&org_admin, &org_member, &at_team));

    // Roles that do not reach the target are irrelevant.
    let elsewhere = [
        grant(Role::OrgAdmin, org(8)),
        grant(Role::TeamAdmin, team(2)),
        grant(Role::ProjectAdmin, project(5)),
    ];
    assert!(may_manage_member(&team_admin, &elsewhere, &at_team));
    assert!(may_manage_member(&team_admin, &[], &at_team));

    // Team and project roles at the target are judged at their own level.
    let team_member = [grant(Role::TeamAdmin, team(1))];
    assert!(may_manage_member(&team_admin, &team_member, &at_team));
    assert!(!may_manage_member(
        &[grant(Role::Member, team(1))],
        &team_member,
        &at_team
    ));
    let project_member = [grant(Role::ProjectAdmin, project(5))];
    assert!(may_manage_member(&org_admin, &project_member, &at(9, 1, 5)));
    assert!(!may_manage_member(
        &[grant(Role::ProjectAdmin, project(6))],
        &project_member,
        &at(9, 1, 5)
    ));
}

#[test]
fn key_name_pattern_matches_the_whole_name_within_255_characters() {
    let pattern = KeyNamePattern::compile("team-[a-z]+").unwrap();
    assert_eq!(pattern.source(), "team-[a-z]+");
    assert!(pattern.admits("team-ci"));
    for partial in ["xteam-ci", "team-ciX", "team-", ""] {
        assert!(!pattern.admits(partial), "`{partial}` is not a whole match");
    }
    let longest = format!("team-{}", "a".repeat(KEY_NAME_MAX_CHARS - 5));
    assert!(pattern.admits(&longest));
    assert!(
        !pattern.admits(&format!("{longest}a")),
        "256 characters are too many"
    );
    let alternation = KeyNamePattern::compile("a|b").unwrap();
    assert!(
        !alternation.admits("ab"),
        "anchoring covers every alternative"
    );
}

#[test]
fn key_name_pattern_that_does_not_compile_is_an_error() {
    for bad in ["(", "[a-", "(?=a)a", r"(a)\1"] {
        let error = KeyNamePattern::compile(bad).unwrap_err().to_string();
        assert!(
            error.starts_with("regex parse error"),
            "`{bad}` must not compile: {error}"
        );
    }
}

#[rstest]
#[case::active_past_rotation(ApiKeyState::Active, ago(1), true)]
#[case::active_at_rotation(ApiKeyState::Active, ago(0), true)]
#[case::active_before_rotation(ApiKeyState::Active, ago(-1), false)]
#[case::active_without_rotation(ApiKeyState::Active, None, false)]
#[case::rotating_never_spawns(ApiKeyState::Rotating, ago(1), false)]
#[case::pending_claim_never_spawns(ApiKeyState::PendingClaim, ago(1), false)]
#[case::blocked_never_spawns(blocked(), ago(1), false)]
#[case::expired_never_spawns(ApiKeyState::Expired, ago(1), false)]
fn rotation_is_due_only_for_an_active_key_past_its_rotation_time(
    #[case] state: ApiKeyState,
    #[case] next_rotation_at: Option<Timestamp>,
    #[case] expected: bool,
) {
    use litellm_domain::keys::rotation_due;
    let facts = KeyTimes {
        next_rotation_at,
        ..times()
    };
    assert_eq!(rotation_due(&state, &facts, now()), expected);
}

fn facts(state: ApiKeyState) -> KeyFacts {
    KeyFacts {
        state,
        deleted_at: None,
        expires_at: None,
        grace_until: None,
    }
}

/// One row of the table per case, then the order between rows and the instants on either side of
/// the request.
#[rstest]
#[case::no_key_has_the_prefix(vec![], RefusalReason::Unknown, "unknown")]
#[case::two_keys_share_it(vec![facts(ApiKeyState::Active), facts(ApiKeyState::Revoked)], RefusalReason::Ambiguous, "ambiguous")]
#[case::deleted(vec![KeyFacts { deleted_at: ago(0), ..facts(ApiKeyState::Revoked) }], RefusalReason::Deleted, "deleted")]
#[case::expired(vec![KeyFacts { expires_at: ago(0), ..facts(ApiKeyState::Active) }], RefusalReason::Expired, "expired")]
#[case::rotated(vec![KeyFacts { grace_until: ago(0), ..facts(ApiKeyState::Expired) }], RefusalReason::Rotated, "rotated")]
#[case::revoked(vec![facts(ApiKeyState::Revoked)], RefusalReason::Revoked, "revoked")]
#[case::blocked(vec![facts(blocked())], RefusalReason::Blocked, "blocked")]
#[case::other(vec![facts(ApiKeyState::Active)], RefusalReason::Other, "other")]
#[case::expired_before_it_was_revoked(vec![KeyFacts { expires_at: ago(5), ..facts(ApiKeyState::Revoked) }], RefusalReason::Expired, "expired")]
#[case::deleted_and_expired(vec![KeyFacts { deleted_at: ago(1), expires_at: ago(5), ..facts(ApiKeyState::Expired) }], RefusalReason::Deleted, "deleted")]
#[case::deleted_after_the_request(vec![KeyFacts { deleted_at: ago(-1), ..facts(ApiKeyState::Revoked) }], RefusalReason::Revoked, "revoked")]
#[case::expires_after_the_request(vec![KeyFacts { expires_at: ago(-1), ..facts(ApiKeyState::Active) }], RefusalReason::Other, "other")]
#[case::still_in_grace(vec![KeyFacts { grace_until: ago(-1), ..facts(ApiKeyState::Rotating) }], RefusalReason::Other, "other")]
fn refusal_reason_follows_the_order_of_the_table(
    #[case] found: Vec<KeyFacts>,
    #[case] reason: RefusalReason,
    #[case] name: &str,
) {
    assert_eq!(refusal_reason(&found, now()), reason);
    assert_eq!(reason.name(), name);
}
