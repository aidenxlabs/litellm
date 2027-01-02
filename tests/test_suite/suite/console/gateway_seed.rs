//! A real gateway process with the principals the console's frontend suites sign in as.

use std::collections::BTreeMap;
use std::time::Duration;

use litellm_app::UlidGen;
use litellm_app::admin::tenancy::Tenancy;
use litellm_domain::authz::{Caller, Role, RoleGrant, RoleScope, Subject};
use litellm_domain::ids::{EventId, OrgId, TeamId, UserId};
use litellm_infra_identity::Argon2Hasher;
use litellm_infra_postgres::ids::{from_uuid, to_uuid};
use litellm_infra_postgres::logins::PgLoginRepo;
use litellm_infra_postgres::pools::{PgPools, PoolsConfig};
use litellm_infra_postgres::tenancy::PgTenancyRepo;
use litellm_ports::identity::{LoginRepo, PasswordHasher};
use litellm_ports::tenancy::{
    Actor, AuditActorKind, AuditEntry, NewMembership, NewOrg, NewTeam, NewUser,
};
use litellm_test_suite::pg::test_pool_sizes;
use litellm_test_suite::server::ServerProcess;
use litellm_util::secret::SecretValue;
use serde_json::{Value, json};
use ulid::Ulid;

use crate::server::Fixture;
use crate::server::p6_wiring::{ADMIN_EMAIL, MASTER, http};

pub(crate) const ADMIN_PASSWORD: &str = "initial-admin-password";
const USER_PASSWORD: &str = "console-test-password-1";

pub(crate) fn audit() -> AuditEntry {
    AuditEntry {
        id: EventId::new(Ulid::new()),
        actor_kind: AuditActorKind::System,
        actor_id: "console-test".to_owned(),
        jwt_subject: None,
    }
}

/// The use cases of a gateway on its own database, as its first administrator.
struct Seeder {
    pools: PgPools,
    tenancy: Tenancy<PgTenancyRepo, UlidGen>,
    logins: PgLoginRepo,
    root: Actor,
}

impl Seeder {
    /// Needs the administrator the bootstrap of the gateway made.
    async fn open(fx: &Fixture) -> Seeder {
        let pools = PgPools::connect(&PoolsConfig {
            url: SecretValue::new(fx.db.url()),
            read_replica_url: None,
            sizes: test_pool_sizes(),
            acquire_timeout: Duration::from_secs(5),
            analytics_statement_timeout: Duration::from_secs(30),
            admission_statement_timeout: Duration::from_secs(30),
            application_name: "litellm-test-console-seed".to_owned(),
            close_timeout: Duration::from_secs(30),
        })
        .await
        .unwrap();
        let admin = sqlx::query_scalar!("SELECT id FROM users WHERE email = $1", ADMIN_EMAIL)
            .fetch_one(pools.admin())
            .await
            .unwrap();
        let admin = UserId::new(from_uuid(admin));
        let root = Actor {
            subject: Subject {
                caller: Caller::Session { user: admin },
                grants: vec![RoleGrant {
                    role: Role::PlatformAdmin,
                    scope: RoleScope::Platform,
                }],
            },
            audit_id: admin.to_string(),
        };
        let tenancy = Tenancy::new(PgTenancyRepo::new(&pools), UlidGen);
        let logins = PgLoginRepo::new(&pools);
        Seeder {
            pools,
            tenancy,
            logins,
            root,
        }
    }

    async fn org(&self, name: &str) -> OrgId {
        let new = NewOrg {
            name: name.to_owned(),
        };
        self.tenancy.create_org(&self.root, new).await.unwrap()
    }

    async fn team(&self, org: OrgId, name: &str) -> TeamId {
        let new = NewTeam {
            org,
            name: name.to_owned(),
            limit_policy: None,
            allowed_models: None,
        };
        self.tenancy.create_team(&self.root, new).await.unwrap()
    }

    /// A user who can sign in with [`USER_PASSWORD`].
    async fn user(&self, email: &str) -> UserId {
        self.user_with(email, None).await
    }

    /// The same, who holds `platform_role` on the whole gateway.
    async fn user_with(&self, email: &str, platform_role: Option<Role>) -> UserId {
        let new = NewUser {
            email: email.to_owned(),
            platform_role,
        };
        let user = self
            .tenancy
            .create_user(&self.root, new, None)
            .await
            .unwrap();
        let phc = Argon2Hasher::new()
            .hash(&SecretValue::new(USER_PASSWORD))
            .await
            .unwrap();
        self.logins
            .set_password(&audit(), user, &phc)
            .await
            .unwrap();
        user
    }

    async fn membership(&self, user: UserId, org: OrgId, team: Option<TeamId>, role: Role) {
        let new = NewMembership {
            user,
            org,
            team,
            project: None,
            role,
        };
        self.tenancy
            .add_membership(&self.root, new, None)
            .await
            .unwrap();
    }

    /// A user's own MCP credentials belong to the organization they call home; an invitation or a
    /// sign-in sets it, so the seed sets it for the users who hold a membership.
    async fn home(&self, user: UserId, org: OrgId) {
        sqlx::query!(
            "UPDATE users SET home_org_id = $2 WHERE id = $1",
            to_uuid(user.ulid()),
            to_uuid(org.ulid())
        )
        .execute(self.pools.admin())
        .await
        .unwrap();
    }

    /// `figures-<name>@example.test`, who calls `home` their organization and holds `roles`.
    async fn person(
        &self,
        name: &str,
        home: OrgId,
        roles: &[(OrgId, Option<TeamId>, Role)],
    ) -> UserId {
        let user = self.user(&format!("figures-{name}@example.test")).await;
        for (org, team, role) in roles {
            self.membership(user, *org, *team, *role).await;
        }
        self.home(user, home).await;
        user
    }
}

/// How the suites find someone who administers something of `org`.
fn sign_in(email: &str, org: OrgId, team: TeamId, user: UserId) -> Value {
    json!({
        "email": email, "password": USER_PASSWORD, "team_id": team.to_string(),
        "org_id": org.to_string(), "user_id": user.to_string(),
    })
}

/// Bootstraps `server`, then seeds an organization with one team, a plain member, and a user who
/// administers the organization and is a member of its team. Returns the JSON seed the vitest
/// harness reads (`LITELLM_CONSOLE_SEED`).
pub(crate) async fn seed(fx: &Fixture, server: &ServerProcess) -> String {
    let auth = format!("Bearer {MASTER}");
    let (status, body) = http(
        server,
        "POST",
        "/admin/v1/bootstrap",
        &[
            ("Authorization", auth.as_str()),
            ("Content-Type", "application/json"),
        ],
        &json!({"email": ADMIN_EMAIL, "password": ADMIN_PASSWORD}).to_string(),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    let by = Seeder::open(fx).await;
    let org = by.org("console-org").await;
    let team = by.team(org, "console-team").await;
    let member = by.user("console-member@example.test").await;
    let org_admin = by.user("console-org-admin@example.test").await;
    // A user with no membership and so no grant: holds no permission at all.
    by.user("console-bare@example.test").await;
    for (user, team, role) in [
        (member, Some(team), Role::Member),
        (org_admin, Some(team), Role::Member),
        (org_admin, None, Role::OrgAdmin),
    ] {
        by.membership(user, org, team, role).await;
    }
    for user in [member, org_admin] {
        by.home(user, org).await;
    }
    let seed: Value = json!({
        "base_url": server.base_url(),
        "admin": {"email": ADMIN_EMAIL, "password": ADMIN_PASSWORD},
        "member": {
            "email": "console-member@example.test", "password": USER_PASSWORD,
            "team_id": team.to_string(), "user_id": member.to_string(),
        },
        "org_admin": sign_in("console-org-admin@example.test", org, team, org_admin),
        "bare": {"email": "console-bare@example.test", "password": USER_PASSWORD},
    });
    seed.to_string()
}

/// What the figures are seeded with: the JSON of [`seed`] with two more people to sign in as, and
/// every object by the name `figures.json` calls it.
pub(crate) struct FigureSeed {
    pub(crate) json: Value,
    pub(crate) names: BTreeMap<String, Ulid>,
}

/// [`seed`], then a second team in its organization, a second organization with a team, an
/// administrator of the first team, one of the first organization who also administers the team of
/// the second, and a member of the second team, who is to leave it once the traffic is sent.
pub(crate) async fn seed_figures(fx: &Fixture, server: &ServerProcess) -> FigureSeed {
    let mut json: Value = serde_json::from_str(&seed(fx, server).await).unwrap();
    let by = Seeder::open(fx).await;
    let id = |who: &str, what: &str| -> Ulid { json[who][what].as_str().unwrap().parse().unwrap() };
    let (member, org_admin) = (id("member", "user_id"), id("org_admin", "user_id"));
    let org_a = OrgId::new(id("org_admin", "org_id"));
    let a1 = TeamId::new(id("org_admin", "team_id"));
    let org_b = by.org("figures-org-b").await;
    let a2 = by.team(org_a, "figures-team-a2").await;
    let b1 = by.team(org_b, "figures-team-b1").await;
    let team_admin = (org_a, Some(a1), Role::TeamAdmin);
    let team_admin = by.person("team-admin", org_a, &[team_admin]).await;
    let dual = [
        (org_a, None, Role::OrgAdmin),
        (org_b, Some(b1), Role::TeamAdmin),
    ];
    let dual = by.person("dual", org_a, &dual).await;
    let leaver = (org_a, Some(a2), Role::Member);
    let leaver = by.person("leaver", org_a, &[leaver]).await;
    json["team_admin"] = sign_in("figures-team-admin@example.test", org_a, a1, team_admin);
    json["dual"] = sign_in("figures-dual@example.test", org_a, b1, dual);
    let names = [
        ("@org-a", org_a.ulid()),
        ("@a1", a1.ulid()),
        ("@a2", a2.ulid()),
        ("@org-b", org_b.ulid()),
        ("@b1", b1.ulid()),
        ("@admin", by.root.audit_id.parse().unwrap()),
        ("@member", member),
        ("@org_admin", org_admin),
        ("@team_admin", team_admin.ulid()),
        ("@dual", dual.ulid()),
        ("@leaver", leaver.ulid()),
    ];
    FigureSeed {
        json,
        names: names.map(|(name, id)| (name.to_owned(), id)).into(),
    }
}

/// [`seed_figures`] with the three roles nobody there has: who may read the whole gateway, who may
/// look after what it bills, and who may only read one team.
pub(crate) async fn seed_functions(fx: &Fixture, server: &ServerProcess) -> Value {
    let FigureSeed { mut json, names } = seed_figures(fx, server).await;
    let by = Seeder::open(fx).await;
    for (who, role) in [
        ("platform_viewer", Role::PlatformViewer),
        ("billing_admin", Role::BillingAdmin),
    ] {
        let email = format!("console-{who}@example.test");
        let user = by.user_with(&email, Some(role)).await;
        json[who] = json!({
            "email": email, "password": USER_PASSWORD, "user_id": user.to_string(),
        });
    }
    let (org, team) = (OrgId::new(names["@org-a"]), TeamId::new(names["@a1"]));
    let viewer = (org, Some(team), Role::Viewer);
    let viewer = by.person("viewer", org, &[viewer]).await;
    json["viewer"] = sign_in("figures-viewer@example.test", org, team, viewer);
    json["second_team"] = names["@a2"].to_string().into();
    json["other_org"] = json!({
        "org_id": names["@org-b"].to_string(), "team_id": names["@b1"].to_string(),
    });
    json
}
