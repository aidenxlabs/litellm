use std::collections::BTreeMap;
use std::time::Duration;

use litellm_domain::credential::CredentialKind;
use litellm_domain::ids::{CredentialId, EventId, InstanceId, OrgId, UserId};
use litellm_infra_postgres::admin_models::PgModelAdminRepo;
use litellm_infra_postgres::credentials::PgCredentialRepo;
use litellm_infra_postgres::ids::to_uuid;
use litellm_infra_postgres::kek::PgKekStore;
use litellm_infra_postgres::pools::{PgPools, PoolsConfig};
use litellm_infra_postgres::revision::read_all;
use litellm_infra_postgres::seed::PgSeedRepo;
use litellm_ports::admin::{CredentialAdminRepo, ListScope, ModelRepoError};
use litellm_ports::config::{ConfigScope, SeedOutcome, SeedRepo, SeedRows};
use litellm_ports::credentials::{
    CredentialOwner, CredentialRepo, CredentialRepoError, NewCredential,
};
use litellm_ports::secrets::{KekId, KekStore, SealedRecord};
use litellm_ports::tenancy::{AuditActorKind, AuditEntry};
use litellm_test_suite::pg::{TestDb, test_pool_sizes};
use litellm_util::secret::SecretValue;
use sqlx::PgPool;
use ulid::Ulid;
use url::Url;

use super::bounded;

struct Harness {
    _db: TestDb,
    pool: PgPool,
    pools: PgPools,
    repo: PgCredentialRepo,
}

async fn harness(case: &str) -> Harness {
    let db = TestDb::fresh(case).unwrap();
    let pool = db.pool().await.unwrap();
    let cfg = PoolsConfig {
        url: SecretValue::new(db.url()),
        read_replica_url: None,
        sizes: test_pool_sizes(),
        acquire_timeout: Duration::from_secs(5),
        analytics_statement_timeout: Duration::from_secs(30),
        admission_statement_timeout: Duration::from_secs(30),
        application_name: "litellm-test-credential-repo-pools".to_owned(),
        close_timeout: Duration::from_secs(30),
    };
    let pools = PgPools::connect(&cfg).await.unwrap();
    let repo = PgCredentialRepo::new(&pools);
    // Writes are accepted only under the active KEK (D42).
    PgKekStore::new(&pools)
        .initialize(&KekId("kek-1".to_owned()))
        .await
        .unwrap();
    Harness {
        _db: db,
        pool,
        pools,
        repo,
    }
}

impl Harness {
    async fn close(self) {
        self.pool.close().await;
        self.pools.close().await.unwrap();
    }

    async fn org(&self, name: &str) -> OrgId {
        let id = Ulid::new();
        sqlx::query!(
            "INSERT INTO organizations (id, name) VALUES ($1, $2)",
            to_uuid(id),
            name
        )
        .execute(&self.pool)
        .await
        .unwrap();
        OrgId::new(id)
    }

    async fn revisions(&self) -> litellm_ports::config::RevisionVector {
        let mut conn = self.pool.acquire().await.unwrap();
        read_all(&mut conn).await.unwrap()
    }
}

fn sealed(tag: &str) -> SealedRecord {
    SealedRecord {
        kek_id: KekId("kek-1".to_owned()),
        wrapped_dek: format!("wrapped-{tag}").into_bytes(),
        ciphertext: format!("cipher-{tag}").into_bytes(),
    }
}

fn new_credential(scope: ConfigScope, name: &str) -> NewCredential {
    NewCredential {
        id: CredentialId::new(Ulid::new()),
        scope,
        owner_user: None,
        name: name.to_owned(),
        kind: CredentialKind::ApiKey,
        allowed_provider: Some("openai".to_owned()),
        allowed_origins: vec!["https://api.openai.com".to_owned()],
        base_url: None,
        sealed: sealed("v1"),
    }
}

fn owner_of(c: &NewCredential) -> CredentialOwner {
    CredentialOwner {
        scope: c.scope,
        owner_user: c.owner_user,
        kind: c.kind,
    }
}

async fn stored(pool: &PgPool, id: CredentialId) -> (Vec<u8>, i64) {
    let row = sqlx::query!(
        "SELECT ciphertext, version FROM credentials WHERE id = $1",
        to_uuid(id.ulid())
    )
    .fetch_one(pool)
    .await
    .unwrap();
    (row.ciphertext, row.version)
}

#[tokio::test]
async fn insert_stores_the_row_and_bumps_only_its_scope() {
    bounded(async {
        let h = harness("cred_repo_insert").await;
        let a = h.org("a").await;
        let b = h.org("b").await;
        let c = new_credential(ConfigScope::Org(a), "k");
        assert_eq!(h.repo.insert(&c).await.unwrap(), 1);
        let row = sqlx::query!(
            "SELECT owner_org, name, credential_kind, allowed_provider, allowed_origins, \
             ciphertext, wrapped_dek, kek_id, version FROM credentials WHERE id = $1",
            to_uuid(c.id.ulid())
        )
        .fetch_one(&h.pool)
        .await
        .unwrap();
        assert_eq!(row.owner_org, Some(to_uuid(a.ulid())));
        assert_eq!(row.name, "k");
        assert_eq!(row.credential_kind, "api_key");
        assert_eq!(row.allowed_provider.as_deref(), Some("openai"));
        assert_eq!(row.allowed_origins, c.allowed_origins);
        assert_eq!(row.ciphertext, c.sealed.ciphertext);
        assert_eq!(row.wrapped_dek, c.sealed.wrapped_dek);
        assert_eq!(row.kek_id, "kek-1");
        assert_eq!(row.version, 1);
        let v = h.revisions().await;
        assert_eq!(v.get(&ConfigScope::Org(a)), Some(1));
        assert_eq!(v.get(&ConfigScope::Org(b)), Some(0));
        assert_eq!(v.global, 0);
        h.repo
            .insert(&new_credential(ConfigScope::Global, "g"))
            .await
            .unwrap();
        assert_eq!(h.revisions().await.global, 1);
        h.close().await;
    })
    .await;
}

#[tokio::test]
async fn duplicate_name_is_rejected_without_bumping() {
    bounded(async {
        let h = harness("cred_repo_duplicate").await;
        let a = h.org("a").await;
        let b = h.org("b").await;
        h.repo
            .insert(&new_credential(ConfigScope::Org(a), "k"))
            .await
            .unwrap();
        let err = h
            .repo
            .insert(&new_credential(ConfigScope::Org(a), "k"))
            .await
            .unwrap_err();
        assert_eq!(err, CredentialRepoError::DuplicateName);
        assert_eq!(h.revisions().await.get(&ConfigScope::Org(a)), Some(1));
        h.repo
            .insert(&new_credential(ConfigScope::Org(b), "k"))
            .await
            .unwrap();
        h.repo
            .insert(&new_credential(ConfigScope::Global, "k"))
            .await
            .unwrap();
        let err = h
            .repo
            .insert(&new_credential(ConfigScope::Global, "k"))
            .await
            .unwrap_err();
        assert_eq!(err, CredentialRepoError::DuplicateName);
        h.close().await;
    })
    .await;
}

#[tokio::test]
async fn owner_user_requires_org_is_enforced_by_the_database() {
    bounded(async {
        let h = harness("cred_repo_owner_user").await;
        let mut c = new_credential(ConfigScope::Global, "k");
        c.owner_user = Some(UserId::new(Ulid::new()));
        assert!(matches!(
            h.repo.insert(&c).await.unwrap_err(),
            CredentialRepoError::Db(_)
        ));
        let count = sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM credentials"#)
            .fetch_one(&h.pool)
            .await
            .unwrap();
        assert_eq!(count, 0);
        assert_eq!(h.revisions().await.global, 0);
        h.close().await;
    })
    .await;
}

#[tokio::test]
async fn replace_sealed_checks_version_and_bumps_the_owner_scope() {
    bounded(async {
        let h = harness("cred_repo_replace").await;
        let a = h.org("a").await;
        let c = new_credential(ConfigScope::Org(a), "k");
        h.repo.insert(&c).await.unwrap();
        assert_eq!(
            h.repo
                .replace_sealed(c.id, 1, &owner_of(&c), &sealed("v2"))
                .await
                .unwrap(),
            2
        );
        let row = sqlx::query!(
            "SELECT ciphertext, version FROM credentials WHERE id = $1",
            to_uuid(c.id.ulid())
        )
        .fetch_one(&h.pool)
        .await
        .unwrap();
        assert_eq!(row.ciphertext, sealed("v2").ciphertext);
        assert_eq!(row.version, 2);
        assert_eq!(h.revisions().await.get(&ConfigScope::Org(a)), Some(2));

        let stale = h
            .repo
            .replace_sealed(c.id, 1, &owner_of(&c), &sealed("v3"))
            .await;
        assert_eq!(stale.unwrap_err(), CredentialRepoError::VersionConflict);
        let missing = h
            .repo
            .replace_sealed(
                CredentialId::new(Ulid::new()),
                1,
                &owner_of(&c),
                &sealed("v3"),
            )
            .await;
        assert_eq!(missing.unwrap_err(), CredentialRepoError::VersionConflict);
        assert_eq!(h.revisions().await.get(&ConfigScope::Org(a)), Some(2));

        let g = new_credential(ConfigScope::Global, "g");
        h.repo.insert(&g).await.unwrap();
        let global_before = h.revisions().await.global;
        h.repo
            .replace_sealed(g.id, 1, &owner_of(&g), &sealed("g2"))
            .await
            .unwrap();
        assert_eq!(h.revisions().await.global, global_before + 1);
        h.close().await;
    })
    .await;
}

#[tokio::test]
async fn replace_sealed_requires_the_stored_owner_and_kind() {
    bounded(async {
        let h = harness("cred_repo_owner_bound").await;
        let a = h.org("a").await;
        let b = h.org("b").await;
        let c = new_credential(ConfigScope::Org(a), "k");
        h.repo.insert(&c).await.unwrap();
        let untouched = (c.sealed.ciphertext.clone(), 1);
        let revisions = h.revisions().await;
        let genuine = owner_of(&c);
        let wrong = [
            CredentialOwner {
                scope: ConfigScope::Global,
                ..genuine
            },
            CredentialOwner {
                scope: ConfigScope::Org(b),
                ..genuine
            },
            CredentialOwner {
                owner_user: Some(UserId::new(Ulid::new())),
                ..genuine
            },
            CredentialOwner {
                kind: CredentialKind::AzureApiKey,
                ..genuine
            },
        ];
        for owner in wrong {
            let r = h
                .repo
                .replace_sealed(c.id, 1, &owner, &sealed("evil"))
                .await;
            assert_eq!(r.unwrap_err(), CredentialRepoError::VersionConflict);
            assert_eq!(stored(&h.pool, c.id).await, untouched);
            assert_eq!(h.revisions().await, revisions);
        }
        h.close().await;
    })
    .await;
}

#[tokio::test]
async fn concurrent_replace_sealed_has_exactly_one_winner() {
    bounded(async {
        let h = harness("cred_repo_concurrent").await;
        let a = h.org("a").await;
        let c = new_credential(ConfigScope::Org(a), "k");
        h.repo.insert(&c).await.unwrap();
        let owner = owner_of(&c);
        let (first, second) = (sealed("one"), sealed("two"));
        let (r1, r2) = tokio::join!(
            h.repo.replace_sealed(c.id, 1, &owner, &first),
            h.repo.replace_sealed(c.id, 1, &owner, &second)
        );
        let mut results = [r1, r2];
        results.sort_by_key(|r| r.is_err());
        assert_eq!(results[0], Ok(2));
        assert_eq!(results[1], Err(CredentialRepoError::VersionConflict));
        assert_eq!(h.revisions().await.get(&ConfigScope::Org(a)), Some(2));
        assert_eq!(stored(&h.pool, c.id).await.1, 2);
        h.close().await;
    })
    .await;
}

fn with_address(name: &str, address: &str) -> NewCredential {
    let mut c = new_credential(ConfigScope::Global, name);
    c.base_url = Some(Url::parse(address).unwrap());
    c
}

fn audit() -> AuditEntry {
    AuditEntry {
        id: EventId::new(Ulid::new()),
        actor_kind: AuditActorKind::MasterKey,
        actor_id: "admin".to_owned(),
        jwt_subject: None,
    }
}

async fn user(pool: &PgPool) -> UserId {
    let id = Ulid::new();
    sqlx::query!(
        "INSERT INTO users (id, email) VALUES ($1, $2)",
        to_uuid(id),
        format!("{id}@example.test")
    )
    .execute(pool)
    .await
    .unwrap();
    UserId::new(id)
}

async fn address(repo: &PgModelAdminRepo, id: CredentialId) -> (u64, Option<String>) {
    let meta = repo.credential(id).await.unwrap().unwrap();
    (meta.version, meta.base_url)
}

#[tokio::test]
async fn a_credential_keeps_its_address() {
    bounded(async {
        let h = harness("cred_repo_address").await;
        let meta = PgModelAdminRepo::new(&h.pools);
        let with = with_address("with", "https://llm.example.test/v1");
        let without = new_credential(ConfigScope::Global, "without");
        h.repo.insert(&with).await.unwrap();
        h.repo.insert(&without).await.unwrap();
        let imported = new_credential(ConfigScope::Global, "imported");
        let rows = SeedRows {
            credentials: vec![imported.clone()],
            model_groups: Vec::new(),
            deployments: Vec::new(),
        };
        let outcome = PgSeedRepo::new(&h.pools)
            .import_once(&"0".repeat(64), InstanceId::new(Ulid::new()), &rows)
            .await
            .unwrap();
        assert_eq!(outcome, SeedOutcome::Imported);
        let kept = Some("https://llm.example.test/v1".to_owned());
        assert_eq!(address(&meta, with.id).await.1, kept);
        assert_eq!(address(&meta, without.id).await.1, None);
        assert_eq!(address(&meta, imported.id).await.1, None);
        let listed = meta.credentials(&ListScope::All, None, 10).await.unwrap();
        let listed: BTreeMap<String, Option<String>> =
            listed.into_iter().map(|c| (c.name, c.base_url)).collect();
        assert_eq!(
            listed,
            BTreeMap::from([
                ("imported".to_owned(), None),
                ("with".to_owned(), kept),
                ("without".to_owned(), None),
            ])
        );
        h.close().await;
    })
    .await;
}

#[tokio::test]
async fn set_base_url_moves_the_version_and_is_audited() {
    bounded(async {
        let h = harness("cred_repo_set_address").await;
        let meta = PgModelAdminRepo::new(&h.pools);
        let a = h.org("a").await;
        let c = new_credential(ConfigScope::Org(a), "k");
        h.repo.insert(&c).await.unwrap();
        let first = Url::parse("https://one.example.test/v1").unwrap();
        let second = Url::parse("https://two.example.test/v1").unwrap();

        let entry = audit();
        assert_eq!(
            meta.set_base_url(&entry, c.id, 1, Some(&first))
                .await
                .unwrap(),
            2
        );
        assert_eq!(
            address(&meta, c.id).await,
            (2, Some(first.as_str().to_owned()))
        );
        let rows = sqlx::query!("SELECT id, action, target_kind, target_id, org_id FROM audit_log")
            .fetch_all(&h.pool)
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, to_uuid(entry.id.ulid()));
        assert_eq!(rows[0].action, "credential.set_base_url");
        assert_eq!(rows[0].target_kind, "credential");
        assert_eq!(rows[0].target_id, c.id.to_string());
        assert_eq!(rows[0].org_id, Some(to_uuid(a.ulid())));
        assert_eq!(h.revisions().await.get(&ConfigScope::Org(a)), Some(2));

        let stale = meta.set_base_url(&audit(), c.id, 1, Some(&second)).await;
        assert_eq!(stale, Err(ModelRepoError::VersionConflict));
        assert_eq!(
            address(&meta, c.id).await,
            (2, Some(first.as_str().to_owned()))
        );

        assert_eq!(meta.set_base_url(&audit(), c.id, 2, None).await.unwrap(), 3);
        assert_eq!(address(&meta, c.id).await, (3, None));

        let mut personal = new_credential(ConfigScope::Org(a), "personal");
        personal.owner_user = Some(user(&h.pool).await);
        h.repo.insert(&personal).await.unwrap();
        let foreign = meta
            .set_base_url(&audit(), personal.id, 1, Some(&first))
            .await;
        assert_eq!(foreign, Err(ModelRepoError::VersionConflict));
        assert_eq!(meta.credential(personal.id).await.unwrap(), None);
        h.close().await;
    })
    .await;
}

#[tokio::test]
async fn an_address_needs_a_provider_and_no_user() {
    bounded(async {
        let h = harness("cred_repo_address_owner").await;
        let a = h.org("a").await;
        let owner = user(&h.pool).await;
        for (provider, owner_user) in [(None, None), (Some("openai"), Some(owner))] {
            let refused = sqlx::query!(
                "INSERT INTO credentials (id, owner_org, owner_user_id, name, credential_kind, \
                 allowed_provider, ciphertext, wrapped_dek, kek_id, base_url) \
                 VALUES ($1, $2, $3, 'k', 'api_key', $4, 'c', 'w', 'kek-1', \
                 'https://llm.example.test/v1')",
                to_uuid(Ulid::new()),
                to_uuid(a.ulid()),
                owner_user.map(|u: UserId| to_uuid(u.ulid())),
                provider
            )
            .execute(&h.pool)
            .await
            .unwrap_err();
            assert_eq!(
                refused.as_database_error().and_then(|e| e.constraint()),
                Some("credentials_base_url_owner")
            );
        }
        h.close().await;
    })
    .await;
}
