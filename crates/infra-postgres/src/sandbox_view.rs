//! The gateway's read-only window on runner state: `sandbox.instances_view` (design §8.10.13).

use litellm_domain::ids::{InstanceId, McpServerId, OrgId, UserId};
use litellm_domain::sandbox::instance::InstanceState;
use litellm_ports::sandbox::{InstanceViewError, InstanceViewRow, SandboxInstanceView};
use sqlx::PgPool;

use crate::ids::{from_uuid, to_uuid, ts_from_micros};
use crate::pools::PgPools;

#[derive(Debug, Clone)]
pub struct SandboxInstancesView {
    pool: PgPool,
}

impl SandboxInstancesView {
    pub fn new(pools: &PgPools) -> SandboxInstancesView {
        SandboxInstancesView {
            pool: pools.admin().clone(),
        }
    }
}

fn db(e: impl std::fmt::Display) -> InstanceViewError {
    InstanceViewError::Db(e.to_string())
}

fn state_of(name: &str) -> Result<InstanceState, InstanceViewError> {
    [
        InstanceState::Starting,
        InstanceState::Running,
        InstanceState::Failed,
        InstanceState::Recycling,
        InstanceState::Gone,
    ]
    .into_iter()
    .find(|state| state.name() == name)
    .ok_or_else(|| db(format!("unknown instance state `{name}`")))
}

impl SandboxInstancesView {
    /// The instances of `org` (all when `None`), or the one `id`, with an id above `after`, at
    /// most `limit`, in id order (the keyset of the list, ruling 144 C1).
    async fn select(
        &self,
        org: Option<OrgId>,
        id: Option<InstanceId>,
        after: Option<InstanceId>,
        limit: u32,
    ) -> Result<Vec<InstanceViewRow>, InstanceViewError> {
        let rows = sqlx::query!(
            r#"SELECT id AS "id!", server_id AS "server_id!", org_id, user_id,
                      spec_version AS "spec_version!", isolation_key AS "isolation_key!",
                      state AS "state!", backend AS "backend!",
                      (extract(epoch from created_at) * 1000000)::bigint AS "created_us!",
                      (extract(epoch from last_used_at) * 1000000)::bigint AS "used_us!",
                      (extract(epoch from expires_at) * 1000000)::bigint AS "expires_us!"
                 FROM sandbox.instances_view
                WHERE ($1::uuid IS NULL OR org_id = $1) AND ($2::uuid IS NULL OR id = $2)
                  AND ($3::uuid IS NULL OR id > $3)
                ORDER BY id
                LIMIT $4"#,
            org.map(|org| to_uuid(org.ulid())),
            id.map(|id| to_uuid(id.ulid())),
            after.map(|id| to_uuid(id.ulid())),
            i64::from(limit)
        )
        .fetch_all(&self.pool)
        .await
        .map_err(db)?;
        rows.into_iter()
            .map(|row| {
                Ok(InstanceViewRow {
                    instance_id: InstanceId::new(from_uuid(row.id)),
                    server: McpServerId::new(from_uuid(row.server_id)),
                    org: row.org_id.map(|id| OrgId::new(from_uuid(id))),
                    user: row.user_id.map(|id| UserId::new(from_uuid(id))),
                    spec_version: u32::try_from(row.spec_version).map_err(db)?,
                    isolation_key: row.isolation_key,
                    state: state_of(&row.state)?,
                    backend: row.backend,
                    created_at: ts_from_micros(row.created_us).map_err(db)?,
                    last_used_at: ts_from_micros(row.used_us).map_err(db)?,
                    expires_at: ts_from_micros(row.expires_us).map_err(db)?,
                })
            })
            .collect()
    }
}

impl SandboxInstanceView for SandboxInstancesView {
    async fn list(
        &self,
        org: Option<OrgId>,
        after: Option<InstanceId>,
        limit: u32,
    ) -> Result<Vec<InstanceViewRow>, InstanceViewError> {
        self.select(org, None, after, limit).await
    }

    async fn get(&self, id: InstanceId) -> Result<Option<InstanceViewRow>, InstanceViewError> {
        Ok(self
            .select(None, Some(id), None, 1)
            .await?
            .into_iter()
            .next())
    }

    async fn count_by_state(&self) -> Result<Vec<(InstanceState, u64)>, InstanceViewError> {
        let rows = sqlx::query!(
            r#"SELECT state AS "state!", count(*) AS "count!"
                 FROM sandbox.instances_view GROUP BY state"#
        )
        .fetch_all(&self.pool)
        .await
        .map_err(db)?;
        rows.into_iter()
            .map(|row| Ok((state_of(&row.state)?, u64::try_from(row.count).map_err(db)?)))
            .collect()
    }
}
