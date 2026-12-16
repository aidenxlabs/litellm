//! The autorouter baseline comparisons and observations (design §8.24.7).

//! The leader publishes them: it replays a comparison's observations, estimates each request's
//! baseline, sets the savings of its settled turn and corrects the rollups that turn was folded
//! into, all in one transaction.

use std::collections::{HashMap, HashSet};

use litellm_domain::cost::apply::CostBreakdown;
use litellm_domain::ids::OrgId;
use litellm_domain::smart_routing::baseline::{
    BaselineEstimate, BaselineHistory, Outcome, Provenance, Publication, RecordedObservation,
    advance, reason,
};
use litellm_domain::smart_routing::decision::RoutingDecision;
use litellm_domain::smart_routing::savings_baseline::{Savings, SettledCost, price_comparison};
use litellm_domain::usage::Usage;
use litellm_domain::usage::detail::UsageDetail;
use litellm_ports::autorouter_baseline::{
    AutorouterBaselineStore, BaselinePricer, BaselinePublicationStore, BaselineStoreError,
    NewObservation, Observation, ProjectOutcome, Purged, RecordOutcome,
};
use litellm_ports::jobs::{JobError, LeaderLease};
use rust_decimal::Decimal;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use crate::ids::{from_uuid, to_uuid, ts_from_micros, ts_to_micros};
use crate::jobs::fence;
use crate::pools::PgPools;
use crate::smart_rollups::{Contribution, SavingsCorrection, correct_folded};

/// The comparisons through the admin pool; the leader's purge runs on the jobs pool.
#[derive(Debug, Clone)]
pub struct PgAutorouterBaselineStore {
    pool: PgPool,
    jobs: PgPool,
}

impl PgAutorouterBaselineStore {
    pub fn new(pools: &PgPools) -> PgAutorouterBaselineStore {
        PgAutorouterBaselineStore {
            pool: pools.admin().clone(),
            jobs: pools.jobs().clone(),
        }
    }
}

fn db(error: impl std::fmt::Display) -> BaselineStoreError {
    BaselineStoreError::Db(error.to_string())
}

fn fenced(error: JobError) -> BaselineStoreError {
    match error {
        JobError::Fenced { mine, current } => BaselineStoreError::Fenced { mine, current },
        other => db(other),
    }
}

fn corrupt(column: &'static str) -> BaselineStoreError {
    BaselineStoreError::Corrupt(format!("column {column}"))
}

impl AutorouterBaselineStore for PgAutorouterBaselineStore {
    async fn record_observation(
        &self,
        observation: &NewObservation,
    ) -> Result<RecordOutcome, BaselineStoreError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        sqlx::query!(
            "INSERT INTO autorouter_baseline_comparisons
               (scope, team_id, key_id, session_hash, router_group_id, initial_equivalent)
             VALUES ($1, $2, $3, $4, $5, $6)
             ON CONFLICT (scope) DO NOTHING",
            observation.scope,
            to_uuid(observation.team.ulid()),
            observation.key.map(|key| to_uuid(key.ulid())),
            observation.session_hash,
            to_uuid(observation.router_group.ulid()),
            observation.initial_equivalent,
        )
        .execute(&mut *tx)
        .await
        .map_err(db)?;
        let revision = sqlx::query_scalar!(
            "UPDATE autorouter_baseline_comparisons
             SET revision = revision + 1, updated_at = now(), attempted_at = NULL
             WHERE scope = $1 AND NOT retired
             RETURNING revision",
            observation.scope,
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(db)?;
        let Some(revision) = revision else {
            return Ok(RecordOutcome::Retired);
        };
        let inserted = sqlx::query!(
            "INSERT INTO autorouter_baseline_observations
               (request_id, scope, team_id, started_at, revision, data)
             VALUES ($1, $2, $3, timestamptz 'epoch' + $4::bigint * interval '1 microsecond', $5, $6)
             ON CONFLICT (request_id) DO NOTHING",
            to_uuid(observation.request_id),
            observation.scope,
            to_uuid(observation.team.ulid()),
            ts_to_micros(observation.started_at),
            revision,
            observation.data,
        )
        .execute(&mut *tx)
        .await
        .map_err(db)?
        .rows_affected();
        if inserted == 0 {
            // A retry: the revision raised above is rolled back with the transaction.
            tx.rollback().await.map_err(db)?;
            return Ok(RecordOutcome::Duplicate);
        }
        tx.commit().await.map_err(db)?;
        Ok(RecordOutcome::Recorded {
            revision: u64::try_from(revision).map_err(|_| corrupt("revision"))?,
        })
    }

    async fn observations(
        &self,
        scope: &str,
        limit: u32,
    ) -> Result<Vec<Observation>, BaselineStoreError> {
        sqlx::query!(
            r#"SELECT request_id, (extract(epoch from started_at) * 1000000)::bigint AS "started_us!",
                      revision, data, publication, conflicted
               FROM autorouter_baseline_observations
               WHERE scope = $1
               ORDER BY started_at, request_id
               LIMIT $2"#,
            scope,
            i64::from(limit),
        )
        .fetch_all(&self.pool)
        .await
        .map_err(db)?
        .into_iter()
        .map(|row| {
            Ok(Observation {
                request_id: from_uuid(row.request_id),
                started_at: ts_from_micros(row.started_us).map_err(db)?,
                revision: u64::try_from(row.revision).map_err(|_| corrupt("revision"))?,
                data: row.data,
                publication: row.publication,
                conflicted: row.conflicted,
            })
        })
        .collect()
    }

    async fn purge_before(
        &self,
        lease: &LeaderLease,
        cutoff: jiff::Timestamp,
    ) -> Result<Purged, BaselineStoreError> {
        let micros = ts_to_micros(cutoff);
        let mut tx = self.jobs.begin().await.map_err(db)?;
        fence(&mut tx, lease).await.map_err(fenced)?;
        let observations = sqlx::query!(
            "DELETE FROM autorouter_baseline_observations
             WHERE started_at < timestamptz 'epoch' + $1::bigint * interval '1 microsecond'",
            micros,
        )
        .execute(&mut *tx)
        .await
        .map_err(db)?
        .rows_affected();
        let comparisons = sqlx::query!(
            "DELETE FROM autorouter_baseline_comparisons c
             WHERE c.updated_at < timestamptz 'epoch' + $1::bigint * interval '1 microsecond'
               AND NOT EXISTS (SELECT 1 FROM autorouter_baseline_observations o WHERE o.scope = c.scope)",
            micros,
        )
        .execute(&mut *tx)
        .await
        .map_err(db)?
        .rows_affected();
        tx.commit().await.map_err(db)?;
        Ok(Purged {
            observations,
            comparisons,
        })
    }
}

/// One observation of a comparison as the projection reads it.
struct ObservationRow {
    request_id: Uuid,
    started_us: i64,
    data: String,
    publication: Option<String>,
    conflicted: bool,
}

impl ObservationRow {
    /// The stored observation; one that cannot be read is replayed as uncertain, never dropped.
    fn recorded(&self, scope: &str) -> RecordedObservation {
        let read = serde_json::from_str::<RecordedObservation>(&self.data).unwrap_or_else(|error| {
            tracing::error!(event = "autorouter_baseline_observation_unreadable", %scope, %error);
            RecordedObservation {
                outcome: Outcome::Uncertain,
                baseline_equivalent: false,
                reason: Some("unreadable_observation".to_owned()),
                started_at_micros: self.started_us,
                available_at_micros: self.started_us,
                usage: None,
                cache_plan: None,
            }
        });
        // The order the comparison is replayed in is the stored one.
        let read = RecordedObservation {
            started_at_micros: self.started_us,
            ..read
        };
        if self.conflicted {
            read.conflicted()
        } else {
            read
        }
    }
}

/// The settled user turn of an observed request, locked for the projection.
struct TurnRow {
    event_us: i64,
    event_id: Uuid,
    org: Uuid,
    key: Option<Uuid>,
    user: Option<Uuid>,
    decision: Option<RoutingDecision>,
    cost: Option<CostBreakdown>,
    served: Option<Usage>,
    baseline_cost: Option<Decimal>,
    saved_spend: Option<Decimal>,
}

impl TurnRow {
    /// The saving of the turn against the estimated baseline; `None` without an estimate or a
    /// price.
    fn savings(
        &self,
        estimate: &BaselineEstimate,
        pricer: &dyn BaselinePricer,
    ) -> Result<Option<Savings>, BaselineStoreError> {
        let (Some(provenance), Some(usage), Some(decision), Some(cost)) = (
            estimate.provenance,
            estimate.usage,
            self.decision.as_ref(),
            self.cost.as_ref(),
        ) else {
            return Ok(None);
        };
        let settled = SettledCost::of(cost, decision.classifier_cost);
        let baseline_token_cost = match (provenance, &self.served) {
            (Provenance::ObservedIdentical, _) | (Provenance::Modeled, None) => None,
            (Provenance::Modeled, Some(served)) => pricer.baseline_token_cost(
                OrgId::new(from_uuid(self.org)),
                ts_from_micros(self.event_us).map_err(db)?,
                decision,
                &usage.priced_like(served),
            ),
        };
        Ok(price_comparison(&settled, provenance, baseline_token_cost))
    }
}

/// How long the projection waits for an observed request's settled turn when nothing else says it
/// has none, in microseconds of `now` minus the observation's availability.
fn micros(duration: std::time::Duration) -> i64 {
    i64::try_from(duration.as_micros()).unwrap_or(i64::MAX)
}

async fn observations_after(
    conn: &mut PgConnection,
    scope: &str,
    revision: i64,
) -> Result<Vec<ObservationRow>, BaselineStoreError> {
    Ok(sqlx::query!(
        r#"SELECT request_id, (extract(epoch from started_at) * 1000000)::bigint AS "started_us!",
                  data, publication, conflicted
           FROM autorouter_baseline_observations
           WHERE scope = $1 AND revision > $2
           ORDER BY started_at, request_id"#,
        scope,
        revision,
    )
    .fetch_all(conn)
    .await
    .map_err(db)?
    .into_iter()
    .map(|row| ObservationRow {
        request_id: row.request_id,
        started_us: row.started_us,
        data: row.data,
        publication: row.publication,
        conflicted: row.conflicted,
    })
    .collect())
}

/// Settlement records a request's turn after its start; a turn is looked for no earlier than an
/// hour before the first observed start, so older partitions are not read.
const TURN_LOOKBACK_MICROS: i64 = 3_600 * 1_000_000;

/// The settled user turn of each observed request, locked: the caller's own primary event with a
/// routing decision, of the last attempt and part. Locking every turn before any rollup row keeps
/// the lock order of the rollup consumer.
async fn turns_of(
    conn: &mut PgConnection,
    observations: &[ObservationRow],
) -> Result<HashMap<Uuid, TurnRow>, BaselineStoreError> {
    let Some(earliest) = observations.iter().map(|row| row.started_us).min() else {
        return Ok(HashMap::new());
    };
    let requests: Vec<Uuid> = observations.iter().map(|row| row.request_id).collect();
    let found = sqlx::query!(
        r#"SELECT DISTINCT ON (request_id) request_id,
                  (extract(epoch from event_at) * 1000000)::bigint AS "event_us!", event_id
           FROM spend_events
           WHERE request_id = ANY($1::uuid[])
             AND event_at >= timestamptz 'epoch' + $2::bigint * interval '1 microsecond'
             AND origin = 'user' AND role = 'primary' AND kind = 'usage'
             AND routing_decision IS NOT NULL
           ORDER BY request_id, attempt_index DESC, part_index DESC"#,
        &requests,
        earliest.saturating_sub(TURN_LOOKBACK_MICROS),
    )
    .fetch_all(&mut *conn)
    .await
    .map_err(db)?;
    let at: Vec<i64> = found.iter().map(|row| row.event_us).collect();
    let ids: Vec<Uuid> = found.iter().map(|row| row.event_id).collect();
    let rows = sqlx::query!(
        r#"SELECT request_id, (extract(epoch from event_at) * 1000000)::bigint AS "event_us!",
                  event_id, org_id, key_id, user_id, cost_breakdown, routing_decision, detail,
                  baseline_cost, saved_spend
           FROM spend_events
           WHERE (event_at, event_id) IN (
                   SELECT timestamptz 'epoch' + t.event_us * interval '1 microsecond', t.event_id
                   FROM unnest($1::int8[], $2::uuid[]) AS t(event_us, event_id))
           ORDER BY event_at, event_id
           FOR UPDATE"#,
        &at,
        &ids,
    )
    .fetch_all(&mut *conn)
    .await
    .map_err(db)?;
    Ok(rows
        .into_iter()
        .map(|row| {
            let decision = row.routing_decision.and_then(|value| {
                serde_json::from_value::<RoutingDecision>(value)
                    .map_err(|error| {
                        tracing::error!(event = "routing_decision_unreadable", event_id = %row.event_id, %error);
                    })
                    .ok()
            });
            let cost = serde_json::from_value::<CostBreakdown>(row.cost_breakdown)
                .map_err(|error| {
                    tracing::error!(event = "cost_breakdown_unreadable", event_id = %row.event_id, %error);
                })
                .ok();
            let served = serde_json::from_value::<UsageDetail>(row.detail)
                .ok()
                .and_then(|detail| detail.usage().cloned());
            (
                row.request_id,
                TurnRow {
                    event_us: row.event_us,
                    event_id: row.event_id,
                    org: row.org_id,
                    key: row.key_id,
                    user: row.user_id,
                    decision,
                    cost,
                    served,
                    baseline_cost: row.baseline_cost,
                    saved_spend: row.saved_spend,
                },
            )
        })
        .collect())
}

/// What a projection writes, collected before anything is written.
#[derive(Default)]
struct Writes {
    event_at: Vec<i64>,
    event_ids: Vec<Uuid>,
    baseline_costs: Vec<Option<Decimal>>,
    saved_spends: Vec<Option<Decimal>>,
    corrections: Vec<SavingsCorrection>,
    published_ids: Vec<Uuid>,
    publications: Vec<String>,
}

impl BaselinePublicationStore for PgAutorouterBaselineStore {
    async fn claim_dirty(
        &self,
        lease: &LeaderLease,
        limit: u32,
        retry_after: std::time::Duration,
    ) -> Result<Vec<String>, BaselineStoreError> {
        let mut tx = self.jobs.begin().await.map_err(db)?;
        fence(&mut tx, lease).await.map_err(fenced)?;
        let scopes = sqlx::query_scalar!(
            "WITH candidates AS (
               SELECT scope FROM autorouter_baseline_comparisons
               WHERE NOT retired AND revision <> published_revision
                 AND (attempted_at IS NULL
                      OR attempted_at < now() - $2::bigint * interval '1 microsecond')
               ORDER BY attempted_at NULLS FIRST, updated_at, scope
               LIMIT $1
               FOR UPDATE SKIP LOCKED)
             UPDATE autorouter_baseline_comparisons c SET attempted_at = now()
               FROM candidates WHERE c.scope = candidates.scope
             RETURNING c.scope",
            i64::from(limit),
            micros(retry_after),
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(db)?;
        tx.commit().await.map_err(db)?;
        Ok(scopes)
    }

    async fn project(
        &self,
        lease: &LeaderLease,
        scope: &str,
        pricer: &dyn BaselinePricer,
        now: jiff::Timestamp,
        pending_grace: std::time::Duration,
    ) -> Result<ProjectOutcome, BaselineStoreError> {
        let mut tx = self.jobs.begin().await.map_err(db)?;
        fence(&mut tx, lease).await.map_err(fenced)?;
        let Some(comparison) = sqlx::query!(
            "SELECT revision, published_revision, initial_equivalent, retired, history, session_hash
             FROM autorouter_baseline_comparisons WHERE scope = $1 FOR UPDATE",
            scope,
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(db)?
        else {
            return Ok(ProjectOutcome::Unchanged);
        };
        if comparison.retired || comparison.revision == comparison.published_revision {
            return Ok(ProjectOutcome::Unchanged);
        }
        let checkpoint = comparison.history.as_deref().and_then(|text| {
            serde_json::from_str::<BaselineHistory>(text)
                .map_err(|error| {
                    tracing::error!(event = "autorouter_baseline_history_unreadable", %scope, %error);
                })
                .ok()
        });
        let unpublished = observations_after(&mut tx, scope, comparison.published_revision).await?;
        // An observation that starts no later than the checkpoint arrived late: every request of
        // the comparison is replayed from the start and corrected.
        let (mut history, observations) = match checkpoint {
            Some(history)
                if unpublished
                    .iter()
                    .all(|row| history.last_at.is_none_or(|last| row.started_us > last)) =>
            {
                (history, unpublished)
            }
            _ => (
                BaselineHistory::new(comparison.initial_equivalent),
                observations_after(&mut tx, scope, 0).await?,
            ),
        };
        let turns = turns_of(&mut tx, &observations).await?;
        let grace = micros(pending_grace);
        let waiting = observations.iter().any(|row| {
            row.publication.is_none()
                && !turns.contains_key(&row.request_id)
                && now.as_microsecond() - row.recorded(scope).available_at_micros < grace
        });
        if waiting {
            return Ok(ProjectOutcome::Pending);
        }
        let event_ids: Vec<Uuid> = turns.values().map(|turn| turn.event_id).collect();
        let folded: HashSet<Uuid> = sqlx::query_scalar!(
            "SELECT event_id FROM smart_router_rollup_events WHERE event_id = ANY($1::uuid[])",
            &event_ids,
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(db)?
        .into_iter()
        .collect();
        let mut writes = Writes::default();
        for group in observations.chunk_by(|a, b| a.started_us == b.started_us) {
            let recorded: Vec<RecordedObservation> =
                group.iter().map(|row| row.recorded(scope)).collect();
            let (next, estimates) = advance(&history, &recorded);
            let comparison_started = next
                .first_at
                .or_else(|| group.first().map(|row| row.started_us))
                .unwrap_or_default();
            for (row, estimate) in group.iter().zip(&estimates) {
                let turn = turns.get(&row.request_id);
                let publication = match turn {
                    Some(turn) => {
                        let savings = turn.savings(estimate, pricer)?;
                        let after = (
                            savings.map(|savings| savings.baseline_cost),
                            savings.map(|savings| savings.saved),
                        );
                        if after != (turn.baseline_cost, turn.saved_spend) {
                            writes.event_at.push(turn.event_us);
                            writes.event_ids.push(turn.event_id);
                            writes.baseline_costs.push(after.0);
                            writes.saved_spends.push(after.1);
                            if let (true, Some(decision)) =
                                (folded.contains(&turn.event_id), turn.decision.as_ref())
                            {
                                writes.corrections.push(SavingsCorrection {
                                    router_group: to_uuid(decision.router_group_id.ulid()),
                                    key: turn.key,
                                    user: turn.user,
                                    session_hash: Some(comparison.session_hash.clone()),
                                    event_micros: turn.event_us,
                                    baseline_model: decision.savings_baseline_model.clone(),
                                    before: Contribution::of(turn.baseline_cost, turn.saved_spend),
                                    after: Contribution::of(after.0, after.1),
                                });
                            }
                        }
                        Publication::of(estimate, savings, comparison_started)
                    }
                    None => Publication {
                        reason: reason::NO_SETTLED_TURN.to_owned(),
                        ..Publication::of(estimate, None, comparison_started)
                    },
                };
                let text = serde_json::to_string(&publication)
                    .map_err(|error| BaselineStoreError::Corrupt(error.to_string()))?;
                if row.publication.as_deref() != Some(text.as_str()) {
                    writes.published_ids.push(row.request_id);
                    writes.publications.push(text);
                }
            }
            history = next;
        }
        let changed = u64::try_from(writes.event_ids.len()).unwrap_or(u64::MAX);
        sqlx::query!(
            "UPDATE spend_events s
             SET baseline_cost = d.baseline_cost, saved_spend = d.saved_spend
             FROM unnest($1::int8[], $2::uuid[], $3::numeric[], $4::numeric[])
                  AS d(event_us, event_id, baseline_cost, saved_spend)
             WHERE s.event_at = timestamptz 'epoch' + d.event_us * interval '1 microsecond'
               AND s.event_id = d.event_id",
            &writes.event_at,
            &writes.event_ids,
            &writes.baseline_costs as &[Option<Decimal>],
            &writes.saved_spends as &[Option<Decimal>],
        )
        .execute(&mut *tx)
        .await
        .map_err(db)?;
        correct_folded(&mut tx, &writes.corrections)
            .await
            .map_err(db)?;
        sqlx::query!(
            "UPDATE autorouter_baseline_observations o SET publication = d.publication
             FROM unnest($1::uuid[], $2::text[]) AS d(request_id, publication)
             WHERE o.request_id = d.request_id",
            &writes.published_ids,
            &writes.publications,
        )
        .execute(&mut *tx)
        .await
        .map_err(db)?;
        let history = serde_json::to_string(&history)
            .map_err(|error| BaselineStoreError::Corrupt(error.to_string()))?;
        sqlx::query!(
            "UPDATE autorouter_baseline_comparisons
             SET published_revision = $2, history = $3, attempted_at = NULL
             WHERE scope = $1",
            scope,
            comparison.revision,
            history,
        )
        .execute(&mut *tx)
        .await
        .map_err(db)?;
        tx.commit().await.map_err(db)?;
        Ok(ProjectOutcome::Published { changed })
    }
}
