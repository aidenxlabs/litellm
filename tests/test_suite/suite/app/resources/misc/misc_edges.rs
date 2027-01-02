//! Deletion of the assistants, threads, messages, containers, evals, skills and Gemini agents
//! through the deleters of their module, the refusals of the access those deleters open, and the
//! edges of the listings and updates of `MiscResources`, over the real ledger-side stack,
//! PostgreSQL and the team data key. The provider side is the typed stub `Misc` of the parent
//! module, which imitates no provider's bytes.

use std::sync::Arc;

use futures_util::future::BoxFuture;
use litellm_app::auth::Principal;
use litellm_app::error::AppError;
use litellm_app::inference::CredentialResolver;
use litellm_app::resources::misc::{MiscConfig, UpstreamAccess, WalkError};
use litellm_app::resources::{
    Activation, CreateSpec, Deleters, ManagedResourceService, Provisioned, ResourcesConfig,
};
use litellm_domain::ids::ModelGroupId;
use litellm_domain::managed::ManagedId;
use litellm_domain::state::managed_resource::{BindingState, MinBindings, ResourceState};
use litellm_ports::config::DeploymentRow;
use litellm_ports::provider::{
    AssistantsProvider, ContainersProvider, CostBoundProvider, EvalsProvider, FamilyPorts,
    GeminiAgentsProvider, ProviderPorts, ProviderRegistry, ResolvedCredentials, SkillsProvider,
};
use litellm_ports::resources::{BindingRow, ResourceRepo};
use litellm_protocol::assistants;
use serde_json::{Value, json};

use super::{Env, MODEL, Misc, NoCredentials, env, gemini_agent_body};
use crate::support::bounded;

/// A credential store that cannot be read.
struct RefusedCredentials;

impl CredentialResolver for RefusedCredentials {
    fn resolve<'a>(
        &'a self,
        _: &'a DeploymentRow,
        _: Option<&'a litellm_util::secret::SecretValue>,
    ) -> BoxFuture<'a, Result<ResolvedCredentials, AppError>> {
        Box::pin(std::future::ready(Err(AppError::Internal(
            "the credential store is unreachable",
        ))))
    }
}

fn registry_of(stub: &Arc<Misc>) -> Arc<ProviderRegistry> {
    let ports = ProviderPorts {
        chat: None,
        messages: None,
        responses: None,
        completions: None,
        embeddings: None,
        count_tokens: None,
        models: None,
        families: FamilyPorts {
            assistants: Some(Arc::clone(stub) as Arc<dyn AssistantsProvider>),
            containers: Some(Arc::clone(stub) as Arc<dyn ContainersProvider>),
            evals: Some(Arc::clone(stub) as Arc<dyn EvalsProvider>),
            skills: Some(Arc::clone(stub) as Arc<dyn SkillsProvider>),
            gemini_agents: Some(Arc::clone(stub) as Arc<dyn GeminiAgentsProvider>),
            ..FamilyPorts::default()
        },
        bound: Arc::clone(stub) as Arc<dyn CostBoundProvider>,
    };
    Arc::new(ProviderRegistry::new([ports]).unwrap())
}

/// A resource service on the case's store whose deleters are the ones of the misc module, over
/// `registry` and `credentials`.
fn deleting_service(
    env: &Env,
    registry: Arc<ProviderRegistry>,
    credentials: Arc<dyn CredentialResolver>,
) -> ManagedResourceService {
    let access = Arc::new(UpstreamAccess::new(
        registry,
        credentials,
        &MiscConfig::default(),
    ));
    super::super::service_of(
        &env.rig,
        litellm_app::resources::misc::deleters(Deleters::default(), &access),
        ResourcesConfig::default(),
    )
}

async fn state_of(env: &Env, id: &str) -> ResourceState {
    let id = ManagedId::parse(id).unwrap();
    env.rig
        .resources_repo
        .get(&id)
        .await
        .unwrap()
        .unwrap()
        .state
}

async fn binding_of(env: &Env, id: &str) -> BindingRow {
    let id = ManagedId::parse(id).unwrap();
    env.rig
        .resources_repo
        .bindings(&id)
        .await
        .unwrap()
        .into_iter()
        .find(|binding| binding.deployment == env.deployment)
        .unwrap()
}

/// The parent's and the child's upstream ids a child resource holds on the case's deployment.
async fn upstream_pair(env: &Env, id: &str) -> (String, String) {
    let joined = env.provider_ref_of(id, env.deployment).await;
    let (parent, child) = joined.split_once('\u{1f}').unwrap();
    (parent.to_owned(), child.to_owned())
}

/// A file of the stub kind placed on `group`.
async fn file_on(env: &Env, p: &Principal, group: ModelGroupId) -> String {
    let spec = CreateSpec {
        groups: vec![group],
        min: MinBindings::All,
        purpose: Some("assistants".to_owned()),
        metadata: json!({}),
        bytes: Some(1),
        expires_at: None,
        parent: None,
        made_for: None,
        activation: Activation::Now,
    };
    let made: Provisioned<String> = env
        .rig
        .svc
        .resources
        .create(&*env.kind, p, spec, &"f".to_owned())
        .await
        .unwrap();
    made.record.id.to_string()
}

#[test]
fn a_walk_error_is_an_invalid_request_with_its_reason_or_a_not_found() {
    let shape = AppError::from(WalkError::Shape("unknown field `x`".to_owned()));
    assert!(
        matches!(shape, AppError::InvalidRequest { ref reason } if reason == "unknown field `x`"),
        "{shape:?}"
    );
    let rewrite = AppError::from(WalkError::Rewrite);
    assert!(matches!(rewrite, AppError::NotFound), "{rewrite:?}");
}

#[tokio::test]
async fn every_kind_of_the_module_is_deleted_on_its_deployment_with_its_upstream_ids() {
    bounded(async {
        let env = env("misc_edges_delete_each_kind").await;
        let owner = env.owner().await;
        let assistant = env.assistant(&owner).await;
        let thread = env.thread(&owner).await;
        let message = env.message(&owner, &thread).await;
        let container = env.container(&owner).await;
        let file = env.file(&owner).await;
        let container_file = env.container_file(&owner, &container, &file).await;
        let eval = env.eval(&owner).await;
        let eval_run = env.eval_run(&owner, &eval).await;
        let skill = env.skill(&owner).await;
        let created = env
            .misc
            .create_gemini_agent(
                &owner,
                MODEL,
                gemini_agent_body(json!({"description": "triage"})),
            )
            .await
            .unwrap();
        let agent = created.body["id"].as_str().unwrap().to_owned();

        let upstream = |id: String| json!(id);
        let (thread_ref, message_ref) = upstream_pair(&env, &message).await;
        assert_eq!(
            thread_ref,
            env.provider_ref_of(&thread, env.deployment).await,
            "a message holds its thread's upstream id"
        );
        let (container_ref, container_file_ref) = upstream_pair(&env, &container_file).await;
        let (eval_ref, run_ref) = upstream_pair(&env, &eval_run).await;
        let cases: [(&str, &'static str, Value); 9] = [
            (
                message.as_str(),
                "delete_message",
                json!({"thread": thread_ref, "message": message_ref}),
            ),
            (
                container_file.as_str(),
                "delete_container_file",
                json!({"container": container_ref, "file": container_file_ref}),
            ),
            (
                eval_run.as_str(),
                "delete_eval_run",
                json!({"eval": eval_ref, "run": run_ref}),
            ),
            (
                thread.as_str(),
                "delete_thread",
                upstream(env.provider_ref_of(&thread, env.deployment).await),
            ),
            (
                assistant.as_str(),
                "delete_assistant",
                upstream(env.provider_ref_of(&assistant, env.deployment).await),
            ),
            (
                container.as_str(),
                "delete_container",
                upstream(env.provider_ref_of(&container, env.deployment).await),
            ),
            (
                eval.as_str(),
                "delete_eval",
                upstream(env.provider_ref_of(&eval, env.deployment).await),
            ),
            (
                skill.as_str(),
                "delete_skill",
                upstream(env.provider_ref_of(&skill, env.deployment).await),
            ),
            (
                agent.as_str(),
                "delete_gemini_agent",
                upstream(env.provider_ref_of(&agent, env.deployment).await),
            ),
        ];
        let svc = deleting_service(&env, registry_of(&env.stub), Arc::new(NoCredentials));
        for (id, op, body) in cases {
            svc.delete(id, &owner).await.unwrap();
            let sent = env.stub.seen().pop().unwrap();
            assert_eq!(sent.op, op, "{id}");
            assert_eq!(sent.deployment, env.deployment, "{op}");
            assert_eq!(sent.body, body, "{op} is sent the upstream ids only");
            assert_eq!(state_of(&env, id).await, ResourceState::Deleted, "{op}");
            assert_eq!(
                binding_of(&env, id).await.state,
                BindingState::Deleted,
                "{op}"
            );
        }
        let deletes = env
            .stub
            .seen()
            .iter()
            .filter(|seen| seen.op.starts_with("delete_"))
            .count();
        assert_eq!(deletes, 9, "one provider delete per resource");
        env.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_deleter_without_the_family_or_the_credentials_leaves_the_copy_to_the_compensation() {
    bounded(async {
        let env = env("misc_edges_delete_unreachable").await;
        let owner = env.owner().await;
        let unserved = deleting_service(
            &env,
            Arc::new(ProviderRegistry::new(Vec::<ProviderPorts>::new()).unwrap()),
            Arc::new(NoCredentials),
        );
        let uncredentialed =
            deleting_service(&env, registry_of(&env.stub), Arc::new(RefusedCredentials));
        for (label, svc) in [
            ("no assistants family", &unserved),
            ("no readable credential", &uncredentialed),
        ] {
            let assistant = env.assistant(&owner).await;
            let calls = env.stub.calls();
            svc.delete(&assistant, &owner).await.unwrap();
            assert_eq!(
                env.stub.calls(),
                calls,
                "{label}: nothing reached the provider"
            );
            assert_eq!(
                state_of(&env, &assistant).await,
                ResourceState::Deleting,
                "{label}: hidden, its copy left to the compensation"
            );
            let binding = binding_of(&env, &assistant).await;
            assert_eq!(binding.state, BindingState::Deleting, "{label}");
            let recorded = binding.last_error.unwrap_or_default();
            assert!(!recorded.is_empty(), "{label}: the failure is recorded");
            assert!(
                !recorded.contains("credential store"),
                "{label}: no internal text: {recorded}"
            );
        }
        env.close().await;
    })
    .await;
}

#[tokio::test]
async fn an_update_naming_a_file_of_another_deployment_is_refused_before_the_provider() {
    bounded(async {
        let env = env("misc_edges_update_foreign_deployment").await;
        let owner = env.owner().await;
        let assistant = env.assistant(&owner).await;
        let elsewhere = file_on(&env, &owner, env.other_group).await;
        let update: assistants::UpdateAssistantRequest = serde_json::from_value(json!({
            "tool_resources": {"code_interpreter": {"file_ids": [elsewhere]}}
        }))
        .unwrap();
        let refused = env
            .misc
            .update_assistant(&owner, &assistant, update)
            .await
            .unwrap_err();
        assert!(
            matches!(refused, AppError::InvalidRequest { ref reason }
                if reason == "a referenced resource is not on the deployment of this resource"),
            "{refused:?}"
        );
        assert!(
            env.stub
                .seen()
                .iter()
                .all(|seen| seen.op != "update_assistant"),
            "the update never left"
        );
        env.close().await;
    })
    .await;
}

#[tokio::test]
async fn a_gemini_agent_listing_longer_than_its_page_names_the_last_agent_as_the_next_token() {
    bounded(async {
        let env = env("misc_edges_gemini_pages").await;
        let owner = env.owner().await;
        let mut made = Vec::new();
        for description in ["first", "second"] {
            let created = env
                .misc
                .create_gemini_agent(
                    &owner,
                    MODEL,
                    gemini_agent_body(json!({"description": description})),
                )
                .await
                .unwrap();
            made.push(created.body["id"].as_str().unwrap().to_owned());
        }
        let first = env
            .misc
            .list_gemini_agents(&owner, Some(1), None)
            .await
            .unwrap();
        let page = first.body["agents"].as_array().unwrap();
        assert_eq!(page.len(), 1);
        assert_eq!(
            first.body["next_page_token"], page[0]["name"],
            "the token is the gateway id to continue after"
        );
        let token = first.body["next_page_token"].as_str().unwrap().to_owned();
        let second = env
            .misc
            .list_gemini_agents(&owner, Some(1), Some(token.clone()))
            .await
            .unwrap();
        let rest = second.body["agents"].as_array().unwrap();
        assert_eq!(rest.len(), 1);
        assert_eq!(second.body["next_page_token"], Value::Null);
        let mut listed = vec![token, rest[0]["name"].as_str().unwrap().to_owned()];
        listed.sort();
        made.sort();
        assert_eq!(listed, made, "the two pages hold each agent once");
        env.close().await;
    })
    .await;
}
