//! How the family crates assemble their adapters (plan P5 Task 8): what each `all` registers, and
//! that a provider added beside them needs nothing from the server's wiring.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::SystemTime;

use bytes::Bytes;
use futures_util::future::BoxFuture;
use litellm_domain::cost::bound::{Unboundable, UpperBound};
use litellm_domain::cost::version::PriceVersion;
use litellm_domain::credential::CredentialKind;
use litellm_domain::router::policy::{DeploymentParams, PromptTemplate};
use litellm_infra_providers_agents::AgentDeps;
use litellm_infra_providers_anthropic::{AnthropicDeps, BetaPolicy, SkillsDeps};
use litellm_infra_providers_aws::BedrockDeps;
use litellm_infra_providers_compat::adapter::CompatDeps;
use litellm_infra_providers_compat::quirks::builtin_registry;
use litellm_infra_providers_compat::validate::SpecSet;
use litellm_infra_providers_google::{GoogleDeps, GoogleNativeDeps};
use litellm_infra_providers_media::{meta_realtime, soniox_realtime};
use litellm_infra_providers_native::cohere::CohereDeps;
use litellm_infra_providers_native::ollama::OllamaDeps;
use litellm_infra_providers_native::ragflow;
use litellm_infra_providers_native::rest::RestDeps;
use litellm_infra_providers_openai::OpenAiDeps;
use litellm_infra_providers_vector::VectorDeps;
use litellm_infra_tokenizer::builtin_names;
use litellm_ports::passthrough::{FaultKind, UpstreamFault};
use litellm_ports::provider::{
    AwsCredentials, AwsSessionKeys, Capabilities, CostBoundProvider, CredentialOffer,
    DeploymentField, DeploymentView, FrozenRequest, Need, NoBetaPlacements, OciSigner, ParamInput,
    Provider, ProviderId, ProviderPorts, ProviderRegistry, ProviderResourceRef,
    ResolvedCredentials, SigningError, UpstreamError, VectorQuery,
};
use litellm_ports::session::SocketDialer;
use litellm_test_suite::recording_server::RecordingServer;
use litellm_util::secret::SecretValue;
use serde_json::json;

use super::wire::{
    FixedClock, RealCatalog, SECRET, ScriptedDialer, Target, Ulids, bearer, call, http, loopback,
};

pub(super) fn compat_deps() -> CompatDeps {
    CompatDeps {
        http: http(),
        global_policy: loopback(),
        quirks: builtin_registry(),
        prices: Arc::new(RealCatalog),
        clock: Arc::new(FixedClock),
        estimate_margin_permille: 100,
        ids: Arc::new(litellm_app::UlidGen),
        max_response_bytes: litellm_infra_providers_core::adapter::DEFAULT_MAX_RESPONSE_BYTES,
    }
}

fn ollama_deps() -> OllamaDeps {
    OllamaDeps {
        http: http(),
        global_policy: loopback(),
        prices: Arc::new(RealCatalog),
        clock: Arc::new(FixedClock),
        ids: Arc::new(Ulids),
    }
}

fn cohere_deps() -> CohereDeps {
    CohereDeps {
        http: http(),
        global_policy: loopback(),
        prices: Arc::new(RealCatalog),
        clock: Arc::new(FixedClock),
    }
}

fn riva_deps() -> litellm_infra_providers_media::riva::RivaDeps {
    litellm_infra_providers_media::riva::RivaDeps {
        resolver: Arc::new(litellm_infra_http::SystemResolver),
        global_policy: loopback(),
        egress: litellm_infra_http::EgressRules::default(),
        prices: Arc::new(RealCatalog),
        clock: Arc::new(FixedClock),
    }
}

fn rest_deps() -> RestDeps {
    RestDeps {
        http: http(),
        global_policy: loopback(),
        prices: Arc::new(RealCatalog),
        clock: Arc::new(FixedClock),
        ids: Arc::new(Ulids),
    }
}

fn agents_deps() -> AgentDeps {
    AgentDeps {
        http: http(),
        global_policy: loopback(),
        clock: Arc::new(FixedClock),
        ids: Arc::new(Ulids),
        prices: Arc::new(RealCatalog),
    }
}

fn sockets() -> Arc<ScriptedDialer> {
    ScriptedDialer::with(Err(UpstreamFault {
        kind: FaultKind::Connect,
        sent: false,
    }))
}

fn every_family(specs: &SpecSet) -> Vec<ProviderPorts> {
    [
        native_families(),
        litellm_infra_providers_compat::all(&compat_deps(), specs).unwrap(),
    ]
    .concat()
}

/// The registry the server assembles (`server::providers::build`): every family crate, the vector
/// adapters, and the compat adapters with the realtime sessions (xai, Soniox, Meta) and the RAGFlow
/// vector stores joined to them, in the server's order.
pub(crate) fn server_registry() -> ProviderRegistry {
    let sockets: Arc<dyn SocketDialer> = sockets();
    let compat = ragflow::joined(
        meta_realtime::joined(
            soniox_realtime::joined(
                litellm_infra_providers_openai::realtime::joined(
                    litellm_infra_providers_compat::all(&compat_deps(), &builtin_specs()).unwrap(),
                    &sockets,
                ),
                &sockets,
            ),
            &sockets,
        ),
        &rest_deps(),
    );
    let vector = litellm_infra_providers_vector::all(VectorDeps {
        http: http(),
        global_policy: loopback(),
        clock: Arc::new(FixedClock),
    });
    ProviderRegistry::new([native_families(), vector, compat].concat()).unwrap()
}

/// Every family crate's adapters but the compat specs.
fn native_families() -> Vec<ProviderPorts> {
    let deps = compat_deps();
    let google = GoogleDeps {
        http: http(),
        global_policy: loopback(),
        prices: Arc::new(RealCatalog),
        clock: Arc::new(FixedClock),
        ids: Arc::new(Ulids),
        estimate_margin_permille: 100,
        // The upstream of a test is on this host.
        extra_token_hosts: vec!["127.0.0.1".to_owned()],
    };
    let google_native = GoogleNativeDeps {
        http: http(),
        global_policy: loopback(),
        sockets: sockets(),
        prices: Arc::new(RealCatalog),
        clock: Arc::new(FixedClock),
    };
    let anthropic = AnthropicDeps {
        http: http(),
        global_policy: loopback(),
        prices: Arc::new(RealCatalog),
        clock: Arc::new(FixedClock),
        betas: BetaPolicy::new([]),
        estimate_margin_permille: 100,
    };
    let skills = SkillsDeps {
        http: http(),
        global_policy: loopback(),
        clock: Arc::new(FixedClock),
        ids: Arc::new(Ulids),
    };
    let openai = OpenAiDeps {
        http: http(),
        global_policy: loopback(),
        sockets: sockets(),
        prices: Arc::new(RealCatalog),
        clock: Arc::new(FixedClock),
        ids: Arc::new(Ulids),
    };
    let bedrock = BedrockDeps {
        http: http(),
        global_policy: loopback(),
        prices: Arc::new(RealCatalog),
        clock: Arc::new(FixedClock),
        ids: Arc::new(Ulids),
        estimate_margin_permille: 0,
    };
    [
        litellm_infra_providers_native::all(ollama_deps(), cohere_deps(), rest_deps()),
        litellm_infra_providers_media::all(riva_deps()),
        litellm_infra_providers_agents::all(agents_deps()),
        litellm_infra_providers_anthropic::all(anthropic, skills),
        litellm_infra_providers_openai::all(&deps, openai).unwrap(),
        litellm_infra_providers_google::all(google, google_native, Arc::new(NoBetaPlacements)),
        litellm_infra_providers_aws::all(bedrock, Arc::new(NoBetaPlacements)).unwrap(),
        litellm_infra_providers_azure_ai::all(&deps, Arc::new(NoBetaPlacements)).unwrap(),
    ]
    .concat()
}

pub(super) fn builtin_specs() -> SpecSet {
    SpecSet::builtin(&builtin_names(), &litellm_infra_providers_openai::QUIRKS).unwrap()
}

fn ids(registry: &ProviderRegistry) -> BTreeSet<String> {
    registry.ids().map(|id| id.0.clone()).collect()
}

#[test]
fn the_family_crates_register_every_native_provider_and_every_compat_spec() {
    let specs = builtin_specs();
    let registry = ProviderRegistry::new(every_family(&specs)).unwrap();
    let native = [
        litellm_infra_providers_agents::a2a::PROVIDER_ID,
        litellm_infra_providers_agents::platforms::LANGGRAPH_ID,
        litellm_infra_providers_agents::platforms::LANGFLOW_ID,
        litellm_infra_providers_agents::platforms::DATABRICKS_AGENT_ID,
        litellm_infra_providers_agents::microsoft_365_copilot::PROVIDER_ID,
        litellm_infra_providers_native::ollama::PROVIDER_ID,
        litellm_infra_providers_native::manus::PROVIDER_ID,
        litellm_infra_providers_native::cohere::PROVIDER_ID,
        litellm_infra_providers_native::petals::PROVIDER_ID,
        litellm_infra_providers_native::reducto::PROVIDER_ID,
        litellm_infra_providers_native::replicate::PROVIDER_ID,
        litellm_infra_providers_native::triton::PROVIDER_ID,
        litellm_infra_providers_native::nlp_cloud::PROVIDER_ID,
        litellm_infra_providers_native::predibase::PROVIDER_ID,
        litellm_infra_providers_native::oci::PROVIDER_ID,
        litellm_infra_providers_native::sagemaker::PROVIDER_ID,
        litellm_infra_providers_native::sap::PROVIDER_ID,
        litellm_infra_providers_native::scaledown::PROVIDER_ID,
        litellm_infra_providers_native::watsonx::PROVIDER_ID,
        litellm_infra_providers_native::watsonx::TEXT_PROVIDER_ID,
        litellm_infra_providers_native::gigachat::PROVIDER_ID,
        litellm_infra_providers_media::riva::PROVIDER_ID,
        litellm_infra_providers_anthropic::PROVIDER_ID,
        litellm_infra_providers_anthropic::text::PROVIDER_ID,
        litellm_infra_providers_openai::OPENAI_ID,
        litellm_infra_providers_openai::AZURE_ID,
        litellm_infra_providers_openai::PG_VECTOR_ID,
        litellm_infra_providers_google::gemini::PROVIDER_ID,
        litellm_infra_providers_google::vertex::PROVIDER_ID,
        litellm_infra_providers_google::agent_engine::PROVIDER_ID,
        litellm_infra_providers_aws::PROVIDER_ID,
        litellm_infra_providers_aws::POLLY_ID,
        litellm_infra_providers_aws::DECIDER_ID,
        litellm_infra_providers_aws::AGENTCORE_ID,
        litellm_infra_providers_aws::TEXTRACT_ID,
        litellm_infra_providers_aws::SAGEMAKER_CHAT_ID,
        litellm_infra_providers_aws::SAGEMAKER_NOVA_ID,
        litellm_infra_providers_aws::S3_VECTORS_ID,
        litellm_infra_providers_azure_ai::PROVIDER_ID,
        litellm_infra_providers_azure_ai::agents::PROVIDER_ID,
        litellm_infra_providers_azure_ai::bing_grounding::PROVIDER_ID,
    ];
    let compat = specs.iter().map(|spec| spec.spec().id.as_str());
    let expected: BTreeSet<String> = native
        .into_iter()
        .chain(compat)
        .map(str::to_owned)
        .collect();
    assert!(expected.len() > native.len());
    assert_eq!(ids(&registry), expected);
}

/// What the console lists a provider by: its vendor's name, never only the id the gateway keys it by.
#[test]
fn every_provider_offers_a_name_and_a_compat_one_what_its_spec_says() {
    let specs = builtin_specs();
    let registry = server_registry();
    let mut unnamed = Vec::new();
    for id in registry.ids() {
        let offer = registry.get(id).unwrap().provider().offer();
        match specs.iter().find(|spec| spec.spec().id == id.0) {
            Some(spec) => {
                let named = spec.spec().display_name.as_ref();
                assert_eq!(Some(&offer.display_name), named, "{id}");
                let own = spec.deployment_base_url(None).ok().map(String::from);
                assert_eq!(offer.base_url, own, "{id}");
            }
            None if offer.display_name == id.0 => unnamed.push(id.0.clone()),
            None => {}
        }
    }
    assert_eq!(unnamed, Vec::<String>::new());
}

/// An address is offered only where every customer calls the same one, and as the adapter joins its
/// paths to it. Azure's spec holds a placeholder and Bedrock's address is of one region.
#[test]
fn a_native_provider_offers_an_address_only_when_every_customer_calls_the_same() {
    let specs = builtin_specs();
    let registry = server_registry();
    let offered: BTreeMap<String, String> = registry
        .ids()
        .filter(|id| !specs.iter().any(|spec| spec.spec().id == id.0))
        .filter_map(|id| {
            let address = registry.get(id)?.provider().offer().base_url?;
            Some((id.0.clone(), address))
        })
        .collect();
    let expected = [
        ("anthropic", "https://api.anthropic.com"),
        ("anthropic_text", "https://api.anthropic.com"),
        ("cohere", "https://api.cohere.com"),
        ("gemini", "https://generativelanguage.googleapis.com"),
        ("gigachat", "https://gigachat.devices.sberbank.ru/api/v1"),
        ("manus", "https://api.manus.im"),
        ("nlp_cloud", "https://api.nlpcloud.io/v1"),
        ("openai", "https://api.openai.com/v1"),
        ("predibase", "https://serving.app.predibase.com"),
    ]
    .map(|(id, address)| (id.to_owned(), address.to_owned()));
    assert_eq!(offered, BTreeMap::from(expected));
}

fn assembled() -> ProviderRegistry {
    ProviderRegistry::new(every_family(&builtin_specs())).unwrap()
}

fn ports_of(registry: &ProviderRegistry, id: &str) -> ProviderPorts {
    registry.get(&ProviderId(id.to_owned())).unwrap().clone()
}

#[test]
fn openai_and_azure_serve_chat_and_their_endpoint_families() {
    let registry = assembled();
    for id in [
        litellm_infra_providers_openai::OPENAI_ID,
        litellm_infra_providers_openai::AZURE_ID,
    ] {
        let ports = ports_of(&registry, id);
        assert!(ports.chat.is_some(), "{id} chat");
        assert!(ports.families.images.is_some(), "{id} images");
    }
}

#[test]
fn anthropic_serves_messages_and_skills_and_gemini_its_generate_content() {
    let registry = assembled();
    let anthropic = ports_of(&registry, litellm_infra_providers_anthropic::PROVIDER_ID);
    assert!(anthropic.messages.is_some());
    assert!(anthropic.families.skills.is_some());
    let gemini = ports_of(
        &registry,
        litellm_infra_providers_google::gemini::PROVIDER_ID,
    );
    assert!(gemini.chat.is_some());
    assert!(gemini.families.gemini_generate.is_some());
}

struct Another;

impl Provider for Another {
    fn id(&self) -> ProviderId {
        ProviderId("another_native".to_owned())
    }

    fn capabilities(&self, _: &DeploymentView<'_>) -> Capabilities {
        litellm_test_suite::stubs::no_capabilities()
    }
}

impl CostBoundProvider for Another {
    fn bound(
        &self,
        _: &DeploymentView<'_>,
        _: &FrozenRequest,
        _: &PriceVersion,
    ) -> Result<UpperBound, Unboundable> {
        Err(Unboundable {
            unit: "requests",
            reason: "missing_input",
        })
    }
}

#[test]
fn a_second_native_adapter_registers_without_touching_server_providers() {
    let mut ports = litellm_infra_providers_native::all(ollama_deps(), cohere_deps(), rest_deps());
    ports.push(ProviderPorts {
        chat: None,
        messages: None,
        responses: None,
        completions: None,
        embeddings: None,
        count_tokens: None,
        models: None,
        families: Default::default(),
        bound: Arc::new(Another),
    });
    let registry = ProviderRegistry::new(ports).unwrap();
    assert_eq!(
        ids(&registry),
        BTreeSet::from([
            litellm_infra_providers_native::ollama::PROVIDER_ID.to_owned(),
            litellm_infra_providers_native::cohere::PROVIDER_ID.to_owned(),
            litellm_infra_providers_native::manus::PROVIDER_ID.to_owned(),
            litellm_infra_providers_native::petals::PROVIDER_ID.to_owned(),
            litellm_infra_providers_native::replicate::PROVIDER_ID.to_owned(),
            litellm_infra_providers_native::triton::PROVIDER_ID.to_owned(),
            litellm_infra_providers_native::nlp_cloud::PROVIDER_ID.to_owned(),
            litellm_infra_providers_native::predibase::PROVIDER_ID.to_owned(),
            litellm_infra_providers_native::oci::PROVIDER_ID.to_owned(),
            litellm_infra_providers_native::sagemaker::PROVIDER_ID.to_owned(),
            litellm_infra_providers_native::sap::PROVIDER_ID.to_owned(),
            litellm_infra_providers_native::scaledown::PROVIDER_ID.to_owned(),
            litellm_infra_providers_native::watsonx::PROVIDER_ID.to_owned(),
            litellm_infra_providers_native::watsonx::TEXT_PROVIDER_ID.to_owned(),
            litellm_infra_providers_native::gigachat::PROVIDER_ID.to_owned(),
            litellm_infra_providers_native::reducto::PROVIDER_ID.to_owned(),
            "another_native".to_owned(),
        ])
    );
    assert!(
        registry
            .get(&ProviderId("another_native".to_owned()))
            .is_some()
    );
}

#[test]
fn every_declared_alias_resolves_to_the_adapter_it_stands_for() {
    use litellm_app::providers::aliases::{AliasTable, Declared, builtin_aliases};
    let specs = builtin_specs();
    let from_specs = specs.iter().map(|spec| Declared {
        provider: ProviderId(spec.spec().id.clone()),
        aliases: spec.spec().aliases.clone(),
        variants: Default::default(),
    });
    let table = AliasTable::from_adapters(builtin_aliases().into_iter().chain(from_specs)).unwrap();
    let registry = assembled().with_aliases(table.providers()).unwrap();
    let expected = [
        ("aiohttp_openai", litellm_infra_providers_openai::OPENAI_ID),
        (
            "text-completion-openai",
            litellm_infra_providers_openai::OPENAI_ID,
        ),
        ("azure_text", litellm_infra_providers_openai::AZURE_ID),
        (
            "cohere_chat",
            litellm_infra_providers_native::cohere::PROVIDER_ID,
        ),
        (
            "ollama_chat",
            litellm_infra_providers_native::ollama::PROVIDER_ID,
        ),
        ("vllm", "hosted_vllm"),
        ("ai21_chat", "ai21"),
        ("custom_openai", "openai_like"),
        (
            litellm_infra_providers_azure_ai::agents::ALIAS,
            litellm_infra_providers_azure_ai::agents::PROVIDER_ID,
        ),
        (
            litellm_infra_providers_google::agent_engine::ALIAS,
            litellm_infra_providers_google::agent_engine::PROVIDER_ID,
        ),
    ];
    for (alias, id) in expected {
        let ports = registry.resolve(alias).unwrap();
        assert_eq!(ports.provider().id(), ProviderId(id.to_owned()), "{alias}");
        assert!(
            registry.get(&ProviderId(alias.to_owned())).is_none(),
            "{alias}"
        );
    }
}

// ---- What each provider declares of its stored credentials and its deployment parameters ----

/// `kind`, with `*` after a key that is an access token and the allowed values of a payload field.
fn said_offer(offer: &CredentialOffer) -> String {
    let token = if offer.access_token { "*" } else { "" };
    let choices: String = offer
        .choices
        .iter()
        .map(|(field, values)| format!("[{field}={}]", values.join("|")))
        .collect();
    format!("{}{token}{choices}", offer.kind.name())
}

fn said_field(field: &DeploymentField) -> String {
    let input = match &field.input {
        ParamInput::Text => String::new(),
        ParamInput::Long => "[long]".to_owned(),
        ParamInput::Choice(options) => format!("[{}]", options.join("|")),
    };
    let need = format!("{:?}", field.need).to_lowercase();
    format!("{}{input}:{need}", field.name)
}

fn provider<'a>(registry: &'a ProviderRegistry, id: &str) -> &'a dyn Provider {
    registry.get(&ProviderId(id.to_owned())).unwrap().provider()
}

/// The credentials of every provider that takes anything but a plain key, as the vendors document
/// them. A provider missing here is one of a plain key.
const CREDENTIALS: &[(&str, &str)] = &[
    ("bedrock", "aws api_key"),
    ("agentcore", "aws api_key*"),
    ("strands_decider", "aws api_key*"),
    ("aws_polly", "aws"),
    ("aws_textract", "aws"),
    ("sagemaker", "aws"),
    ("sagemaker_chat", "aws"),
    ("sagemaker_nova", "aws"),
    ("s3_vectors", "aws"),
    ("opensearch", "aws"),
    ("azure", "azure_api_key azure_client_secret"),
    ("azure_ai", "azure_api_key azure_client_secret"),
    ("bing_grounding", "azure_api_key azure_client_secret"),
    ("azure_ai_agents", "azure_client_secret api_key*"),
    ("vertex_ai", "gcp_service_account"),
    ("vertex_ai_agent_engine", "gcp_service_account"),
    ("oci", "oci_api_key"),
    ("gdc", "gdch_service_account api_key*"),
    ("sap", "oauth_client_credentials api_key*"),
    (
        "gigachat",
        "oauth_client_credentials[scope=GIGACHAT_API_PERS|GIGACHAT_API_B2B|GIGACHAT_API_CORP] api_key*",
    ),
    ("watsonx", "ibm_iam api_key*"),
    ("watsonx_text", "ibm_iam api_key*"),
    ("databricks", "databricks_oauth api_key"),
    ("databricks_agent", "databricks_oauth api_key"),
    ("anthropic", "api_key workload_identity[provider=anthropic]"),
    ("openai", "api_key workload_identity[provider=openai]"),
    ("chatgpt", "oauth_device"),
    ("github_copilot", "oauth_device"),
    ("microsoft_365_copilot", ""),
    ("petals", ""),
    ("docker_model_runner", ""),
    ("duckduckgo", ""),
];

#[test]
fn every_provider_declares_the_credentials_its_vendor_takes_and_the_rest_a_plain_key() {
    let registry = server_registry();
    let expected: BTreeMap<&str, &str> = CREDENTIALS.iter().copied().collect();
    for id in expected.keys() {
        assert!(
            registry.get(&ProviderId((*id).to_owned())).is_some(),
            "{id}"
        );
    }
    for id in registry.ids() {
        let said: Vec<String> = registry
            .get(id)
            .unwrap()
            .provider()
            .credentials()
            .iter()
            .map(said_offer)
            .collect();
        let named = expected.get(id.0.as_str()).copied().unwrap_or("api_key");
        assert_eq!(said.join(" "), named, "{id}");
    }
}

/// The parameters of every provider that has some. A provider missing here declares none.
const PARAMETERS: &[(&str, &str)] = &[
    (
        "vertex_ai",
        "project:required location:required gcs_bucket:feature vector_store_id:feature \
         publisher:optional ranking_location[global|us|eu]:optional vertex_engine_id:optional \
         vertex_collection_id:optional",
    ),
    (
        "vertex_ai_agent_engine",
        "project:required location:required",
    ),
    (
        "oci",
        "compartment_id:required serving_mode[ON_DEMAND|DEDICATED]:optional endpoint_id:optional",
    ),
    (
        "watsonx",
        "project_id:conditional space_id:conditional api_version:optional",
    ),
    (
        "watsonx_text",
        "project_id:conditional space_id:conditional api_version:optional",
    ),
    ("predibase", "tenant_id:required"),
    ("reducto", "settings_model[r-1|r-1-mini|legacy]:required"),
    ("strands_decider", "runtime_arn:required region:optional"),
    (
        "microsoft_365_copilot",
        "mcp_server:required time_zone:optional",
    ),
    (
        "milvus",
        "vector_store_id:required embedding_model:required milvus_anns_field:required \
         milvus_text_field:required milvus_db_name:optional milvus_partition_names:optional",
    ),
    (
        "mongodb",
        "vector_store_id:required embedding_model:required mongodb_database:required \
         mongodb_collection:required mongodb_text_field:optional mongodb_embedding_field:optional",
    ),
    (
        "valkey",
        "vector_store_id:required embedding_model:required valkey_text_field:optional \
         valkey_embedding_field:optional",
    ),
    (
        "s3_vectors",
        "vector_store_id:required embedding_model:required region:required \
         vector_bucket_name:conditional",
    ),
    (
        "opensearch",
        "vector_store_id:required embedding_model:required region:conditional \
         opensearch_text_field:optional opensearch_embedding_field:optional",
    ),
    (
        "bedrock",
        "region:conditional s3_bucket_name:feature role_arn:feature vector_store_id:feature \
         publisher:optional",
    ),
    ("agentcore", "region:conditional"),
    ("aws_polly", "region:conditional"),
    ("aws_textract", "region:conditional"),
    ("sagemaker", "region:conditional"),
    (
        "sagemaker_chat",
        "region:conditional inference_component:optional",
    ),
    (
        "sagemaker_nova",
        "region:conditional inference_component:optional",
    ),
    (
        "azure",
        "api_version:optional responses_api_version:optional",
    ),
    (
        "azure_ai",
        "vector_store_id:feature embedding_model:feature api_version:optional \
         images_api_version:optional responses_api_version:optional \
         azure_search_vector_field:optional",
    ),
    ("azure_ai_agents", "api_version:optional"),
    ("anthropic", "anthropic_version:optional"),
    ("sap", "resource_group:optional"),
    ("gigachat", "ca_pem[long]:optional"),
    ("azure_speech", "region:optional"),
    ("nvidia_riva", "nvcf_function_id:optional"),
    ("fireworks_ai", "account_id:feature"),
    ("huggingface", "task[feature-extraction]:feature"),
];

#[test]
fn every_provider_declares_the_parameters_that_say_where_its_calls_go() {
    let registry = server_registry();
    let expected: BTreeMap<&str, &str> = PARAMETERS.iter().copied().collect();
    for id in expected.keys() {
        assert!(
            registry.get(&ProviderId((*id).to_owned())).is_some(),
            "{id}"
        );
    }
    for id in registry.ids() {
        let fields = registry.get(id).unwrap().provider().deployment_fields();
        let said: Vec<String> = fields.iter().map(said_field).collect();
        let named = expected.get(id.0.as_str()).copied().unwrap_or("");
        assert_eq!(said.join(" "), named, "{id}");
    }
}

/// A stored key is offered only where the adapter can send one.
#[test]
fn a_provider_that_declares_a_key_can_send_one() {
    let registry = server_registry();
    for id in registry.ids() {
        let adapter = registry.get(id).unwrap().provider();
        let declared = CredentialOffer::takes(&adapter.credentials(), CredentialKind::ApiKey);
        if declared {
            let sent = adapter.credentials_for(&SecretValue::new(SECRET));
            assert!(sent.is_some(), "{id}");
        }
    }
}

/// Whose Entra ID token is sent to a provider is named beside the adapters: it is of exactly the ones
/// that declare the kind.
#[test]
fn an_entra_id_token_has_a_scope_for_the_providers_that_declare_one() {
    let registry = server_registry();
    for id in registry.ids() {
        let offers = registry.get(id).unwrap().provider().credentials();
        assert_eq!(
            litellm_infra_providers_azure_ai::ad_scope(&id.0).is_some(),
            CredentialOffer::takes(&offers, CredentialKind::AzureClientSecret),
            "{id}"
        );
    }
}

// ---- What a deployment lacks ----

type Pairs = &'static [(&'static str, &'static str)];

fn deployment(id: &str, base: &str, model: &str, pairs: &[(&str, &str)]) -> Target {
    let params = DeploymentParams {
        provider: pairs
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect(),
        // A provider of text prompts renders the messages by it.
        prompt_template: Some(PromptTemplate {
            roles: BTreeMap::new(),
            initial_prompt_value: String::new(),
            final_prompt_value: String::new(),
            bos_token: String::new(),
            eos_token: String::new(),
        }),
        ..DeploymentParams::default()
    };
    Target::owned(id, base, model, None, params)
}

/// An address that says no region: a VPC endpoint, or the placeholder of a cluster service.
const OWN: &str = "https://model.internal.example";
const ARN: &str = "arn:aws:bedrock:eu-west-1::foundation-model/anthropic.claude-3-haiku";
const RUNTIME: &str = "arn:aws:bedrock-agentcore:eu-west-1:123456789012:runtime/agent-abc";
const AWS: Option<CredentialKind> = Some(CredentialKind::Aws);
const KEY: Option<CredentialKind> = Some(CredentialKind::ApiKey);
const STORE: Pairs = &[("vector_store_id", "idx"), ("embedding_model", "embedder")];

struct Lack {
    provider: &'static str,
    base: &'static str,
    model: &'static str,
    params: Pairs,
    credential: Option<CredentialKind>,
    missing: &'static [&'static str],
}

fn lack(provider: &'static str, base: &'static str, model: &'static str) -> Lack {
    Lack {
        provider,
        base,
        model,
        params: &[],
        credential: AWS,
        missing: &[],
    }
}

impl Lack {
    fn with(self, params: Pairs) -> Lack {
        Lack { params, ..self }
    }

    fn by(self, credential: Option<CredentialKind>) -> Lack {
        Lack { credential, ..self }
    }

    fn misses(self, missing: &'static [&'static str]) -> Lack {
        Lack { missing, ..self }
    }
}

fn check(cases: Vec<Lack>) {
    let registry = server_registry();
    for case in cases {
        let target = deployment(case.provider, case.base, case.model, case.params);
        let missing =
            provider(&registry, case.provider).missing_fields(&target.view(), case.credential);
        assert_eq!(
            missing, case.missing,
            "{} {} {} {:?} {:?}",
            case.provider, case.base, case.model, case.params, case.credential
        );
    }
}

/// Bedrock reads the region of a call from the parameter, the official host or the model's ARN, and
/// only a signed call has one. The model of a wildcard group may be an ARN.
#[test]
fn bedrock_and_agentcore_lack_a_region_only_when_a_signed_call_cannot_tell_it() {
    let runtime = "https://bedrock-runtime.us-east-1.amazonaws.com";
    let gateway = "https://gw-1.gateway.bedrock-agentcore.us-east-1.amazonaws.com";
    check(vec![
        lack("bedrock", OWN, "claude").misses(&["region"]),
        lack("bedrock", OWN, "claude")
            .with(&[("region", " ")])
            .misses(&["region"]),
        lack("bedrock", OWN, "claude").with(&[("region", "eu-west-1")]),
        lack("bedrock", runtime, "claude"),
        lack("bedrock", OWN, ARN),
        lack("bedrock", OWN, "{capture}"),
        lack("bedrock", OWN, "claude").by(KEY),
        lack("bedrock", OWN, "claude").by(None),
        lack("agentcore", OWN, "agent").misses(&["region"]),
        lack("agentcore", OWN, RUNTIME),
        lack("agentcore", gateway, "agent"),
        lack("agentcore", OWN, "{capture}"),
        lack("agentcore", OWN, "agent").by(KEY),
        lack("strands_decider", OWN, "m").misses(&["runtime_arn"]),
        lack("strands_decider", OWN, "m").with(&[("runtime_arn", RUNTIME)]),
    ]);
}

/// The other AWS services name no region in a model, so a wildcard group says nothing for them, and
/// every call of theirs is signed whatever the deployment carries.
#[test]
fn the_signed_services_lack_a_region_unless_the_official_host_says_it() {
    let official = [
        ("aws_polly", "https://polly.us-east-1.amazonaws.com"),
        ("aws_textract", "https://textract.us-east-1.amazonaws.com"),
        (
            "sagemaker",
            "https://runtime.sagemaker.us-east-1.amazonaws.com",
        ),
        (
            "sagemaker_chat",
            "https://runtime.sagemaker.us-east-1.amazonaws.com",
        ),
        (
            "sagemaker_nova",
            "https://runtime.sagemaker.us-east-1.amazonaws.com",
        ),
    ];
    let cases = official.into_iter().flat_map(|(id, host)| {
        [
            lack(id, OWN, "m").misses(&["region"]),
            lack(id, OWN, "{capture}").misses(&["region"]),
            lack(id, OWN, "m").by(None).misses(&["region"]),
            lack(id, OWN, "m").with(&[("region", "eu-west-1")]),
            lack(id, host, "m"),
        ]
    });
    check(cases.collect());
}

#[test]
fn the_vector_stores_lack_what_registering_or_searching_them_needs() {
    let aws = "https://search-docs-abc.us-east-1.es.amazonaws.com";
    check(vec![
        lack("opensearch", OWN, "m").with(STORE).misses(&["region"]),
        lack("opensearch", aws, "m").with(STORE),
        lack("opensearch", aws, "m").misses(&["vector_store_id", "embedding_model"]),
        lack("s3_vectors", OWN, "m")
            .with(STORE)
            .misses(&["region", "vector_bucket_name"]),
        lack("s3_vectors", OWN, "m").with(&[
            ("vector_store_id", "bucket:idx"),
            ("embedding_model", "embedder"),
            ("region", "eu-west-1"),
        ]),
        lack("s3_vectors", OWN, "m").misses(&["vector_store_id", "embedding_model", "region"]),
        lack("milvus", OWN, "m")
            .with(STORE)
            .misses(&["milvus_anns_field", "milvus_text_field"]),
        lack("mongodb", OWN, "m")
            .with(STORE)
            .misses(&["mongodb_database", "mongodb_collection"]),
        lack("valkey", OWN, "m").misses(&["vector_store_id", "embedding_model"]),
        lack("valkey", OWN, "m").with(STORE),
    ]);
}

#[test]
fn watsonx_lacks_a_project_unless_a_space_or_a_deployed_model_says_where_a_call_runs() {
    let cases = ["watsonx", "watsonx_text"].into_iter().flat_map(|id| {
        [
            lack(id, OWN, "ibm/granite").misses(&["project_id"]),
            lack(id, OWN, "ibm/granite").with(&[("project_id", "p")]),
            lack(id, OWN, "ibm/granite").with(&[("space_id", "s")]),
            lack(id, OWN, "deployment/d-1"),
            lack(id, OWN, "{capture}"),
        ]
    });
    check(cases.collect());
}

/// watsonx refuses a call for a parameter that is set to nothing, even one it could do without.
#[test]
fn watsonx_names_a_parameter_that_is_set_to_nothing() {
    let cases = ["watsonx", "watsonx_text"].into_iter().flat_map(|id| {
        [
            lack(id, OWN, "ibm/granite")
                .with(&[("project_id", ""), ("space_id", "s")])
                .misses(&["project_id"]),
            lack(id, OWN, "ibm/granite")
                .with(&[("project_id", "p"), ("space_id", "")])
                .misses(&["space_id"]),
            lack(id, OWN, "ibm/granite")
                .with(&[("project_id", ""), ("space_id", "")])
                .misses(&["project_id"]),
            lack(id, OWN, "ibm/granite")
                .with(&[("project_id", "p"), ("api_version", "")])
                .misses(&["api_version"]),
            // A deployed model is called without the first two.
            lack(id, OWN, "deployment/d-1").with(&[("project_id", ""), ("space_id", "")]),
            lack(id, OWN, "deployment/d-1")
                .with(&[("api_version", "")])
                .misses(&["api_version"]),
        ]
    });
    check(cases.collect());
}

#[test]
fn each_required_parameter_is_missing_until_the_deployment_sets_it() {
    let registry = server_registry();
    for id in registry.ids() {
        let adapter = registry.get(id).unwrap().provider();
        let required: Vec<&str> = adapter
            .deployment_fields()
            .iter()
            .filter(|field| field.need == Need::Required)
            .map(|field| field.name)
            .collect();
        for left_out in &required {
            let set: Vec<(&str, &str)> = required
                .iter()
                .filter(|name| *name != left_out)
                .map(|name| (*name, "bucket:x"))
                .collect();
            let target = deployment(&id.0, OWN, "m", &set);
            let missing = adapter.missing_fields(&target.view(), None);
            assert!(missing.contains(left_out), "{id} {left_out}: {missing:?}");
        }
        let all: Vec<(&str, &str)> = required.iter().map(|name| (*name, "bucket:x")).collect();
        let target = deployment(&id.0, OWN, "m", &all);
        let missing = adapter.missing_fields(&target.view(), None);
        assert!(
            required.iter().all(|name| !missing.contains(name)),
            "{id}: {missing:?}"
        );
    }
}

// ---- The declarations against the calls themselves ----

/// Signs for AWS and OCI with nothing, so that a call which gets as far as a signature is sent.
struct Signs;

impl AwsCredentials for Signs {
    fn sign<'a>(
        &'a self,
        _: &'a mut ::http::Request<Bytes>,
        _: &'a str,
        _: &'a str,
        _: SystemTime,
    ) -> BoxFuture<'a, Result<(), SigningError>> {
        Box::pin(std::future::ready(Ok(())))
    }

    fn session_keys(&self) -> BoxFuture<'_, Result<AwsSessionKeys, SigningError>> {
        Box::pin(std::future::ready(Err(SigningError(
            "the test signer only signs".to_owned(),
        ))))
    }
}

impl OciSigner for Signs {
    fn sign(&self, _: &mut ::http::Request<Bytes>) -> Result<(), SigningError> {
        Ok(())
    }
}

fn aws() -> ResolvedCredentials {
    ResolvedCredentials::AwsSigV4(Arc::new(Signs))
}

/// Which operation of a provider reads its parameters.
#[derive(Clone, Copy)]
enum Operation {
    Chat,
    Speech,
    Ocr,
    Decide,
    Search,
    /// Registers the store the deployment names.
    Register,
    SearchByVector,
}

const PNG: &str = "data:image/png;base64,iVBORw0KGgo=";

/// One call of `operation` to `target`; the answer itself is of no interest.
async fn attempt(
    ports: &ProviderPorts,
    operation: Operation,
    target: &Target,
    credentials: &ResolvedCredentials,
) -> Result<(), UpstreamError> {
    let view = target.view();
    let span = tracing::Span::none();
    let families = &ports.families;
    match operation {
        Operation::Chat => {
            let request = serde_json::from_value(json!({
                "model": "m", "messages": [{"role": "user", "content": "hi"}],
            }))
            .unwrap();
            let chat = ports.chat.as_ref().unwrap();
            chat.chat(call(request, &view, credentials, &span)).await?;
        }
        Operation::Speech => {
            let request =
                serde_json::from_value(json!({"model": "m", "input": "hi", "voice": "Joanna"}))
                    .unwrap();
            let audio = families.audio.as_ref().unwrap();
            audio
                .speech(call(request, &view, credentials, &span))
                .await?;
        }
        Operation::Ocr => {
            let request = serde_json::from_value(json!({
                "model": "m", "document": {"type": "image_url", "image_url": PNG},
            }))
            .unwrap();
            let ocr = families.ocr.as_ref().unwrap();
            ocr.ocr(call(request, &view, credentials, &span)).await?;
        }
        Operation::Decide => {
            use litellm_domain::decisions::systemone;
            let request = systemone::parse(&json!({
                "state": "the ticket",
                "questions": {"urgent": {"type": "noul", "instructions": "Is it urgent?"}},
            }))
            .unwrap();
            let decisions = families.decisions.as_ref().unwrap();
            let request = litellm_ports::decisions::DecisionsCall {
                request: systemone::to_ir(&request),
            };
            decisions
                .decide(call(request, &view, credentials, &span))
                .await?;
        }
        Operation::Search => {
            let request = serde_json::from_value(json!({"query": "q"})).unwrap();
            let search = families.search.as_ref().unwrap();
            search
                .search(call(request, &view, credentials, &span))
                .await?;
        }
        Operation::Register => {
            let request = serde_json::from_value(json!({"name": "Docs"})).unwrap();
            let stores = families.vector_stores.as_ref().unwrap();
            stores
                .create_on(call(request, &view, credentials, &span))
                .await?;
        }
        Operation::SearchByVector => {
            let query = VectorQuery {
                request: serde_json::from_value(json!({"query": "q"})).unwrap(),
                text: "q".to_owned(),
                vector: vec![0.25, -0.5],
            };
            let store = ProviderResourceRef::new("idx");
            let stores = families.vector_stores.as_ref().unwrap();
            stores
                .search_vector_on(&store, call(query, &view, credentials, &span))
                .await?;
        }
    }
    Ok(())
}

struct Probe {
    provider: &'static str,
    operation: Operation,
    model: &'static str,
    credentials: fn() -> ResolvedCredentials,
    /// The parameters with which a call is made.
    params: Pairs,
    /// The ones without which it is refused.
    needed: &'static [&'static str],
}

fn gcp() -> ResolvedCredentials {
    ResolvedCredentials::GcpToken(SecretValue::new(SECRET))
}

fn oci() -> ResolvedCredentials {
    ResolvedCredentials::OciSignature(Arc::new(Signs))
}

/// Every provider with a parameter that is required, always or on a condition. The parameter of
/// `microsoft_365_copilot` is read by the server's source of delegated tokens, not by the adapter.
fn probes() -> Vec<Probe> {
    use Operation::{Chat, Decide, Ocr, Register, Search, SearchByVector, Speech};
    const REGION: Pairs = &[("region", "eu-west-1")];
    const PLACE: Pairs = &[("project", "p-1"), ("location", "us-central1")];
    const NAMED: Pairs = &[
        ("vector_store_id", "idx"),
        ("embedding_model", "embedder"),
        ("region", "eu-west-1"),
        ("vector_bucket_name", "bucket"),
    ];
    const MILVUS: Pairs = &[
        ("vector_store_id", "idx"),
        ("embedding_model", "embedder"),
        ("milvus_anns_field", "vec"),
        ("milvus_text_field", "body"),
    ];
    const MONGODB: Pairs = &[
        ("vector_store_id", "idx"),
        ("embedding_model", "embedder"),
        ("mongodb_database", "rag"),
        ("mongodb_collection", "docs"),
    ];
    let probe = |provider, operation, model, credentials, params, needed| Probe {
        provider,
        operation,
        model,
        credentials,
        params,
        needed,
    };
    let signed =
        |provider, operation, model| probe(provider, operation, model, aws, REGION, &["region"]);
    vec![
        probe(
            "vertex_ai",
            Chat,
            "gemini-2.5-flash",
            gcp,
            PLACE,
            &["project", "location"],
        ),
        probe(
            "vertex_ai_agent_engine",
            Chat,
            "123",
            gcp,
            PLACE,
            &["project", "location"],
        ),
        probe(
            "oci",
            Chat,
            "meta.llama-3.3-70b",
            oci,
            &[("compartment_id", "c")],
            &["compartment_id"],
        ),
        probe(
            "watsonx",
            Chat,
            "ibm/granite",
            bearer,
            &[("project_id", "p")],
            &["project_id"],
        ),
        probe(
            "watsonx_text",
            Chat,
            "ibm/granite",
            bearer,
            &[("space_id", "s")],
            &["space_id"],
        ),
        probe(
            "predibase",
            Chat,
            "llama",
            bearer,
            // The caller, or the deployment for it, says where a generation stops.
            &[("tenant_id", "t"), ("default_max_tokens", "8")],
            &["tenant_id"],
        ),
        probe(
            "reducto",
            Ocr,
            "m",
            bearer,
            &[("settings_model", "r-1")],
            &["settings_model"],
        ),
        probe(
            "strands_decider",
            Decide,
            "m",
            aws,
            &[("runtime_arn", RUNTIME)],
            &["runtime_arn"],
        ),
        probe(
            "bedrock",
            Chat,
            "anthropic.claude-3-haiku-20240307-v1:0",
            aws,
            REGION,
            &["region"],
        ),
        // The chat of a runtime has the region of its ARN.
        signed("agentcore", Search, "m"),
        signed("aws_polly", Speech, "neural"),
        signed("aws_textract", Ocr, "detect-document-text"),
        signed("sagemaker", Chat, "m"),
        signed("sagemaker_chat", Chat, "m"),
        signed("sagemaker_nova", Chat, "m"),
        probe(
            "s3_vectors",
            Register,
            "m",
            aws,
            NAMED,
            &["vector_store_id", "embedding_model"],
        ),
        probe(
            "s3_vectors",
            SearchByVector,
            "m",
            aws,
            NAMED,
            &["region", "vector_bucket_name"],
        ),
        probe(
            "opensearch",
            Register,
            "m",
            aws,
            NAMED,
            &["vector_store_id", "embedding_model"],
        ),
        probe("opensearch", SearchByVector, "m", aws, NAMED, &["region"]),
        probe(
            "milvus",
            Register,
            "m",
            bearer,
            MILVUS,
            &[
                "vector_store_id",
                "embedding_model",
                "milvus_anns_field",
                "milvus_text_field",
            ],
        ),
        probe(
            "mongodb",
            Register,
            "m",
            bearer,
            MONGODB,
            &[
                "vector_store_id",
                "embedding_model",
                "mongodb_database",
                "mongodb_collection",
            ],
        ),
        probe(
            "valkey",
            Register,
            "m",
            bearer,
            STORE,
            &["vector_store_id", "embedding_model"],
        ),
    ]
}

/// A parameter is declared to be required exactly because a call without it is refused before a byte
/// of it is sent, and one with all of them is not.
#[tokio::test]
async fn a_call_is_refused_unsent_without_a_required_parameter_and_made_with_all() {
    let registry = server_registry();
    let mut wrong: Vec<String> = Vec::new();
    for probe in probes() {
        let ports = ports_of(&registry, probe.provider);
        let credentials = (probe.credentials)();
        for left_out in probe.needed {
            let server = RecordingServer::start().await.unwrap();
            let set: Vec<(&str, &str)> = probe
                .params
                .iter()
                .filter(|(name, _)| name != left_out)
                .copied()
                .collect();
            let target = deployment(probe.provider, &server.base_url(), probe.model, &set);
            let made = attempt(&ports, probe.operation, &target, &credentials).await;
            let unsent = made.as_ref().is_err_and(|error| !error.sent);
            if !unsent || !server.requests().is_empty() {
                wrong.push(format!("{} without {left_out}: {made:?}", probe.provider));
            }
        }
        let server = RecordingServer::start().await.unwrap();
        let target = deployment(
            probe.provider,
            &server.base_url(),
            probe.model,
            probe.params,
        );
        let made = attempt(&ports, probe.operation, &target, &credentials).await;
        if made.is_err() && server.requests().is_empty() {
            wrong.push(format!("{} with all: {made:?}", probe.provider));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// A provider, a model of it and what a call to it is made with.
type Made = (&'static str, &'static str, fn() -> ResolvedCredentials);

/// The other side of the conditions: what says the parameter's value in its place is enough.
#[tokio::test]
async fn a_call_is_made_without_a_parameter_whose_condition_does_not_hold() {
    let registry = server_registry();
    let cases: [Made; 5] = [
        ("bedrock", "anthropic.claude-3-haiku-20240307-v1:0", bearer),
        ("agentcore", RUNTIME, bearer),
        ("agentcore", RUNTIME, aws),
        ("watsonx", "deployment/d-1", bearer),
        ("watsonx_text", "deployment/d-1", bearer),
    ];
    for (id, model, credentials) in cases {
        let server = RecordingServer::start().await.unwrap();
        let target = deployment(id, &server.base_url(), model, &[]);
        let ports = ports_of(&registry, id);
        let made = attempt(&ports, Operation::Chat, &target, &credentials()).await;
        assert!(!server.requests().is_empty(), "{id} {model}: {made:?}");
    }
}
