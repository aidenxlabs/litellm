//! Runner instances for platform administrators beyond the HTTP cases: a view that cannot be read,
//! a recycle whose audit record cannot be written, and the per-state instance gauge.

use std::sync::{Arc, Mutex};

use futures_util::future::BoxFuture;
use jiff::Timestamp;
use litellm_app::UlidGen;
use litellm_app::mcp::sandbox_instances::{
    InstanceViewRow, SandboxInstanceError, SandboxInstanceFlows, SandboxInstanceService,
    SandboxInstanceSource,
};
use litellm_domain::authz::{Caller, Role, RoleGrant, RoleScope, Subject};
use litellm_domain::ids::{InstanceId, McpServerId, OrgId, UserId};
use litellm_domain::sandbox::instance::InstanceState;
use litellm_domain::sandbox::spec::InstanceKey;
use litellm_ports::audit::{AuditEntry, AuditError, AuditSink};
use litellm_ports::sandbox::{
    BridgeEndpoint, EnsureRequest, EnsureResponse, InstanceInfo, InstanceViewError, RunnerError,
    SandboxInstanceView, SandboxRunner,
};
use litellm_ports::telemetry::ScrapeSource;
use litellm_ports::tenancy::Actor;
use ulid::Ulid;

use crate::support::capture_logs;

fn platform_admin() -> Actor {
    Actor {
        subject: Subject {
            caller: Caller::Session {
                user: UserId::new(Ulid::new()),
            },
            grants: vec![RoleGrant {
                role: Role::PlatformAdmin,
                scope: RoleScope::Platform,
            }],
        },
        audit_id: "test".to_owned(),
    }
}

fn view_row(id: InstanceId, org: OrgId) -> InstanceViewRow {
    let now = Timestamp::now();
    InstanceViewRow {
        instance_id: id,
        server: McpServerId::new(Ulid::new()),
        org: Some(org),
        user: None,
        spec_version: 1,
        isolation_key: "shared".to_owned(),
        state: InstanceState::Running,
        backend: "process".to_owned(),
        created_at: now,
        last_used_at: now,
        expires_at: now,
    }
}

/// The database view: what it answers for a page, for one instance and for the state counts.
#[derive(Clone)]
struct View {
    page: Result<Vec<InstanceViewRow>, InstanceViewError>,
    row: Result<Option<InstanceViewRow>, InstanceViewError>,
    counts: Result<Vec<(InstanceState, u64)>, InstanceViewError>,
}

impl View {
    fn down() -> View {
        let down = InstanceViewError::Db("the view is unreachable".to_owned());
        View {
            page: Err(down.clone()),
            row: Err(down.clone()),
            counts: Err(down),
        }
    }
}

impl SandboxInstanceView for View {
    async fn list(
        &self,
        _: Option<OrgId>,
        _: Option<InstanceId>,
        _: u32,
    ) -> Result<Vec<InstanceViewRow>, InstanceViewError> {
        self.page.clone()
    }

    async fn get(&self, _: InstanceId) -> Result<Option<InstanceViewRow>, InstanceViewError> {
        self.row.clone()
    }

    async fn count_by_state(&self) -> Result<Vec<(InstanceState, u64)>, InstanceViewError> {
        self.counts.clone()
    }
}

/// A runner that holds the live instances of one organization and records what it deleted.
#[derive(Clone, Default)]
struct Runner {
    live: Arc<Mutex<Vec<(InstanceId, OrgId)>>>,
    deleted: Arc<Mutex<Vec<InstanceId>>>,
}

impl SandboxRunner for Runner {
    async fn ensure(&self, _: &EnsureRequest) -> Result<EnsureResponse, RunnerError> {
        Err(RunnerError::Rejected("not used".to_owned()))
    }

    async fn delete_instance(&self, instance: &InstanceId) -> Result<(), RunnerError> {
        self.deleted.lock().unwrap().push(*instance);
        Ok(())
    }

    async fn list_instances(&self, org: Option<OrgId>) -> Result<Vec<InstanceInfo>, RunnerError> {
        Ok(self
            .live
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, owner)| Some(*owner) == org)
            .map(|(id, owner)| InstanceInfo {
                instance_id: *id,
                key: InstanceKey {
                    server: McpServerId::new(Ulid::nil()),
                    spec_version: 1,
                    isolation_key: "shared".to_owned(),
                    env_fingerprint: [0; 32],
                },
                org: *owner,
                state: InstanceState::Running,
            })
            .collect())
    }

    async fn health(&self) -> Result<(), RunnerError> {
        Ok(())
    }

    async fn bridge_client(&self, _: &InstanceId) -> Result<BridgeEndpoint, RunnerError> {
        Err(RunnerError::Rejected("not used".to_owned()))
    }
}

/// An audit sink that cannot persist, counting the records it was handed.
#[derive(Clone, Default)]
struct BrokenAudit {
    seen: Arc<Mutex<Vec<&'static str>>>,
}

impl AuditSink for BrokenAudit {
    fn record(&self, entry: AuditEntry) -> BoxFuture<'_, Result<(), AuditError>> {
        Box::pin(async move {
            self.seen.lock().unwrap().push(entry.action);
            Err(AuditError::Persistence)
        })
    }
}

#[tokio::test]
async fn a_view_that_cannot_be_read_makes_list_and_recycle_unavailable() {
    let runner = Runner::default();
    let service = SandboxInstanceService::new(
        View::down(),
        runner.clone(),
        BrokenAudit::default(),
        UlidGen,
    );
    let actor = platform_admin();
    assert_eq!(
        service.list(&actor, None, None, 10).await.unwrap_err(),
        SandboxInstanceError::Unavailable
    );
    assert_eq!(
        service
            .recycle(&actor, InstanceId::new(Ulid::new()))
            .await
            .unwrap_err(),
        SandboxInstanceError::Unavailable
    );
    assert!(runner.deleted.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_recycle_whose_audit_record_fails_still_recycles_and_logs_the_failure() {
    let (logs, _guard) = capture_logs();
    let (id, org) = (InstanceId::new(Ulid::new()), OrgId::new(Ulid::new()));
    let view = View {
        page: Ok(Vec::new()),
        row: Ok(Some(view_row(id, org))),
        counts: Ok(Vec::new()),
    };
    let runner = Runner::default();
    runner.live.lock().unwrap().push((id, org));
    let audit = BrokenAudit::default();
    let service = SandboxInstanceService::new(view, runner.clone(), audit.clone(), UlidGen);
    service.recycle(&platform_admin(), id).await.unwrap();
    assert_eq!(*runner.deleted.lock().unwrap(), [id]);
    assert_eq!(*audit.seen.lock().unwrap(), ["sandbox_instance.recycle"]);
    let text = logs.text();
    assert!(
        text.contains("sandbox_instance_recycle_audit_failed"),
        "{text}"
    );
}

#[tokio::test]
async fn the_instance_gauge_reports_every_state_and_zero_for_a_state_with_none() {
    let view = View {
        page: Ok(Vec::new()),
        row: Ok(None),
        counts: Ok(vec![
            (InstanceState::Running, 3),
            (InstanceState::Failed, 1),
        ]),
    };
    let samples = SandboxInstanceSource::new(view).collect().await;
    let read: Vec<(&str, String, f64)> = samples
        .iter()
        .map(|sample| (sample.name, sample.labels[0].1.clone(), sample.value))
        .collect();
    let expected: Vec<(&str, String, f64)> = [
        (InstanceState::Starting, 0.0),
        (InstanceState::Running, 3.0),
        (InstanceState::Failed, 1.0),
        (InstanceState::Recycling, 0.0),
        (InstanceState::Gone, 0.0),
    ]
    .into_iter()
    .map(|(state, value)| ("litellm_sandbox_instances", state.name().to_owned(), value))
    .collect();
    assert_eq!(read, expected);
    assert!(
        samples
            .iter()
            .all(|sample| sample.labels.len() == 1 && sample.labels[0].0 == "state")
    );
}

#[tokio::test]
async fn an_unreadable_view_reports_no_instance_gauge_and_logs_the_failure() {
    let (logs, _guard) = capture_logs();
    let samples = SandboxInstanceSource::new(View::down()).collect().await;
    assert!(samples.is_empty());
    let text = logs.text();
    assert!(text.contains("sandbox_instances_scrape_failed"), "{text}");
}
