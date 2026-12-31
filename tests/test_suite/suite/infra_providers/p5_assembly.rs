//! How the family crates assemble their adapters (plan P5 Task 8): what each `all` registers, and
//! that a provider added beside them needs nothing from the server's wiring.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::SystemTime;

use bytes::Bytes;
use futures_util::StreamExt;
use futures_util::future::BoxFuture;
use litellm_domain::cost::bound::{Unboundable, UpperBound};
use litellm_domain::cost::version::PriceVersion;
use litellm_domain::credential::CredentialKind;
use litellm_domain::router::policy::{DeploymentParams, Endpoint, PromptTemplate};
use litellm_infra_http::{HttpClients, HttpConfig};
use litellm_infra_providers_agents::AgentDeps;
use litellm_infra_providers_agents::microsoft_365_copilot::{
    self, Microsoft365CopilotAdapter, Microsoft365CopilotDeps,
};
use litellm_infra_providers_anthropic::{AnthropicDeps, BetaPolicy, SkillsDeps};
use litellm_infra_providers_aws::BedrockDeps;
use litellm_infra_providers_compat::adapter::CompatDeps;
use litellm_infra_providers_compat::quirks::builtin_registry;
use litellm_infra_providers_compat::spec::{ModelListingKind, SpecProtocol, ValidatedSpec};
use litellm_infra_providers_compat::validate::SpecSet;
use litellm_infra_providers_google::{GoogleDeps, GoogleNativeDeps};
use litellm_infra_providers_media::{meta_realtime, soniox_realtime};
use litellm_infra_providers_native::cohere::CohereDeps;
use litellm_infra_providers_native::ollama::OllamaDeps;
use litellm_infra_providers_native::ragflow;
use litellm_infra_providers_native::rest::{
    Attempt, Backend, Generation, Job, PromptAdapter, Rest, RestDeps, unexpressible,
};
use litellm_infra_providers_openai::adapter::{Adapter, Scheme};
use litellm_infra_providers_openai::azure;
use litellm_infra_providers_openai::{OpenAiDeps, QUIRKS};
use litellm_infra_providers_vector::VectorDeps;
use litellm_infra_tokenizer::builtin_names;
use litellm_ports::passthrough::{FaultKind, UpstreamFault};
use litellm_ports::provider::{
    AwsCredentials, AwsSessionKeys, Capabilities, CostBoundProvider, CredentialOffer,
    DeploymentField, DeploymentView, FrozenRequest, Need, NoBetaPlacements, OciSigner, ParamInput,
    Provider, ProviderId, ProviderPorts, ProviderRegion, ProviderRegistry, ProviderResourceRef,
    ResolvedCredentials, Retirement, SigningError, Upload, UploadPart, UpstreamError, VectorQuery,
    VideoRequest,
};
use litellm_ports::session::{SessionOpen, SocketDialer};
use litellm_test_suite::recording_server::RecordingServer;
use litellm_util::secret::SecretValue;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use url::Url;

use super::p5_services::{BASE, adapter};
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
        native_families(&http()),
        litellm_infra_providers_compat::all(&compat_deps(), specs).unwrap(),
    ]
    .concat()
}

/// The registry the server assembles (`server::providers::build`): every family crate, the vector
/// adapters, and the compat adapters with the realtime sessions (xai, Soniox, Meta) and the RAGFlow
/// vector stores joined to them, in the server's order.
pub(crate) fn server_registry() -> ProviderRegistry {
    registry_sending(&http(), &sockets())
}

/// [`server_registry`], with the requests of every adapter sent by `clients` and the realtime
/// sessions of the compat ones opened by `dialer`.
fn registry_sending(clients: &HttpClients, dialer: &Arc<ScriptedDialer>) -> ProviderRegistry {
    let sockets = Arc::clone(dialer) as Arc<dyn SocketDialer>;
    let deps = CompatDeps {
        http: clients.clone(),
        ..compat_deps()
    };
    let compat = ragflow::joined(
        meta_realtime::joined(
            soniox_realtime::joined(
                litellm_infra_providers_openai::realtime::joined(
                    litellm_infra_providers_compat::all(&deps, &builtin_specs()).unwrap(),
                    &sockets,
                ),
                &sockets,
            ),
            &sockets,
        ),
        &RestDeps {
            http: clients.clone(),
            ..rest_deps()
        },
    );
    let vector = litellm_infra_providers_vector::all(VectorDeps {
        http: clients.clone(),
        global_policy: loopback(),
        clock: Arc::new(FixedClock),
    });
    ProviderRegistry::new([native_families(clients), vector, compat].concat()).unwrap()
}

/// Every family crate's adapters but the compat specs, sending by `clients`.
fn native_families(clients: &HttpClients) -> Vec<ProviderPorts> {
    let deps = CompatDeps {
        http: clients.clone(),
        ..compat_deps()
    };
    let ollama = OllamaDeps {
        http: clients.clone(),
        ..ollama_deps()
    };
    let cohere = CohereDeps {
        http: clients.clone(),
        ..cohere_deps()
    };
    let rest = RestDeps {
        http: clients.clone(),
        ..rest_deps()
    };
    let agents = AgentDeps {
        http: clients.clone(),
        ..agents_deps()
    };
    let google = GoogleDeps {
        http: clients.clone(),
        global_policy: loopback(),
        prices: Arc::new(RealCatalog),
        clock: Arc::new(FixedClock),
        ids: Arc::new(Ulids),
        estimate_margin_permille: 100,
        // The upstream of a test is on this host.
        extra_token_hosts: vec!["127.0.0.1".to_owned()],
    };
    let google_native = GoogleNativeDeps {
        http: clients.clone(),
        global_policy: loopback(),
        sockets: sockets(),
        prices: Arc::new(RealCatalog),
        clock: Arc::new(FixedClock),
    };
    let anthropic = AnthropicDeps {
        http: clients.clone(),
        global_policy: loopback(),
        prices: Arc::new(RealCatalog),
        clock: Arc::new(FixedClock),
        betas: BetaPolicy::new([]),
        estimate_margin_permille: 100,
    };
    let skills = SkillsDeps {
        http: clients.clone(),
        global_policy: loopback(),
        clock: Arc::new(FixedClock),
        ids: Arc::new(Ulids),
    };
    let openai = OpenAiDeps {
        http: clients.clone(),
        global_policy: loopback(),
        sockets: sockets(),
        prices: Arc::new(RealCatalog),
        clock: Arc::new(FixedClock),
        ids: Arc::new(Ulids),
    };
    let bedrock = BedrockDeps {
        http: clients.clone(),
        global_policy: loopback(),
        prices: Arc::new(RealCatalog),
        clock: Arc::new(FixedClock),
        ids: Arc::new(Ulids),
        estimate_margin_permille: 0,
    };
    [
        litellm_infra_providers_native::all(ollama, cohere, rest),
        litellm_infra_providers_media::all(riva_deps()),
        litellm_infra_providers_agents::all(agents),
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
                let endpoint = &spec.spec().endpoint;
                let listed =
                    |own: &str| endpoint.regions.iter().any(|region| region.base_url == own);
                // One that only fits a template of the list is of a single region or customer.
                let shared =
                    endpoint.regions.is_empty() || endpoint.base_url.as_deref().is_some_and(listed);
                let own = spec.deployment_base_url(None).ok().map(String::from);
                assert_eq!(offer.base_url, own.filter(|_| shared), "{id}");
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
        ("gigachat", "https://api.giga.chat/v1"),
        ("manus", "https://api.manus.im"),
        ("microsoft_365_copilot", "https://graph.microsoft.com/beta"),
        ("nlp_cloud", "https://api.nlpcloud.io/v1"),
        ("nvidia_riva", "https://grpc.nvcf.nvidia.com"),
        ("openai", "https://api.openai.com/v1"),
        ("predibase", "https://serving.app.predibase.com"),
        ("reducto", "https://platform.reducto.ai"),
        ("replicate", "https://api.replicate.com/v1"),
        ("scaledown", "https://api.scaledown.ai"),
    ]
    .map(|(id, address)| (id.to_owned(), address.to_owned()));
    assert_eq!(offered, BTreeMap::from(expected));
}

/// The address the documentation of each provider has every customer call, as it is offered; empty
/// where each customer, region or server has its own, or none is documented.
const ADDRESSES: Pairs = &[
    ("a2a", ""),
    ("abliteration", "https://api.abliteration.ai/v1"),
    ("agentcore", ""),
    ("ai21", "https://api.ai21.com/studio/v1"),
    ("aiand", "https://api.aiand.com/v1"),
    ("aihubmix", "https://aihubmix.com/v1"),
    ("aiml", "https://api.aimlapi.com/v1"),
    ("amazon_nova", "https://api.nova.amazon.com/v1"),
    ("anthropic", "https://api.anthropic.com"),
    ("anthropic_text", "https://api.anthropic.com"),
    ("anyscale", ""),
    ("apertis", "https://api.apertis.ai/v1"),
    ("apiserpent", "https://apiserpent.com/"),
    ("assemblyai", "https://llmgw.us.assemblyai.com/v1"),
    ("aws_polly", ""),
    ("aws_textract", ""),
    ("azure", ""),
    ("azure_ai", ""),
    ("azure_ai_agents", ""),
    ("azure_speech", ""),
    ("baseten", "https://inference.baseten.co/v1"),
    ("bedrock", ""),
    ("bedrock_mantle", ""),
    ("bespoke", "https://api.bespokelabs.ai/"),
    ("bigmodel", "https://open.bigmodel.cn/"),
    ("bing_grounding", ""),
    ("black_forest_labs", "https://api.bfl.ai/"),
    ("brave", "https://api.search.brave.com/"),
    ("byteplus", "https://ark.ap-southeast.bytepluses.com/api/v3"),
    ("bytez", "https://api.bytez.com/models/v2/openai/v1"),
    ("cerebras", "https://api.cerebras.ai/v1"),
    (
        "charity_engine",
        "https://api.charityengine.services/remotejobs/v2/inference",
    ),
    ("chatgpt", "https://chatgpt.com/backend-api/codex"),
    ("chutes", "https://llm.chutes.ai/v1"),
    ("clarifai", "https://api.clarifai.com/v2/ext/openai/v1"),
    ("clf_ai_gateway", "https://api.clfaigateway.dev/v1"),
    ("cloudflare", ""),
    ("codestral", "https://api.mistral.ai/v1"),
    ("cognition", "https://api.cognition.ai/v1"),
    ("cohere", "https://api.cohere.com"),
    ("cometapi", "https://api.cometapi.com/v1"),
    ("compactifai", "https://api.compactif.ai/v1"),
    ("coralbricks", "https://inference.coralbricks.ai/v1"),
    ("cortecs", "https://api.cortecs.ai/v1"),
    ("crusoe", "https://api.inference.crusoecloud.com/v1"),
    ("darkbloom", "https://api.darkbloom.dev/v1"),
    (
        "dashscope",
        "https://dashscope-intl.aliyuncs.com/compatible-mode/v1",
    ),
    ("databricks", ""),
    ("databricks_agent", ""),
    ("dataforseo", "https://api.dataforseo.com/"),
    ("datarobot", "https://app.datarobot.com/api/v2/genai/llmgw"),
    ("deepgram", "https://api.deepgram.com/v1"),
    ("deepinfra", "https://api.deepinfra.com/v1/openai"),
    ("deepseek", "https://api.deepseek.com/"),
    ("docker_model_runner", ""),
    ("duckduckgo", "https://api.duckduckgo.com/"),
    ("edenai", "https://api.edenai.run/v3"),
    ("elevenlabs", "https://api.elevenlabs.io/"),
    ("empiriolabs", "https://api.empiriolabs.ai/v1"),
    ("empower", "https://app.empower.dev/api/v1"),
    ("eu_jev", "https://eu-jev.com/"),
    ("exa_ai", "https://api.exa.ai/"),
    ("fal_ai", "https://queue.fal.run/"),
    ("fastcrw", "https://api.fastcrw.com/"),
    ("featherless_ai", "https://api.featherless.ai/v1"),
    ("firecrawl", "https://api.firecrawl.dev/"),
    ("fireworks_ai", "https://api.fireworks.ai/inference/v1"),
    ("friendliai", "https://api.friendli.ai/serverless/v1"),
    ("galadriel", "https://api.galadriel.com/v1"),
    ("gdc", ""),
    ("gemini", "https://generativelanguage.googleapis.com"),
    ("gigachat", "https://api.giga.chat/v1"),
    ("github", "https://models.inference.ai.azure.com/"),
    ("github_copilot", "https://api.githubcopilot.com/"),
    ("gmi", "https://api.gmi-serving.com/v1"),
    ("google_pse", "https://www.googleapis.com/"),
    ("gradient_ai", "https://inference.do-ai.run/"),
    ("groq", "https://api.groq.com/openai/v1"),
    ("helicone", "https://ai-gateway.helicone.ai/"),
    ("heroku", "https://us.inference.heroku.com/"),
    ("hosted_vllm", ""),
    ("hostinger_router", "https://router.hostinger.com/v1"),
    ("huggingface", "https://router.huggingface.co/v1"),
    ("hyperbolic", "https://api.hyperbolic.ai/inference/v1"),
    ("inception", "https://api.inceptionlabs.ai/v1"),
    ("inferenceapis", "https://api.inferenceapis.com/v1"),
    ("infinity", ""),
    ("jina_ai", "https://api.jina.ai/v1"),
    ("kyma", "https://kymaapi.com/v1"),
    ("lambda_ai", "https://api.lambda.ai/v1"),
    ("langflow", ""),
    ("langgraph", ""),
    ("laya", ""),
    ("lemonade", ""),
    ("libertai", "https://api.libertai.io/v1"),
    ("linkup", "https://api.linkup.so/"),
    ("litellm_proxy", ""),
    ("llamafile", "http://127.0.0.1:8080/v1"),
    ("llamagate", "https://api.llamagate.dev/v1"),
    ("lm_studio", ""),
    ("manus", "https://api.manus.im"),
    ("maritalk", "https://chat.maritaca.ai/api"),
    ("meta_llama", "https://api.meta.ai/v1"),
    ("microsoft_365_copilot", "https://graph.microsoft.com/beta"),
    ("milvus", ""),
    ("minimax", "https://api.minimax.io/v1"),
    ("mistral", "https://api.mistral.ai/v1"),
    ("modelscope", "https://api-inference.modelscope.cn/v1"),
    ("mongodb", ""),
    ("moonshot", "https://api.moonshot.ai/v1"),
    ("morph", "https://api.morphllm.com/v1"),
    ("nace", "https://console.nace.ai/"),
    ("nadir", "https://api.getnadir.com/v1"),
    ("nano-gpt", "https://api.nano-gpt.com/api/v1"),
    ("nebius", "https://api.tokenfactory.nebius.com/v1"),
    ("neosantara", "https://api.neosantara.xyz/v1"),
    ("nimble", "https://api.nimbleway.com/v2"),
    ("nlp_cloud", "https://api.nlpcloud.io/v1"),
    ("novita", "https://api.novita.ai/openai/v1"),
    ("nscale", "https://inference.api.nscale.com/v1"),
    ("nvidia_nim", "https://integrate.api.nvidia.com/v1"),
    ("nvidia_riva", "https://grpc.nvcf.nvidia.com"),
    ("oci", ""),
    ("ollama", ""),
    ("oobabooga", ""),
    ("openai", "https://api.openai.com/v1"),
    ("openai_like", ""),
    ("opencode_go", "https://opencode.ai/inference/go"),
    ("openinfer", "https://api.openinfer.ai/v1"),
    ("openrouter", "https://openrouter.ai/api/v1"),
    ("opensearch", ""),
    (
        "ovhcloud",
        "https://oai.endpoints.kepler.ai.cloud.ovh.net/v1",
    ),
    ("parallel_ai", "https://api.parallel.ai/"),
    ("parasail", "https://api.parasail.io/v1"),
    ("perplexity", "https://api.perplexity.ai/v1"),
    ("petals", ""),
    ("pg_vector", ""),
    ("pinstripes", "https://api.pinstripes.io/v1"),
    ("poe", "https://api.poe.com/v1"),
    ("predibase", "https://serving.app.predibase.com"),
    ("prism", "https://api.prisminference.com/v1"),
    ("publicai", "https://api.publicai.co/v1"),
    (
        "qwen_ai_platform",
        "https://cn-beijing.maas.qianwenaiapi.com/compatible-mode/v1",
    ),
    (
        "qwencloud",
        "https://ap-southeast-1.maas.qwencloudapi.com/compatible-mode/v1",
    ),
    ("ragflow", ""),
    ("recraft", "https://external.api.recraft.ai/"),
    ("reducto", "https://platform.reducto.ai"),
    ("refuseless", "https://api.refuseless.com/v1"),
    ("reka", "https://api.reka.ai/v1"),
    ("replicate", "https://api.replicate.com/v1"),
    ("runwayml", "https://api.dev.runwayml.com/"),
    ("s3_vectors", ""),
    ("sagemaker", ""),
    ("sagemaker_chat", ""),
    ("sagemaker_nova", ""),
    ("sail", "https://api.sailresearch.com/v1"),
    ("sambanova", "https://api.sambanova.ai/v1"),
    ("sap", ""),
    ("sarvam", "https://api.sarvam.ai/v2"),
    ("scaledown", "https://api.scaledown.ai"),
    ("scaleway", "https://api.scaleway.ai/v1"),
    ("scx-ai", "https://api.scx.ai/v1"),
    ("searchapi", "https://www.searchapi.io/"),
    ("searxng", ""),
    ("serper", "https://google.serper.dev/"),
    ("snowflake", ""),
    ("soniox", "https://api.soniox.com/"),
    ("stability", "https://api.stability.ai/"),
    ("strands_decider", ""),
    (
        "streamlake",
        "https://vanchin.streamlake.ai/api/gateway/v1/endpoints",
    ),
    ("synthetic", "https://api.synthetic.new/openai/v1"),
    ("tavily", "https://api.tavily.com/"),
    ("tencent", "https://tokenhub-intl.tencentcloudmaas.com/v1"),
    ("tensormesh", "https://serverless.tensormesh.ai/v1"),
    ("text-completion-codestral", "https://api.mistral.ai/v1"),
    ("tinyfish", "https://api.search.tinyfish.ai/"),
    ("together_ai", "https://api.together.ai/v1"),
    ("topaz", "https://api.topazlabs.com/"),
    ("triton", ""),
    ("typesafe", "https://api.typesafe.ai/"),
    ("v0", "https://api.v0.dev/v1"),
    ("valkey", ""),
    ("venice", "https://api.venice.ai/api/v1"),
    ("vercel_ai_gateway", "https://ai-gateway.vercel.sh/v1"),
    ("vertex_ai", ""),
    ("vertex_ai_agent_engine", ""),
    ("volcengine", "https://ark.cn-beijing.volces.com/api/v3"),
    ("voyage", "https://api.voyageai.com/v1"),
    ("wandb", "https://api.inference.wandb.ai/v1"),
    ("watsonx", ""),
    ("watsonx_text", ""),
    ("xai", "https://api.grok.com/v1"),
    ("xiaomi_mimo", "https://api.xiaomimimo.com/v1"),
    ("xinference", ""),
    ("you_com", "https://ydc-index.io/"),
    ("zai", "https://api.z.ai/api/paas/v4"),
    ("zerogpu", "https://api.herogpu.com/v1"),
];

/// A deployment form starts from the address the vendor documents today. A provider that is not in
/// the table fails, so the documentation of one that is added is read too.
#[test]
fn every_provider_offers_the_address_of_its_documentation() {
    let registry = server_registry();
    let offered: BTreeMap<String, String> = registry
        .ids()
        .map(|id| {
            let offer = registry.get(id).unwrap().provider().offer();
            (id.0.clone(), offer.base_url.unwrap_or_default())
        })
        .collect();
    let documented: BTreeMap<String, String> = ADDRESSES
        .iter()
        .map(|(id, address)| ((*id).to_owned(), (*address).to_owned()))
        .collect();
    assert_eq!(documented.len(), ADDRESSES.len());
    assert_eq!(offered, documented);
}

/// The addresses each vendor publishes for its customers to choose from, by the ids they are listed
/// under. The one that is offered, where there is one, comes first.
const REGIONS: &[(&str, Pairs)] = &[
    (
        "agentcore",
        &[(
            "regional",
            "https://bedrock-agentcore.{region}.amazonaws.com",
        )],
    ),
    (
        "assemblyai",
        &[
            ("us", "https://llmgw.us.assemblyai.com/v1"),
            ("eu", "https://llmgw.eu.assemblyai.com/v1"),
        ],
    ),
    (
        "aws_polly",
        &[("regional", "https://polly.{region}.amazonaws.com")],
    ),
    (
        "aws_textract",
        &[("regional", "https://textract.{region}.amazonaws.com")],
    ),
    (
        "azure",
        &[("resource", "https://{resource}.openai.azure.com")],
    ),
    (
        "azure_ai",
        &[("resource", "https://{resource}.services.ai.azure.com")],
    ),
    (
        "azure_ai_agents",
        &[(
            "project",
            "https://{resource}.services.ai.azure.com/api/projects/{project}",
        )],
    ),
    (
        "azure_speech",
        &[("regional", "https://{region}.tts.speech.microsoft.com")],
    ),
    (
        "baseten",
        &[
            ("model-apis", "https://inference.baseten.co/v1"),
            (
                "dedicated",
                "https://model-{model_id}.api.baseten.co/environments/production/sync/v1",
            ),
        ],
    ),
    (
        "bedrock",
        &[("regional", "https://bedrock-runtime.{region}.amazonaws.com")],
    ),
    (
        "bedrock_mantle",
        &[
            ("v1", "https://bedrock-mantle.{region}.api.aws/v1"),
            (
                "openai-v1",
                "https://bedrock-mantle.{region}.api.aws/openai/v1",
            ),
            (
                "anthropic-v1",
                "https://bedrock-mantle.{region}.api.aws/anthropic/v1",
            ),
        ],
    ),
    (
        "bing_grounding",
        &[(
            "project",
            "https://{resource}.services.ai.azure.com/api/projects/{project}",
        )],
    ),
    (
        "black_forest_labs",
        &[
            ("global", "https://api.bfl.ai"),
            ("eu", "https://api.eu.bfl.ai"),
            ("us", "https://api.us.bfl.ai"),
        ],
    ),
    (
        "byteplus",
        &[
            (
                "ap-southeast-1",
                "https://ark.ap-southeast.bytepluses.com/api/v3",
            ),
            ("eu-west-1", "https://ark.eu-west.bytepluses.com/api/v3"),
        ],
    ),
    (
        "cloudflare",
        &[(
            "account",
            "https://api.cloudflare.com/client/v4/accounts/{account_id}",
        )],
    ),
    (
        "codestral",
        &[
            ("mistral", "https://api.mistral.ai/v1"),
            ("codestral", "https://codestral.mistral.ai/v1"),
        ],
    ),
    (
        "dashscope",
        &[
            (
                "ap-southeast-1",
                "https://dashscope-intl.aliyuncs.com/compatible-mode/v1",
            ),
            (
                "ap-southeast-1-workspace",
                "https://{workspace_id}.ap-southeast-1.maas.aliyuncs.com/compatible-mode/v1",
            ),
            (
                "us-east-1",
                "https://{workspace_id}.us-east-1.maas.aliyuncs.com/compatible-mode/v1",
            ),
            (
                "eu-central-1",
                "https://{workspace_id}.eu-central-1.maas.aliyuncs.com/compatible-mode/v1",
            ),
            (
                "ap-northeast-1",
                "https://{workspace_id}.ap-northeast-1.maas.aliyuncs.com/compatible-mode/v1",
            ),
            (
                "cn-hongkong",
                "https://cn-hongkong.dashscope.aliyuncs.com/compatible-mode/v1",
            ),
            (
                "cn-beijing",
                "https://dashscope.aliyuncs.com/compatible-mode/v1",
            ),
        ],
    ),
    (
        "databricks",
        &[
            (
                "aws",
                "https://{workspace}.cloud.databricks.com/serving-endpoints",
            ),
            (
                "azure",
                "https://{workspace}.azuredatabricks.net/serving-endpoints",
            ),
            (
                "gcp",
                "https://{workspace}.gcp.databricks.com/serving-endpoints",
            ),
        ],
    ),
    (
        "datarobot",
        &[
            ("us", "https://app.datarobot.com/api/v2/genai/llmgw"),
            ("eu", "https://app.eu.datarobot.com/api/v2/genai/llmgw"),
            ("jp", "https://app.jp.datarobot.com/api/v2/genai/llmgw"),
        ],
    ),
    (
        "deepgram",
        &[
            ("global", "https://api.deepgram.com/v1"),
            ("us", "https://api.us.deepgram.com/v1"),
            ("eu", "https://api.eu.deepgram.com/v1"),
            ("au", "https://api.au.deepgram.com/v1"),
            ("in", "https://api.in.deepgram.com/v1"),
        ],
    ),
    (
        "edenai",
        &[
            ("global", "https://api.edenai.run/v3"),
            ("eu", "https://api.eu.edenai.run/v3"),
        ],
    ),
    (
        "elevenlabs",
        &[
            ("global", "https://api.elevenlabs.io"),
            ("eu", "https://api.eu.residency.elevenlabs.io"),
            ("in", "https://api.in.residency.elevenlabs.io"),
            ("sg", "https://api.sg.residency.elevenlabs.io"),
        ],
    ),
    (
        "fireworks_ai",
        &[
            ("global", "https://api.fireworks.ai/inference/v1"),
            ("us", "https://us.api.fireworks.ai/inference/v1"),
        ],
    ),
    (
        "friendliai",
        &[
            ("serverless", "https://api.friendli.ai/serverless/v1"),
            ("dedicated", "https://api.friendli.ai/dedicated/v1"),
        ],
    ),
    (
        "minimax",
        &[
            ("global", "https://api.minimax.io/v1"),
            ("cn", "https://api.minimax.cn/v1"),
            ("us", "https://api-us.minimax.io/v1"),
        ],
    ),
    (
        "mistral",
        &[
            ("global", "https://api.mistral.ai/v1"),
            ("eu", "https://api.eu.mistral.ai/v1"),
            ("us", "https://api.us.mistral.ai/v1"),
        ],
    ),
    (
        "modelscope",
        &[
            ("cn", "https://api-inference.modelscope.cn/v1"),
            ("intl", "https://api-inference.modelscope.ai/v1"),
        ],
    ),
    (
        "moonshot",
        &[
            ("intl", "https://api.moonshot.ai/v1"),
            ("cn", "https://api.moonshot.cn/v1"),
        ],
    ),
    (
        "nebius",
        &[
            ("eu-north1", "https://api.tokenfactory.nebius.com/v1"),
            (
                "eu-west1",
                "https://api.tokenfactory.eu-west1.nebius.com/v1",
            ),
            (
                "us-central1",
                "https://api.tokenfactory.us-central1.nebius.com/v1",
            ),
        ],
    ),
    (
        "nlp_cloud",
        &[
            ("default", "https://api.nlpcloud.io/v1"),
            ("gpu", "https://api.nlpcloud.io/v1/gpu"),
        ],
    ),
    (
        "nvidia_nim",
        &[
            ("default", "https://integrate.api.nvidia.com/v1"),
            ("rerank", "https://ai.api.nvidia.com"),
        ],
    ),
    (
        "oci",
        &[(
            "regional",
            "https://inference.generativeai.{region}.oci.oraclecloud.com",
        )],
    ),
    (
        "openai",
        &[
            ("global", "https://api.openai.com/v1"),
            ("us", "https://us.api.openai.com/v1"),
            ("eu", "https://eu.api.openai.com/v1"),
            ("au", "https://au.api.openai.com/v1"),
            ("ca", "https://ca.api.openai.com/v1"),
            ("jp", "https://jp.api.openai.com/v1"),
            ("in", "https://in.api.openai.com/v1"),
            ("sg", "https://sg.api.openai.com/v1"),
            ("kr", "https://kr.api.openai.com/v1"),
            ("gb", "https://gb.api.openai.com/v1"),
            ("ae", "https://ae.api.openai.com/v1"),
        ],
    ),
    (
        "openrouter",
        &[
            ("global", "https://openrouter.ai/api/v1"),
            ("eu", "https://eu.openrouter.ai/api/v1"),
            ("us", "https://us.openrouter.ai/api/v1"),
        ],
    ),
    (
        "parallel_ai",
        &[
            ("global", "https://api.parallel.ai"),
            ("eu", "https://eu.parallel.ai"),
        ],
    ),
    (
        "qwen_ai_platform",
        &[
            (
                "cn-beijing",
                "https://cn-beijing.maas.qianwenaiapi.com/compatible-mode/v1",
            ),
            (
                "ap-southeast-1",
                "https://ap-southeast-1.maas.qianwenaiapi.com/compatible-mode/v1",
            ),
            (
                "eu-central-1",
                "https://eu-central-1.maas.qianwenaiapi.com/compatible-mode/v1",
            ),
            (
                "cn-hongkong",
                "https://cn-hongkong.maas.qianwenaiapi.com/compatible-mode/v1",
            ),
            (
                "ap-northeast-1",
                "https://ap-northeast-1.maas.qianwenaiapi.com/compatible-mode/v1",
            ),
            (
                "us-east-1",
                "https://us-east-1.maas.qianwenaiapi.com/compatible-mode/v1",
            ),
        ],
    ),
    (
        "qwencloud",
        &[
            (
                "ap-southeast-1",
                "https://ap-southeast-1.maas.qwencloudapi.com/compatible-mode/v1",
            ),
            (
                "cn-beijing",
                "https://cn-beijing.maas.qwencloudapi.com/compatible-mode/v1",
            ),
            (
                "eu-central-1",
                "https://eu-central-1.maas.qwencloudapi.com/compatible-mode/v1",
            ),
            (
                "cn-hongkong",
                "https://cn-hongkong.maas.qwencloudapi.com/compatible-mode/v1",
            ),
            (
                "ap-northeast-1",
                "https://ap-northeast-1.maas.qwencloudapi.com/compatible-mode/v1",
            ),
            (
                "us-east-1",
                "https://us-east-1.maas.qwencloudapi.com/compatible-mode/v1",
            ),
        ],
    ),
    (
        "reducto",
        &[
            ("us", "https://platform.reducto.ai"),
            ("eu", "https://eu.platform.reducto.ai"),
            ("au", "https://au.platform.reducto.ai"),
        ],
    ),
    (
        "s3_vectors",
        &[("regional", "https://s3vectors.{region}.api.aws")],
    ),
    (
        "sagemaker",
        &[(
            "regional",
            "https://runtime.sagemaker.{region}.amazonaws.com",
        )],
    ),
    (
        "sagemaker_chat",
        &[(
            "regional",
            "https://runtime.sagemaker.{region}.amazonaws.com",
        )],
    ),
    (
        "sagemaker_nova",
        &[(
            "regional",
            "https://runtime.sagemaker.{region}.amazonaws.com",
        )],
    ),
    (
        "sarvam",
        &[
            ("v2", "https://api.sarvam.ai/v2"),
            ("v1", "https://api.sarvam.ai/v1"),
        ],
    ),
    (
        "snowflake",
        &[(
            "account",
            "https://{account}.snowflakecomputing.com/api/v2/cortex/v1",
        )],
    ),
    (
        "soniox",
        &[
            ("us", "https://api.soniox.com"),
            ("eu", "https://api.eu.soniox.com"),
            ("jp", "https://api.jp.soniox.com"),
            ("in", "https://api.in.soniox.com"),
        ],
    ),
    (
        "streamlake",
        &[
            (
                "default",
                "https://vanchin.streamlake.ai/api/gateway/v1/endpoints",
            ),
            (
                "coding-plan",
                "https://vanchin.streamlake.ai/api/gateway/coding/v1",
            ),
        ],
    ),
    (
        "tencent",
        &[
            ("singapore", "https://tokenhub-intl.tencentcloudmaas.com/v1"),
            (
                "silicon-valley",
                "https://tokenhub-us.tencentcloudmaas.com/v1",
            ),
        ],
    ),
    (
        "text-completion-codestral",
        &[
            ("mistral", "https://api.mistral.ai/v1"),
            ("codestral", "https://codestral.mistral.ai/v1"),
        ],
    ),
    (
        "together_ai",
        &[
            ("global", "https://api.together.ai/v1"),
            ("us", "https://us-api.together.ai/v1"),
        ],
    ),
    (
        "typesafe",
        &[
            ("automatic", "https://api.typesafe.ai"),
            ("us", "https://api.us.typesafe.ai"),
        ],
    ),
    (
        "vertex_ai",
        &[
            ("global", "https://aiplatform.googleapis.com"),
            ("us", "https://aiplatform.us.rep.googleapis.com"),
            ("eu", "https://aiplatform.eu.rep.googleapis.com"),
            ("regional", "https://{location}-aiplatform.googleapis.com"),
        ],
    ),
    (
        "vertex_ai_agent_engine",
        &[
            ("global", "https://aiplatform.googleapis.com"),
            ("us", "https://aiplatform.us.rep.googleapis.com"),
            ("eu", "https://aiplatform.eu.rep.googleapis.com"),
            ("regional", "https://{location}-aiplatform.googleapis.com"),
        ],
    ),
    (
        "voyage",
        &[
            ("voyage", "https://api.voyageai.com/v1"),
            ("atlas", "https://ai.mongodb.com/v1"),
            ("atlas-eu", "https://eu.ai.mongodb.com/v1"),
            ("atlas-us", "https://us.ai.mongodb.com/v1"),
            ("atlas-aws", "https://aws.ai.mongodb.com/v1"),
        ],
    ),
    (
        "watsonx",
        &[
            ("us-south", "https://us-south.ml.cloud.ibm.com"),
            ("eu-de", "https://eu-de.ml.cloud.ibm.com"),
            ("eu-gb", "https://eu-gb.ml.cloud.ibm.com"),
            ("jp-tok", "https://jp-tok.ml.cloud.ibm.com"),
            ("au-syd", "https://au-syd.ml.cloud.ibm.com"),
            ("ca-tor", "https://ca-tor.ml.cloud.ibm.com"),
            ("ap-south-1", "https://ap-south-1.aws.wxai.ibm.com"),
        ],
    ),
    (
        "watsonx_text",
        &[
            ("us-south", "https://us-south.ml.cloud.ibm.com"),
            ("eu-de", "https://eu-de.ml.cloud.ibm.com"),
            ("eu-gb", "https://eu-gb.ml.cloud.ibm.com"),
            ("jp-tok", "https://jp-tok.ml.cloud.ibm.com"),
            ("au-syd", "https://au-syd.ml.cloud.ibm.com"),
            ("ca-tor", "https://ca-tor.ml.cloud.ibm.com"),
            ("ap-south-1", "https://ap-south-1.aws.wxai.ibm.com"),
        ],
    ),
    (
        "xai",
        &[
            ("global", "https://api.grok.com/v1"),
            ("us", "https://us.api.grok.com/v1"),
        ],
    ),
    (
        "xiaomi_mimo",
        &[
            ("pay-as-you-go", "https://api.xiaomimimo.com/v1"),
            ("token-plan-cn", "https://token-plan-cn.xiaomimimo.com/v1"),
        ],
    ),
    (
        "zai",
        &[
            ("general", "https://api.z.ai/api/paas/v4"),
            ("coding-plan", "https://api.z.ai/api/coding/paas/v4"),
        ],
    ),
];

/// A value for each placeholder of [`REGIONS`].
const EXAMPLES: Pairs = &[
    ("account", "xy12345"),
    ("account_id", "0123abcd"),
    ("location", "us-central1"),
    ("model_id", "abcd1234"),
    ("project", "demo"),
    ("region", "us-east-1"),
    ("resource", "contoso"),
    ("workspace", "adb-1234567890123456.7"),
    ("workspace_id", "ws-0123abcd"),
];

/// A form offers exactly the addresses the vendor publishes, and each is one a deployment may be
/// saved with once its placeholders are filled in.
#[test]
fn every_provider_lists_its_official_addresses() {
    let registry = server_registry();
    let mut listed: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    for id in registry.ids() {
        let ports = registry.get(id).unwrap();
        let regions = ports.provider().regions();
        for region in &regions {
            assert!(!region.name.trim().is_empty(), "{id} {}", region.id);
            let filled = EXAMPLES
                .iter()
                .fold(region.base_url.clone(), |address, (name, value)| {
                    address.replace(&format!("{{{name}}}"), value)
                });
            assert!(!filled.contains(['{', '}']), "{id} {filled}");
            let base_url = Url::parse(&filled).unwrap();
            assert_eq!(base_url.scheme(), "https", "{id} {filled}");
            let valid = Endpoint::Url { base_url }.validate(false);
            assert!(valid.is_ok(), "{id} {filled}: {valid:?}");
        }
        let offered = ports.provider().offer().base_url;
        if let (Some(offered), Some(first)) = (offered, regions.first()) {
            assert_eq!(
                Url::parse(&offered).unwrap(),
                Url::parse(&first.base_url).unwrap(),
                "{id}"
            );
        }
        if !regions.is_empty() {
            let addresses = regions.into_iter().map(|r| (r.id, r.base_url)).collect();
            listed.insert(id.0.clone(), addresses);
        }
    }
    let official: BTreeMap<String, Vec<(String, String)>> = REGIONS
        .iter()
        .filter(|(_, regions)| !regions.is_empty())
        .map(|(id, regions)| {
            let addresses = regions
                .iter()
                .map(|(region, address)| ((*region).to_owned(), (*address).to_owned()));
            ((*id).to_owned(), addresses.collect())
        })
        .collect();
    assert_eq!(listed, official);
}

/// The vendors that ended their service or named the day they will, and the services that did not
/// answer when they were last called.
#[test]
fn the_retired_providers_say_so() {
    let announced = |on| Retirement::Announced { on };
    let unreachable = Retirement::Unreachable {
        checked: jiff::civil::date(2026, 12, 30),
    };
    let expected = [
        ("anthropic_text", unreachable),
        ("clarifai", unreachable),
        ("cognition", unreachable),
        ("empower", unreachable),
        ("galadriel", unreachable),
        ("github", announced(Some(jiff::civil::date(2026, 7, 30)))),
        ("google_pse", announced(Some(jiff::civil::date(2027, 1, 1)))),
        ("lambda_ai", announced(None)),
        ("predibase", unreachable),
        (
            "stability",
            announced(Some(jiff::civil::date(2026, 12, 10))),
        ),
        ("v0", unreachable),
    ]
    .map(|(id, retirement)| (id.to_owned(), retirement));
    let registry = server_registry();
    let retired: BTreeMap<String, Retirement> = registry
        .ids()
        .filter_map(|id| Some((id.0.clone(), registry.get(id)?.provider().retirement()?)))
        .collect();
    assert_eq!(retired, BTreeMap::from(expected));
}

fn region(id: &str, name: &str, base_url: &str) -> ProviderRegion {
    ProviderRegion {
        id: id.to_owned(),
        name: name.to_owned(),
        base_url: base_url.to_owned(),
    }
}

/// The addresses of a spec reach a form as the spec has them. Its own address is offered only where
/// the list has it as it stands: one that merely fits a template is an account's, though the calls of
/// a deployment without an address of its own still go there.
#[test]
fn a_compat_provider_offers_the_regions_of_its_spec() {
    let own = "https://api.acme.test/v1";
    let listed = |entries: &[(&str, &str)]| {
        let regions: String = entries
            .iter()
            .map(|(id, base_url)| {
                format!("\n[[endpoint.regions]]\nid = \"{id}\"\nname = \"Acme {id}\"\nbase_url = \"{base_url}\"\n")
            })
            .collect();
        adapter(&format!("{BASE}{regions}"))
    };
    let silent = listed(&[]);
    assert_eq!(silent.regions(), []);
    assert_eq!(silent.offer().base_url.as_deref(), Some(own));

    let template = "https://{workspace_id}.acme.test/v1";
    let among = listed(&[("workspace", template), ("singapore", own)]);
    assert_eq!(
        among.regions(),
        [
            region("workspace", "Acme workspace", template),
            region("singapore", "Acme singapore", own),
        ]
    );
    assert_eq!(among.offer().base_url.as_deref(), Some(own));

    let fitting = listed(&[("workspace", template)]);
    assert_eq!(fitting.offer().base_url, None);
    let called = fitting.spec().deployment_base_url(None).unwrap();
    assert_eq!(called.as_str(), own);
}

#[test]
fn a_compat_provider_says_how_its_spec_has_it_end() {
    let retired = |fields: &str| adapter(&format!("{BASE}\n[retirement]\n{fields}")).retirement();
    assert_eq!(adapter(BASE).retirement(), None);
    assert_eq!(
        retired("kind = \"announced\""),
        Some(Retirement::Announced { on: None })
    );
    assert_eq!(
        retired("kind = \"announced\"\ndate = \"2026-07-30\""),
        Some(Retirement::Announced {
            on: Some(jiff::civil::date(2026, 7, 30)),
        })
    );
    assert_eq!(
        retired("kind = \"unreachable\"\ndate = \"2026-12-30\""),
        Some(Retirement::Unreachable {
            checked: jiff::civil::date(2026, 12, 30),
        })
    );
}

/// A backend whose vendor lists an address and ends the service, or one that says neither.
struct Vendor {
    declares: bool,
}

impl Backend for Vendor {
    fn id(&self) -> &'static str {
        "vendor"
    }

    fn display_name(&self) -> &'static str {
        "Vendor"
    }

    fn regions(&self) -> Vec<ProviderRegion> {
        if self.declares {
            vec![region("north", "North", "https://north.vendor.test")]
        } else {
            Vec::new()
        }
    }

    fn retirement(&self) -> Option<Retirement> {
        self.declares.then_some(Retirement::Announced { on: None })
    }

    fn credentials_for(&self, _: &SecretValue) -> Option<ResolvedCredentials> {
        None
    }

    fn supported(&self) -> &'static [&'static str] {
        &[]
    }

    fn enforces_cap(&self) -> bool {
        false
    }

    fn generate<'a>(
        &'a self,
        _: &'a Rest,
        _: &'a Attempt<'a>,
        _: Job<'a>,
    ) -> BoxFuture<'a, Result<Generation, UpstreamError>> {
        Box::pin(std::future::ready(Err(unexpressible(self.id(), "chat"))))
    }
}

#[test]
fn a_prompt_provider_declares_what_its_backend_does() {
    let of = |declares| PromptAdapter::new(rest_deps(), Arc::new(Vendor { declares }));
    let declared = of(true);
    assert_eq!(
        declared.regions(),
        [region("north", "North", "https://north.vendor.test")]
    );
    assert_eq!(
        declared.retirement(),
        Some(Retirement::Announced { on: None })
    );
    let silent = of(false);
    assert_eq!(silent.regions(), []);
    assert_eq!(silent.retirement(), None);
}

/// An OpenAI-shaped provider whose spec lists an address and says it answers no more.
struct Listed;

impl Scheme for Listed {
    const SPEC: &'static str = r#"
schema_version = 1
id = "listed"
family = "compat_config"
trust = "builtin"

[endpoint]
base_url = "https://api.listed.test/v1"
base_url_override = "deployment"

[[endpoint.regions]]
id = "eu"
name = "Europe"
base_url = "https://api.listed.test/v1"

[auth]
kind = "header"
header = "Authorization"
format = "Bearer {key}"

[protocols.chat]
stream = true
stream_usage = "stream_options"

[params.chat]
output_cap = "max_tokens"
supported = ["max_tokens", "stream", "stream_options"]

[usage]
source = "upstream"
mapping = "openai_chat"

[cost_bound]
input = "context_window"
output_cap_enforced = true
default_output_cap = "catalog"
image_input = "unbounded"
tool_schema_overhead = "context_window"

[retirement]
kind = "unreachable"
date = "2026-12-30"
"#;
    const SHARED_ADDRESS: bool = true;

    fn base_url(
        d: &DeploymentView<'_>,
        _: azure::Target,
        _: &ResolvedCredentials,
        _: Option<&str>,
    ) -> Result<url::Url, UpstreamError> {
        Ok(d.base_url.clone())
    }

    fn stored_credentials() -> Vec<CredentialOffer> {
        Vec::new()
    }

    fn deployment_fields() -> Vec<DeploymentField> {
        Vec::new()
    }

    fn credentials(_: &ResolvedCredentials) -> Option<ResolvedCredentials> {
        None
    }
}

#[test]
fn an_openai_shaped_provider_declares_what_its_spec_does() {
    let provider = Adapter::<Listed>::new(&compat_deps(), &QUIRKS).unwrap();
    assert_eq!(
        provider.regions(),
        [region("eu", "Europe", "https://api.listed.test/v1")]
    );
    assert_eq!(
        provider.retirement(),
        Some(Retirement::Unreachable {
            checked: jiff::civil::date(2026, 12, 30),
        })
    );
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
    ("nvidia_riva", "nvcf_function_id:conditional"),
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

/// An operation of a provider.
#[derive(Clone, Copy)]
enum Operation {
    Chat,
    Respond,
    Complete,
    Embed,
    ListModels,
    GenerateImage,
    Transcribe,
    Speech,
    Rerank,
    Ocr,
    CreateFile,
    CreateVideo,
    CreateBatch,
    Decide,
    Search,
    /// Opens a realtime session.
    Connect,
    /// Registers the store the deployment names.
    Register,
    SearchByVector,
}

const PNG: &str = "data:image/png;base64,iVBORw0KGgo=";

/// A multipart request with one file.
fn upload<T: DeserializeOwned>(fields: Value, filename: &str, content_type: &str) -> Upload<T> {
    let content = std::future::ready(Ok(Bytes::from_static(b"content")));
    Upload {
        fields: serde_json::from_value(fields).unwrap(),
        files: vec![UploadPart {
            field: "file".to_owned(),
            filename: Some(filename.to_owned()),
            content_type: Some(content_type.to_owned()),
            body: futures_util::stream::once(content).boxed(),
        }],
    }
}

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
        Operation::Respond => {
            let request = serde_json::from_value(json!({"model": "m", "input": "hi"})).unwrap();
            let responses = ports.responses.as_ref().unwrap();
            responses
                .responses(call(request, &view, credentials, &span))
                .await?;
        }
        Operation::Complete => {
            let request = serde_json::from_value(json!({"model": "m", "prompt": "hi"})).unwrap();
            let completions = ports.completions.as_ref().unwrap();
            completions
                .complete(call(request, &view, credentials, &span))
                .await?;
        }
        Operation::Embed => {
            let request = serde_json::from_value(json!({"model": "m", "input": "hi"})).unwrap();
            let embeddings = ports.embeddings.as_ref().unwrap();
            embeddings
                .embed(call(request, &view, credentials, &span))
                .await?;
        }
        Operation::ListModels => {
            let models = ports.models.as_ref().unwrap();
            models.list_models(&view, credentials).await?;
        }
        Operation::GenerateImage => {
            let request = serde_json::from_value(json!({"model": "m", "prompt": "a fox"})).unwrap();
            let images = families.images.as_ref().unwrap();
            images
                .generate(call(request, &view, credentials, &span))
                .await?;
        }
        Operation::Transcribe => {
            let request = upload(json!({"model": "m"}), "clip.wav", "audio/wav");
            let audio = families.audio.as_ref().unwrap();
            audio
                .transcribe(call(request, &view, credentials, &span))
                .await?;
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
        Operation::Rerank => {
            let request = serde_json::from_value(json!({
                "model": "m", "query": "q", "documents": ["a", "b"],
            }))
            .unwrap();
            let rerank = families.rerank.as_ref().unwrap();
            rerank
                .rerank(call(request, &view, credentials, &span))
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
        Operation::CreateFile => {
            let request = upload(
                json!({"purpose": "batch"}),
                "rows.jsonl",
                "application/jsonl",
            );
            let files = families.files.as_ref().unwrap();
            files
                .create_on(call(request, &view, credentials, &span))
                .await?;
        }
        Operation::CreateVideo => {
            let request = serde_json::from_value(json!({
                "model": "m", "prompt": "a fox", "seconds": "5",
            }))
            .unwrap();
            let request = VideoRequest::Create(request);
            let video = families.video.as_ref().unwrap();
            video
                .submit(call(request, &view, credentials, &span))
                .await?;
        }
        Operation::CreateBatch => {
            let request = serde_json::from_value(json!({
                "input_file_id": "file-in", "endpoint": "/v1/chat/completions",
                "completion_window": "24h",
            }))
            .unwrap();
            let batches = families.batches.as_ref().unwrap();
            batches
                .submit(call(request, &view, credentials, &span))
                .await?;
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
        Operation::Connect => {
            let open = SessionOpen {
                query: Vec::new(),
                max_response_output_tokens: None,
                cancel: CancellationToken::new(),
            };
            let realtime = families.realtime.as_ref().unwrap();
            realtime.connect(&view, credentials, open).await?;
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
/// `microsoft_365_copilot` is read by the server's source of delegated tokens, not by the adapter,
/// and the one of `nvidia_riva` by the vendor's hosted service, which refuses the call itself.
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

/// A provider whose address moved or is new, a service it declares and the address its vendor
/// documents for that service. `nvidia_riva` is called over gRPC and has a test of its own.
/// `byteplus`, `dashscope` and `tencent` are not in it: [`ADDRESSES`] holds their host, and the tests
/// of their routes the path of each service.
const REQUESTS: &[(&str, &str, &str)] = &[
    (
        "apertis",
        "chat",
        "https://api.apertis.ai/v1/chat/completions",
    ),
    ("apertis", "models", "https://api.apertis.ai/v1/models"),
    (
        "assemblyai",
        "chat",
        "https://llmgw.us.assemblyai.com/v1/chat/completions",
    ),
    (
        "bespoke",
        "decisions",
        "https://api.bespokelabs.ai/v1/systemone",
    ),
    (
        "codestral",
        "chat",
        "https://api.mistral.ai/v1/chat/completions",
    ),
    (
        "gigachat",
        "chat",
        "https://api.giga.chat/v1/chat/completions",
    ),
    (
        "gigachat",
        "embeddings",
        "https://api.giga.chat/v1/embeddings",
    ),
    (
        "heroku",
        "chat",
        "https://us.inference.heroku.com/v1/chat/completions",
    ),
    (
        "meta_llama",
        "chat",
        "https://api.meta.ai/v1/chat/completions",
    ),
    ("meta_llama", "models", "https://api.meta.ai/v1/models"),
    (
        "meta_llama",
        "realtime",
        "wss://api.meta.ai/v1/asr/realtime",
    ),
    // The conversation is opened before the chat is sent into it.
    (
        "microsoft_365_copilot",
        "chat",
        "https://graph.microsoft.com/beta/copilot/conversations",
    ),
    ("nimble", "search", "https://api.nimbleway.com/v2/search"),
    (
        "pinstripes",
        "chat",
        "https://api.pinstripes.io/v1/chat/completions",
    ),
    (
        "pinstripes",
        "models",
        "https://api.pinstripes.io/v1/models",
    ),
    (
        "qwen_ai_platform",
        "chat",
        "https://cn-beijing.maas.qianwenaiapi.com/compatible-mode/v1/chat/completions",
    ),
    (
        "qwen_ai_platform",
        "embeddings",
        "https://cn-beijing.maas.qianwenaiapi.com/compatible-mode/v1/embeddings",
    ),
    (
        "qwen_ai_platform",
        "images_generate",
        "https://cn-beijing.maas.qianwenaiapi.com/api/v1/services/aigc/multimodal-generation/generation",
    ),
    (
        "qwen_ai_platform",
        "rerank",
        "https://cn-beijing.maas.qianwenaiapi.com/compatible-api/v1/reranks",
    ),
    (
        "qwen_ai_platform",
        "video_create",
        "https://cn-beijing.maas.qianwenaiapi.com/api/v1/services/aigc/video-generation/video-synthesis",
    ),
    (
        "qwencloud",
        "chat",
        "https://ap-southeast-1.maas.qwencloudapi.com/compatible-mode/v1/chat/completions",
    ),
    (
        "qwencloud",
        "embeddings",
        "https://ap-southeast-1.maas.qwencloudapi.com/compatible-mode/v1/embeddings",
    ),
    (
        "qwencloud",
        "images_generate",
        "https://ap-southeast-1.maas.qwencloudapi.com/api/v1/services/aigc/multimodal-generation/generation",
    ),
    (
        "qwencloud",
        "rerank",
        "https://ap-southeast-1.maas.qwencloudapi.com/compatible-api/v1/reranks",
    ),
    (
        "qwencloud",
        "video_create",
        "https://ap-southeast-1.maas.qwencloudapi.com/api/v1/services/aigc/video-generation/video-synthesis",
    ),
    // The document is uploaded before it is parsed.
    (
        "reducto",
        "ocr",
        "https://platform.reducto.ai/upload?extension=png",
    ),
    (
        "replicate",
        "chat",
        "https://api.replicate.com/v1/predictions",
    ),
    (
        "replicate",
        "text_completion",
        "https://api.replicate.com/v1/predictions",
    ),
    (
        "sarvam",
        "chat",
        "https://api.sarvam.ai/v2/chat/completions",
    ),
    (
        "scaledown",
        "chat",
        "https://api.scaledown.ai/compress/raw/",
    ),
    // The audio is uploaded before it is transcribed.
    (
        "soniox",
        "audio_transcription",
        "https://api.soniox.com/v1/files",
    ),
    (
        "soniox",
        "realtime",
        "wss://stt-rt.soniox.com/transcribe-websocket",
    ),
    (
        "text-completion-codestral",
        "text_completion",
        "https://api.mistral.ai/v1/fim/completions",
    ),
    (
        "together_ai",
        "chat",
        "https://api.together.ai/v1/chat/completions",
    ),
    (
        "together_ai",
        "embeddings",
        "https://api.together.ai/v1/embeddings",
    ),
    ("together_ai", "rerank", "https://api.together.ai/v1/rerank"),
    (
        "together_ai",
        "text_completion",
        "https://api.together.ai/v1/completions",
    ),
    ("xai", "audio_transcription", "https://api.grok.com/v1/stt"),
    ("xai", "batches", "https://api.grok.com/v1/batches"),
    ("xai", "chat", "https://api.grok.com/v1/chat/completions"),
    ("xai", "files", "https://api.grok.com/v1/files"),
    (
        "xai",
        "images_generate",
        "https://api.grok.com/v1/images/generations",
    ),
    ("xai", "models", "https://api.grok.com/v1/models"),
    ("xai", "realtime", "wss://api.grok.com/v1/realtime?model=m"),
    ("xai", "responses", "https://api.grok.com/v1/responses"),
    ("xai", "search", "https://api.grok.com/v1/responses"),
    (
        "xai",
        "video_create",
        "https://api.grok.com/v1/videos/generations",
    ),
    (
        "zerogpu",
        "chat",
        "https://api.herogpu.com/v1/chat/completions",
    ),
    // Not in the vendor's documentation: a GET without a key answered 200 on 2026-12-31.
    ("zerogpu", "models", "https://api.herogpu.com/v1/models"),
    (
        "zerogpu",
        "responses",
        "https://api.herogpu.com/v1/responses",
    ),
];

/// The services those providers declare that no address is known for.
const UNDOCUMENTED: Pairs = &[
    // The vendor's documentation has no text completions.
    ("meta_llama", "text_completion"),
    // The vendor's documentation has no Responses API.
    ("pinstripes", "responses"),
];

/// What a provider declares to serve, by the names a spec has for it.
fn services(ports: &ProviderPorts, spec: Option<&Arc<ValidatedSpec>>) -> Vec<&'static str> {
    let families = &ports.families;
    let mut services: Vec<&'static str> = match spec.map(|spec| spec.spec()) {
        Some(spec) => {
            let lists_models = spec.model_listing.kind != ModelListingKind::None;
            spec.protocols
                .declared()
                .map(SpecProtocol::name)
                .chain(spec.services.keys().map(|service| service.name()))
                .chain(lists_models.then_some("models"))
                .collect()
        }
        None => [
            ("chat", ports.chat.is_some()),
            ("text_completion", ports.completions.is_some()),
            ("embeddings", ports.embeddings.is_some()),
            ("ocr", families.ocr.is_some()),
        ]
        .into_iter()
        .filter_map(|(service, served)| served.then_some(service))
        .collect(),
    };
    services.extend(families.realtime.as_ref().map(|_| "realtime"));
    services
}

/// The operation that calls `service`.
fn operation_of(service: &str) -> Operation {
    match service {
        "audio_transcription" => Operation::Transcribe,
        "batches" => Operation::CreateBatch,
        "chat" => Operation::Chat,
        "decisions" => Operation::Decide,
        "embeddings" => Operation::Embed,
        "files" => Operation::CreateFile,
        "images_generate" => Operation::GenerateImage,
        "models" => Operation::ListModels,
        "ocr" => Operation::Ocr,
        "realtime" => Operation::Connect,
        "rerank" => Operation::Rerank,
        "responses" => Operation::Respond,
        "search" => Operation::Search,
        "text_completion" => Operation::Complete,
        "video_create" => Operation::CreateVideo,
        other => panic!("no operation calls {other}"),
    }
}

/// A deployment left at the offered address calls what the vendor documents, in every service the
/// provider declares. The requests are made over http and reach the test's upstream as their proxy,
/// so that it reads the address each was meant for.
#[tokio::test]
async fn a_default_address_makes_the_documented_request_url() {
    let upstream = RecordingServer::start().await.unwrap();
    let clients = HttpClients::new(HttpConfig {
        proxy: Some(Url::parse(&upstream.base_url()).unwrap()),
        ..HttpConfig::default()
    })
    .unwrap();
    let dialer = sockets();
    let registry = registry_sending(&clients, &dialer);
    let specs = builtin_specs();

    let documented = REQUESTS.iter().map(|(id, service, _)| (*id, *service));
    let rows: Vec<(&str, &str)> = documented.chain(UNDOCUMENTED.iter().copied()).collect();
    let known: BTreeSet<(&str, &str)> = rows.iter().copied().collect();
    assert_eq!(known.len(), rows.len(), "a service has two rows");
    let providers: BTreeSet<&str> = known.iter().map(|(id, _)| *id).collect();
    let declared: BTreeSet<(&str, &str)> = providers
        .into_iter()
        .flat_map(|id| {
            let services = services(&ports_of(&registry, id), specs.get(id));
            services.into_iter().map(move |service| (id, service))
        })
        .collect();
    assert_eq!(declared, known);

    for (id, service, address) in REQUESTS {
        let mut ports = ports_of(&registry, id);
        let offered = ports.provider().offer().base_url.unwrap();
        let plain = format!("http://{}", offered.strip_prefix("https://").unwrap());
        if *id == microsoft_365_copilot::PROVIDER_ID {
            // It calls no address but the one it is made with.
            ports = Microsoft365CopilotAdapter::new(Microsoft365CopilotDeps {
                http: clients.clone(),
                global_policy: loopback(),
                clock: Arc::new(FixedClock),
                ids: Arc::new(Ulids),
                graph_base: plain.clone(),
            })
            .ports();
        }
        let (model, params): (&str, Pairs) = match (*id, *service) {
            // These serve no model but the ones they name.
            ("bespoke", _) => ("nimble", &[]),
            ("meta_llama", "realtime") => (meta_realtime::MUSE_MODEL, &[]),
            ("reducto", _) => ("m", &[("settings_model", "r-1")]),
            // The model names the operation.
            ("scaledown", _) => ("compress", &[]),
            _ => ("m", &[]),
        };
        let dialed = *service == "realtime";
        let target = deployment(id, if dialed { &offered } else { &plain }, model, params);
        let credentials = ports
            .provider()
            .credentials_for(&SecretValue::new(SECRET))
            .unwrap();
        let earlier = upstream.requests().len();
        let made = attempt(&ports, operation_of(service), &target, &credentials).await;
        let called = if dialed {
            dialer.dialed().first().map(|dial| dial.url.to_string())
        } else {
            upstream.requests().get(earlier).map(|sent| {
                let host = sent.header("host").unwrap();
                let query = sent.query.as_ref().map(|query| format!("?{query}"));
                format!("https://{host}{}{}", sent.path, query.unwrap_or_default())
            })
        };
        assert_eq!(
            called.as_deref(),
            Some(*address),
            "{id} {service}: {made:?}"
        );
    }
}
