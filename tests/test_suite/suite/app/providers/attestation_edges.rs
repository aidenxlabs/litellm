//! The provider spec review (design §7.4.6): which paused deployments flag an attestation, a breach
//! alert that cannot be written, and how the leader job answers a fenced or failing disable.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::future::BoxFuture;
use litellm_app::UlidGen;
use litellm_app::jobs::Job;
use litellm_app::providers::attestation::{
    AttestedSpec, ProviderSpecReview, ServedSpecs, alert_breached_attestations,
    flag_breached_attestations,
};
use litellm_domain::ids::{DeploymentId, InstanceId};
use litellm_infra_postgres::billing::{BillingConfig, PgBillingRepo};
use litellm_ports::alerting::{AlertWriteError, OpsAlert, OpsAlertWriter};
use litellm_ports::config::DeploymentRow;
use litellm_ports::idempotency::{Guarded, IdempotencyKey};
use litellm_ports::jobs::{JobError, JobName, LeaderEpoch, LeaderLease};
use litellm_ports::spec_attestation::{
    AttestationError, NewAttestation, SpecAttestationRepo, SpecDependents,
};
use ulid::Ulid;

use crate::app::admission::e2e::Setup;
use crate::app::inference::rig::Rig;
use crate::infra_providers::wire::Target;
use crate::support::bounded;

/// The attestations of the specs in `unflagged`, which a breach flags once; every other spec's
/// attestation is flagged already. `disabled` is the answer to every disable.
struct Attestations {
    unflagged: Mutex<BTreeSet<String>>,
    asked: Mutex<Vec<(String, DeploymentId)>>,
    disabled: Mutex<Result<Vec<DeploymentId>, AttestationError>>,
}

impl Attestations {
    fn new(unflagged: &[&str]) -> Attestations {
        Attestations {
            unflagged: Mutex::new(unflagged.iter().map(|id| (*id).to_owned()).collect()),
            asked: Mutex::new(Vec::new()),
            disabled: Mutex::new(Ok(Vec::new())),
        }
    }

    fn disabling(&self, answer: Result<Vec<DeploymentId>, AttestationError>) {
        *self.disabled.lock().unwrap() = answer;
    }
}

impl SpecAttestationRepo for Attestations {
    async fn attest(
        &self,
        _: NewAttestation,
        _: Option<&IdempotencyKey>,
    ) -> Result<Guarded<()>, AttestationError> {
        Ok(Guarded::New(()))
    }

    async fn is_attested(&self, spec_id: &str, _: &[u8; 32]) -> Result<bool, AttestationError> {
        Ok(self.unflagged.lock().unwrap().contains(spec_id))
    }

    async fn attested_hashes(&self) -> Result<BTreeSet<(String, [u8; 32])>, AttestationError> {
        Ok(BTreeSet::new())
    }

    async fn flag_breach(
        &self,
        _: &LeaderLease,
        spec_id: &str,
        _: &[u8; 32],
        deployment: DeploymentId,
    ) -> Result<bool, AttestationError> {
        self.asked
            .lock()
            .unwrap()
            .push((spec_id.to_owned(), deployment));
        Ok(self.unflagged.lock().unwrap().remove(spec_id))
    }
}

impl SpecDependents for Attestations {
    async fn disable(
        &self,
        _: &LeaderLease,
        _: &[DeploymentId],
    ) -> Result<Vec<DeploymentId>, AttestationError> {
        self.disabled.lock().unwrap().clone()
    }
}

/// Every provider is served and none is attested.
struct UnattestedSpecs;

impl ServedSpecs for UnattestedSpecs {
    fn attested(&self, _: &str) -> Option<AttestedSpec> {
        None
    }

    fn serves(&self, _: &str) -> bool {
        true
    }
}

/// An ops alert writer whose store is down; it keeps the summaries it was asked to write.
#[derive(Default)]
struct DownOps(Mutex<Vec<String>>);

impl OpsAlertWriter for DownOps {
    fn emit<'a>(&'a self, alert: &'a OpsAlert) -> BoxFuture<'a, Result<(), AlertWriteError>> {
        self.0.lock().unwrap().push(alert.summary.clone());
        Box::pin(std::future::ready(Err(AlertWriteError::Db(
            "ops outbox unavailable".to_owned(),
        ))))
    }
}

fn lease(epoch: u64) -> LeaderLease {
    LeaderLease {
        job: JobName("provider_spec_review"),
        epoch: LeaderEpoch(epoch),
        instance: InstanceId::new(Ulid::new()),
        last_started: None,
    }
}

fn running(provider: &str) -> DeploymentRow {
    Target::new(provider, "https://api.acme.test/v1", "m").row
}

#[tokio::test]
async fn each_attested_spec_of_a_paused_deployment_is_flagged_once_and_unattested_ones_are_skipped()
{
    let acme = [7_u8; 32];
    let rows = [
        running("acme_ai"),
        running("acme_alias"),
        running("beta_ai"),
        running("plain_ai"),
    ];
    let paused: BTreeSet<DeploymentId> = rows.iter().map(|row| row.id).collect();
    let attested = |name: &str| match name {
        "acme_ai" | "acme_alias" => Some(("acme_ai".to_owned(), acme)),
        "beta_ai" => Some(("beta_ai".to_owned(), [8_u8; 32])),
        _ => None,
    };
    let repo = Attestations::new(&["acme_ai"]);
    let flagged = flag_breached_attestations(&repo, &lease(1), &paused, &rows, &attested)
        .await
        .unwrap();
    assert_eq!(flagged, ["acme_ai"]);
    // The alias serves the same spec at the same hash: it is asked about once. `beta_ai` was
    // flagged already, and `plain_ai` carries no attestation.
    assert_eq!(
        *repo.asked.lock().unwrap(),
        vec![
            ("acme_ai".to_owned(), rows[0].id),
            ("beta_ai".to_owned(), rows[2].id),
        ]
    );
}

#[tokio::test]
async fn a_breach_alert_that_cannot_be_written_never_stops_the_next_one() {
    let breached = [
        ("acme_ai".to_owned(), [7_u8; 32]),
        ("beta_ai".to_owned(), [8_u8; 32]),
    ];
    let ops = DownOps::default();
    alert_breached_attestations(&ops, &breached).await;
    let asked = ops.0.lock().unwrap().clone();
    assert_eq!(
        asked.len(),
        2,
        "the failed first write does not skip the second"
    );
    assert!(
        asked[0].contains("acme_ai") && asked[1].contains("beta_ai"),
        "{asked:?}"
    );
}

#[tokio::test]
async fn the_spec_review_passes_a_fence_through_and_reports_a_failed_disable() {
    bounded(async {
        let rig = Rig::open("attestation_spec_review", Setup::default()).await;
        let review = ProviderSpecReview {
            attestations: Attestations::new(&[]),
            billing: PgBillingRepo::new(
                rig.pools(),
                BillingConfig {
                    lease_ttl: Duration::from_secs(600),
                    accrual_lookback_days: 7,
                },
                Arc::new(UlidGen),
            ),
            snapshot: rig.svc.snapshot.clone(),
            specs: Arc::new(UnattestedSpecs),
        };

        let fenced = AttestationError::Fenced {
            mine: LeaderEpoch(1),
            current: LeaderEpoch(2),
        };
        review.attestations.disabling(Err(fenced));
        assert_eq!(
            review.run_once(&lease(1)).await,
            Err(JobError::Fenced {
                mine: LeaderEpoch(1),
                current: LeaderEpoch(2),
            })
        );

        review
            .attestations
            .disabling(Err(AttestationError::Persistence("disk full".to_owned())));
        assert_eq!(
            review.run_once(&lease(2)).await,
            Err(JobError::Job(
                "provider_spec_review_failed: database error: disk full".to_owned()
            ))
        );

        let gone = DeploymentId::new(Ulid::new());
        review.attestations.disabling(Ok(vec![gone]));
        assert_eq!(review.run_once(&lease(2)).await, Ok(()));
        assert!(review.attestations.asked.lock().unwrap().is_empty());
        rig.close().await;
    })
    .await;
}
