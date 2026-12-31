//! Where the calls of an `azure` and an `azure_ai` deployment go for each address that the Azure
//! portal and the vendor's samples show (design 2026-12-30 §6.5). The adapters are the assembled
//! ones. Their requests are made over http and reach the test's upstream as their proxy, so that it
//! reads the address each was meant for; a realtime session is read from the dialer. Nothing is
//! asked of the answers.
//!
//! The addresses are the vendor's: a resource's routes begin at the root of its host, and a Foundry
//! project endpoint serves the `/openai/v1` ones itself
//! (https://learn.microsoft.com/en-us/azure/foundry/openai/how-to/model-router-apis and the server
//! of `specification/ai-foundry/data-plane/Foundry/openapi3/v1` in Azure/azure-rest-api-specs, both
//! read 2026-12-31).

use litellm_infra_http::OrgHostnameTargets;
use litellm_infra_providers_core::azure_hosts::{openai_v1_root, resource_root};
use litellm_infra_providers_openai::OpenAiDeps;
use litellm_ports::decisions::DecisionsCall;
use litellm_ports::provider::{
    NoBetaPlacements, ProviderPorts, ProviderRegistry, ProviderResourceRef, VectorQuery,
};
use litellm_ports::session::{SessionOpen, SocketDialer};
use litellm_test_suite::recording_server::{Recorded, RecordingServer};
use serde::de::DeserializeOwned;

use super::super::wire::{ScriptedDialer, Target, Ulids};
use super::*;

const FOUNDRY: &str = "contoso.services.ai.azure.com";
const OPENAI: &str = "contoso.openai.azure.com";
const COGNITIVE: &str = "contoso.cognitiveservices.azure.com";
/// Someone's own gateway: its path is part of where it is.
const GATEWAY: &str = "gw.example.com/azure";
const OFFICIAL: &[&str] = &[FOUNDRY, OPENAI, COGNITIVE];
const NOT_FOUNDRY: &[&str] = &[OPENAI, COGNITIVE];
const EVERY_HOST: &[&str] = &[FOUNDRY, OPENAI, COGNITIVE, GATEWAY];

const PASTED: [&str; 13] = [
    "",
    "/",
    "/openai",
    "/openai/v1",
    "/openai/v1/",
    "/openai/v1/chat/completions",
    "/openai/deployments/gpt-5",
    "/openai/deployments/gpt-5/chat/completions",
    "/models",
    "/anthropic",
    "/api/projects/demo",
    "/api/projects/demo/openai/v1",
    "/api/projects/demo/openai/v1/chat/completions",
];
const API_VERSION: &str = "2024-10-21";

/// An interface, its path, and its query on a deployment without `api_version` and with it.
type Row = (&'static str, &'static str, &'static str, &'static str);
/// A pasted path, and what the calls of the deployment start with.
type Start = (&'static str, &'static str);

const AZURE_MODEL: &[Row] = &[
    (
        "chat",
        "/openai/deployments/prod/chat/completions",
        "?api-version=2025-02-01-preview",
        "?api-version=2024-10-21",
    ),
    (
        "embeddings",
        "/openai/deployments/prod/embeddings",
        "?api-version=2025-02-01-preview",
        "?api-version=2024-10-21",
    ),
    (
        "images",
        "/openai/deployments/prod/images/generations",
        "?api-version=2025-02-01-preview",
        "?api-version=2024-10-21",
    ),
    (
        "speech",
        "/openai/deployments/prod/audio/speech",
        "?api-version=2025-02-01-preview",
        "?api-version=2024-10-21",
    ),
    (
        "models",
        "/openai/models",
        "?api-version=2025-02-01-preview",
        "?api-version=2024-10-21",
    ),
];
const AZURE_V1: &[Row] = &[
    (
        "responses",
        "/openai/v1/responses",
        "?api-version=preview",
        "?api-version=preview",
    ),
    (
        "realtime",
        "/openai/v1/realtime",
        "?model=prod",
        "?model=prod",
    ),
    (
        "vector_stores",
        "/openai/v1/vector_stores",
        "",
        "?api-version=2024-10-21",
    ),
];

const FOUNDRY_MODELS: &[Row] = &[
    (
        "chat",
        "/models/chat/completions",
        "?api-version=2024-05-01-preview",
        "?api-version=2024-10-21",
    ),
    (
        "embeddings",
        "/models/embeddings",
        "?api-version=2024-05-01-preview",
        "?api-version=2024-10-21",
    ),
];
const OPENAI_V1: &[Row] = &[
    (
        "chat",
        "/openai/v1/chat/completions",
        "",
        "?api-version=2024-10-21",
    ),
    (
        "embeddings",
        "/openai/v1/embeddings",
        "",
        "?api-version=2024-10-21",
    ),
];
/// Chat and embeddings right below the address.
const AS_GIVEN: &[Row] = &[
    ("chat", "/chat/completions", "", "?api-version=2024-10-21"),
    ("embeddings", "/embeddings", "", "?api-version=2024-10-21"),
];
const AI_V1: &[Row] = &[
    (
        "responses",
        "/openai/v1/responses",
        "?api-version=preview",
        "?api-version=preview",
    ),
    ("models", "/openai/v1/models", "", ""),
];
const CLAUDE_MESSAGES: &[Row] = &[("claude", "/anthropic/v1/messages", "", "")];
const RESOURCE: &[Row] = &[
    (
        "images",
        "/openai/deployments/gpt-image-1/images/generations",
        "?api-version=2025-04-01-preview",
        "?api-version=2025-04-01-preview",
    ),
    ("rerank", "/providers/cohere/v2/rerank", "", ""),
    ("ocr", "/providers/mistral/azure/ocr", "", ""),
];
const DOCUMENTS: &[Row] = &[(
    "doc_intelligence",
    "/documentintelligence/documentModels/prebuilt-layout:analyze",
    "?api-version=2024-11-30",
    "?api-version=2024-10-21",
)];
const DECISIONS: &[Row] = &[("decisions", "/providers/microsoft/v1/systemone", "", "")];
/// Azure AI Search, which is on a host of its own.
const VECTOR_SEARCH: &[Row] = &[(
    "vector_search",
    "/indexes/idx/docs/search",
    "?api-version=2024-07-01",
    "?api-version=2024-07-01",
)];

const AT_THE_ROOT: &[Start] = &[
    ("", ""),
    ("/", ""),
    ("/openai", ""),
    ("/openai/v1", ""),
    ("/openai/v1/", ""),
    ("/openai/v1/chat/completions", ""),
    ("/openai/deployments/gpt-5", ""),
    ("/openai/deployments/gpt-5/chat/completions", ""),
    ("/models", ""),
    ("/anthropic", ""),
];
const PROJECT_AT_THE_ROOT: &[Start] = &[
    ("/api/projects/demo", ""),
    ("/api/projects/demo/openai/v1", ""),
    ("/api/projects/demo/openai/v1/chat/completions", ""),
];
const AT_THE_PROJECT: &[Start] = &[
    ("/api/projects/demo", "/api/projects/demo"),
    ("/api/projects/demo/openai/v1", "/api/projects/demo"),
    (
        "/api/projects/demo/openai/v1/chat/completions",
        "/api/projects/demo",
    ),
];
const AS_PASTED: &[Start] = &[
    ("", ""),
    ("/", ""),
    ("/openai", "/openai"),
    ("/openai/v1", "/openai/v1"),
    ("/openai/v1/", "/openai/v1"),
    ("/openai/v1/chat/completions", "/openai/v1/chat/completions"),
    ("/openai/deployments/gpt-5", "/openai/deployments/gpt-5"),
    (
        "/openai/deployments/gpt-5/chat/completions",
        "/openai/deployments/gpt-5/chat/completions",
    ),
    ("/models", "/models"),
    ("/anthropic", "/anthropic"),
    ("/api/projects/demo", "/api/projects/demo"),
    (
        "/api/projects/demo/openai/v1",
        "/api/projects/demo/openai/v1",
    ),
    (
        "/api/projects/demo/openai/v1/chat/completions",
        "/api/projects/demo/openai/v1/chat/completions",
    ),
];

/// Deployments whose calls differ in what they start with only.
struct Group {
    provider: &'static str,
    hosts: &'static [&'static str],
    pasted: &'static [&'static [Start]],
    rows: &'static [&'static [Row]],
}

const GROUPS: &[Group] = &[
    Group {
        provider: "azure",
        hosts: OFFICIAL,
        pasted: &[AT_THE_ROOT, PROJECT_AT_THE_ROOT],
        rows: &[AZURE_MODEL],
    },
    Group {
        provider: "azure",
        hosts: OFFICIAL,
        pasted: &[AT_THE_ROOT],
        rows: &[AZURE_V1],
    },
    Group {
        provider: "azure",
        hosts: &[FOUNDRY],
        pasted: &[AT_THE_PROJECT],
        rows: &[AZURE_V1],
    },
    Group {
        provider: "azure",
        hosts: NOT_FOUNDRY,
        pasted: &[PROJECT_AT_THE_ROOT],
        rows: &[AZURE_V1],
    },
    Group {
        provider: "azure",
        hosts: &[GATEWAY],
        pasted: &[AS_PASTED],
        rows: &[AZURE_MODEL, AZURE_V1],
    },
    // Chat and embeddings of `azure_ai`.
    Group {
        provider: "azure_ai",
        hosts: &[FOUNDRY],
        pasted: &[&[
            ("", ""),
            ("/", ""),
            ("/openai", ""),
            ("/openai/deployments/gpt-5", ""),
            ("/openai/deployments/gpt-5/chat/completions", ""),
            ("/models", ""),
            ("/anthropic", ""),
            ("/api/projects/demo", ""),
        ]],
        rows: &[FOUNDRY_MODELS],
    },
    Group {
        provider: "azure_ai",
        hosts: &[FOUNDRY],
        pasted: &[&[
            ("/openai/v1", ""),
            ("/openai/v1/", ""),
            ("/openai/v1/chat/completions", ""),
            ("/api/projects/demo/openai/v1", "/api/projects/demo"),
            (
                "/api/projects/demo/openai/v1/chat/completions",
                "/api/projects/demo",
            ),
        ]],
        rows: &[OPENAI_V1],
    },
    Group {
        provider: "azure_ai",
        hosts: NOT_FOUNDRY,
        pasted: &[
            &[
                ("", ""),
                ("/", ""),
                ("/openai", ""),
                ("/openai/v1", ""),
                ("/openai/v1/", ""),
                ("/openai/v1/chat/completions", ""),
                ("/openai/deployments/gpt-5/chat/completions", ""),
                ("/anthropic", ""),
            ],
            PROJECT_AT_THE_ROOT,
        ],
        rows: &[OPENAI_V1],
    },
    Group {
        provider: "azure_ai",
        hosts: NOT_FOUNDRY,
        pasted: &[&[
            ("/models", "/models"),
            ("/openai/deployments/gpt-5", "/openai/deployments/gpt-5"),
        ]],
        rows: &[AS_GIVEN],
    },
    Group {
        provider: "azure_ai",
        hosts: &[GATEWAY],
        pasted: &[AS_PASTED],
        rows: &[AS_GIVEN, DOCUMENTS],
    },
    // Its other interfaces.
    Group {
        provider: "azure_ai",
        hosts: OFFICIAL,
        pasted: &[AT_THE_ROOT, PROJECT_AT_THE_ROOT],
        rows: &[CLAUDE_MESSAGES, RESOURCE, DOCUMENTS, DECISIONS],
    },
    Group {
        provider: "azure_ai",
        hosts: OFFICIAL,
        pasted: &[AT_THE_ROOT],
        rows: &[AI_V1],
    },
    Group {
        provider: "azure_ai",
        hosts: &[FOUNDRY],
        pasted: &[AT_THE_PROJECT],
        rows: &[AI_V1],
    },
    Group {
        provider: "azure_ai",
        hosts: NOT_FOUNDRY,
        pasted: &[PROJECT_AT_THE_ROOT],
        rows: &[AI_V1],
    },
    Group {
        provider: "azure_ai",
        hosts: EVERY_HOST,
        pasted: &[AS_PASTED],
        rows: &[VECTOR_SEARCH],
    },
    Group {
        provider: "azure_ai",
        hosts: &[GATEWAY],
        pasted: &[&[
            ("", ""),
            ("/", ""),
            ("/openai", "/openai"),
            ("/openai/v1", "/openai/v1"),
            ("/openai/v1/", "/openai/v1"),
            ("/openai/v1/chat/completions", "/openai/v1/chat/completions"),
            ("/openai/deployments/gpt-5", "/openai/deployments/gpt-5"),
            (
                "/openai/deployments/gpt-5/chat/completions",
                "/openai/deployments/gpt-5/chat/completions",
            ),
            ("/models", "/models"),
            ("/anthropic", ""),
            ("/api/projects/demo", "/api/projects/demo"),
            (
                "/api/projects/demo/openai/v1",
                "/api/projects/demo/openai/v1",
            ),
            (
                "/api/projects/demo/openai/v1/chat/completions",
                "/api/projects/demo/openai/v1/chat/completions",
            ),
        ]],
        rows: &[CLAUDE_MESSAGES],
    },
    Group {
        provider: "azure_ai",
        hosts: &[GATEWAY],
        pasted: &[&[
            ("", ""),
            ("/", ""),
            ("/openai", "/openai"),
            ("/openai/v1", "/openai/v1"),
            ("/openai/v1/", "/openai/v1"),
            ("/openai/v1/chat/completions", "/openai/v1/chat/completions"),
            ("/openai/deployments/gpt-5", "/openai/deployments/gpt-5"),
            (
                "/openai/deployments/gpt-5/chat/completions",
                "/openai/deployments/gpt-5/chat/completions",
            ),
            ("/models", ""),
            ("/anthropic", ""),
            ("/api/projects/demo", "/api/projects/demo"),
            (
                "/api/projects/demo/openai/v1",
                "/api/projects/demo/openai/v1",
            ),
            (
                "/api/projects/demo/openai/v1/chat/completions",
                "/api/projects/demo/openai/v1/chat/completions",
            ),
        ]],
        rows: &[AI_V1, RESOURCE],
    },
    Group {
        provider: "azure_ai",
        hosts: &[GATEWAY],
        pasted: &[&[
            ("", ""),
            ("/", ""),
            ("/openai", ""),
            ("/openai/v1", ""),
            ("/openai/v1/", ""),
            ("/openai/v1/chat/completions", "/openai/v1/chat/completions"),
            ("/openai/deployments/gpt-5", "/openai/deployments/gpt-5"),
            (
                "/openai/deployments/gpt-5/chat/completions",
                "/openai/deployments/gpt-5/chat/completions",
            ),
            ("/models", ""),
            ("/anthropic", "/anthropic"),
            ("/api/projects/demo", ""),
            ("/api/projects/demo/openai/v1", ""),
            (
                "/api/projects/demo/openai/v1/chat/completions",
                "/api/projects/demo/openai/v1/chat/completions",
            ),
        ]],
        rows: &[DECISIONS],
    },
];

/// The deployment's model, which picks the interface on `azure_ai`; never the one a pasted path
/// names.
fn model_of(provider: &str, service: &str) -> &'static str {
    match (provider, service) {
        ("azure_ai", "claude") => CLAUDE,
        ("azure_ai", "images") => "gpt-image-1",
        ("azure_ai", "rerank") => "cohere-rerank-v3.5",
        ("azure_ai", "ocr") => "mistral-document-ai-2505",
        ("azure_ai", "doc_intelligence") => "doc-intelligence/prebuilt-layout",
        ("azure_ai", "decisions") => "microsoft-decision-2",
        ("azure_ai", _) => GPT,
        _ => "prod",
    }
}

fn body<T: DeserializeOwned>(value: Value) -> T {
    serde_json::from_value(value).unwrap()
}

/// One call of `service` on `view`.
async fn send(
    ports: &ProviderPorts,
    service: &str,
    view: &DeploymentView<'_>,
    credentials: &ResolvedCredentials,
) -> Result<(), UpstreamError> {
    let span = tracing::Span::none();
    let families = &ports.families;
    match service {
        "chat" => {
            let request = body(json!({
                "model": "m", "messages": [{"role": "user", "content": "hi"}],
            }));
            let chat = ports.chat.as_ref().unwrap();
            chat.chat(call(request, view, credentials, &span)).await?;
        }
        "embeddings" => {
            let request = body(json!({"model": "m", "input": "hi"}));
            let embeddings = ports.embeddings.as_ref().unwrap();
            embeddings
                .embed(call(request, view, credentials, &span))
                .await?;
        }
        "claude" => {
            let request = body(json!({
                "model": "m", "max_tokens": 16, "messages": [{"role": "user", "content": "hi"}],
            }));
            let messages = ports.messages.as_ref().unwrap();
            messages
                .messages(call(request, view, credentials, &span))
                .await?;
        }
        "responses" => {
            let request = body(json!({"model": "m", "input": "hi"}));
            let responses = ports.responses.as_ref().unwrap();
            responses
                .responses(call(request, view, credentials, &span))
                .await?;
        }
        "models" => {
            let models = ports.models.as_ref().unwrap();
            models.list_models(view, credentials).await?;
        }
        "images" => {
            let request = body(json!({"model": "m", "prompt": "a fox"}));
            let images = families.images.as_ref().unwrap();
            images
                .generate(call(request, view, credentials, &span))
                .await?;
        }
        "speech" => {
            let request = body(json!({"model": "m", "input": "hi", "voice": "alloy"}));
            let audio = families.audio.as_ref().unwrap();
            audio
                .speech(call(request, view, credentials, &span))
                .await?;
        }
        "realtime" => {
            let open = SessionOpen {
                query: Vec::new(),
                max_response_output_tokens: None,
                cancel: CancellationToken::new(),
            };
            let realtime = families.realtime.as_ref().unwrap();
            realtime.connect(view, credentials, open).await?;
        }
        "vector_stores" => {
            let request = body(json!({"name": "Docs"}));
            let stores = families.vector_stores.as_ref().unwrap();
            stores
                .create_on(call(request, view, credentials, &span))
                .await?;
        }
        "vector_search" => {
            let query = VectorQuery {
                request: body(json!({"query": "q"})),
                text: "q".to_owned(),
                vector: vec![0.25, -0.5],
            };
            let store = ProviderResourceRef::new("idx");
            let stores = families.vector_stores.as_ref().unwrap();
            stores
                .search_vector_on(&store, call(query, view, credentials, &span))
                .await?;
        }
        "rerank" => {
            let request = body(json!({"model": "m", "query": "q", "documents": ["a", "b"]}));
            let rerank = families.rerank.as_ref().unwrap();
            rerank
                .rerank(call(request, view, credentials, &span))
                .await?;
        }
        "ocr" | "doc_intelligence" => {
            let request = body(json!({
                "model": "m",
                "document": {
                    "type": "image_url", "image_url": "data:image/png;base64,iVBORw0KGgo=",
                },
            }));
            let ocr = families.ocr.as_ref().unwrap();
            ocr.ocr(call(request, view, credentials, &span)).await?;
        }
        "decisions" => {
            use litellm_domain::decisions::systemone;
            let asked = systemone::parse(&json!({
                "state": "the ticket",
                "questions": {"urgent": {"type": "noul", "instructions": "Is it urgent?"}},
            }))
            .unwrap();
            let request = DecisionsCall {
                request: systemone::to_ir(&asked),
            };
            let decisions = families.decisions.as_ref().unwrap();
            decisions
                .decide(call(request, view, credentials, &span))
                .await?;
        }
        other => panic!("no call is known of {other}"),
    }
    Ok(())
}

fn meant_for(sent: &Recorded) -> String {
    let host = sent.header("host").unwrap();
    let query = sent.query.as_ref().map(|query| format!("?{query}"));
    format!("https://{host}{}{}", sent.path, query.unwrap_or_default())
}

/// The assembled adapters of OpenAI and Azure, and what they reach.
struct Bench {
    upstream: RecordingServer,
    dialer: Arc<ScriptedDialer>,
    registry: ProviderRegistry,
    /// One id for every deployment, for one connection pool to each host.
    deployment: DeploymentId,
}

impl Bench {
    async fn start(org_hostname_targets: OrgHostnameTargets) -> Bench {
        let upstream = RecordingServer::start().await.unwrap();
        let http = HttpClients::new(HttpConfig {
            proxy: Some(Url::parse(&upstream.base_url()).unwrap()),
            org_hostname_targets,
            ..HttpConfig::default()
        })
        .unwrap();
        let dialer = Arc::new(ScriptedDialer::default());
        let compat = CompatDeps {
            http: http.clone(),
            ..deps()
        };
        let families = OpenAiDeps {
            http,
            global_policy: loopback(),
            sockets: Arc::clone(&dialer) as Arc<dyn SocketDialer>,
            prices: Arc::new(RealCatalog),
            clock: Arc::new(FixedClock),
            ids: Arc::new(Ulids),
        };
        let mut ports = litellm_infra_providers_openai::all(&compat, families).unwrap();
        ports.extend(
            litellm_infra_providers_azure_ai::all(&compat, Arc::new(NoBetaPlacements)).unwrap(),
        );
        Bench {
            upstream,
            dialer,
            registry: ProviderRegistry::new(ports).unwrap(),
            deployment: DeploymentId::new(Ulid::new()),
        }
    }

    fn ports(&self, provider: &str) -> &ProviderPorts {
        self.registry.get(&ProviderId(provider.to_owned())).unwrap()
    }

    fn key(&self, provider: &str) -> ResolvedCredentials {
        let provider = self.ports(provider).provider();
        provider.credentials_for(&SecretValue::new(KEY)).unwrap()
    }

    /// Where a call of `service` on a deployment at `address`, a host with its path, goes.
    async fn called(
        &self,
        provider: &str,
        service: &str,
        address: &str,
        api_version: Option<&str>,
    ) -> String {
        let realtime = service == "realtime";
        let scheme = if realtime { "https" } else { "http" };
        let params: Vec<(&str, &str)> = api_version
            .map(|version| ("api_version", version))
            .into_iter()
            .collect();
        let mut target = Target::owned(
            provider,
            &format!("{scheme}://{address}"),
            model_of(provider, service),
            None,
            with_provider_params(&params),
        );
        target.row.id = self.deployment;
        let earlier = self.upstream.requests().len();
        let made = send(
            self.ports(provider),
            service,
            &target.view(),
            &self.key(provider),
        )
        .await;
        let called = if realtime {
            self.dialer
                .dialed()
                .first()
                .map(|dial| dial.url.to_string())
        } else {
            self.upstream.requests().get(earlier).map(meant_for)
        };
        called.unwrap_or_else(|| format!("nowhere: {made:?}"))
    }
}

/// Every pasted path at every host in every interface, without `api_version` and with it. A wrong
/// address is listed as `provider | host | pasted path | interface | api_version | called -> right`.
#[tokio::test]
async fn azure_addresses_before_and_after() {
    let mut covered = BTreeSet::new();
    let mut wrong = Vec::new();
    for group in GROUPS {
        let bench = Bench::start(OrgHostnameTargets::Direct).await;
        let provider = group.provider;
        for host in group.hosts {
            for (pasted, start) in group.pasted.iter().copied().flatten() {
                for (service, path, plain, versioned) in group.rows.iter().copied().flatten() {
                    for (api_version, query) in [(None, plain), (Some(API_VERSION), versioned)] {
                        let version = api_version.unwrap_or("none");
                        let cell = (provider, *host, *pasted, *service, version);
                        assert!(covered.insert(cell), "{cell:?} is in two groups");
                        let scheme = if *service == "realtime" {
                            "wss"
                        } else {
                            "https"
                        };
                        let right = format!("{scheme}://{host}{start}{path}{query}");
                        let address = format!("{host}{pasted}");
                        let called = bench.called(provider, service, &address, api_version).await;
                        if called != right {
                            let pasted = if pasted.is_empty() {
                                "(empty)"
                            } else {
                                *pasted
                            };
                            wrong.push(format!(
                                "{provider} | {host} | {pasted} | {service} | {version} | {called} -> {right}"
                            ));
                        }
                    }
                }
            }
        }
    }

    let services: [(&str, &[&str]); 2] = [
        (
            "azure",
            &[
                "chat",
                "embeddings",
                "images",
                "models",
                "realtime",
                "responses",
                "speech",
                "vector_stores",
            ],
        ),
        (
            "azure_ai",
            &[
                "chat",
                "claude",
                "decisions",
                "doc_intelligence",
                "embeddings",
                "images",
                "models",
                "ocr",
                "rerank",
                "responses",
                "vector_search",
            ],
        ),
    ];
    let mut every = BTreeSet::new();
    for (provider, services) in services {
        for host in EVERY_HOST {
            for pasted in PASTED {
                for service in services {
                    every.insert((provider, *host, pasted, *service, "none"));
                    every.insert((provider, *host, pasted, *service, API_VERSION));
                }
            }
        }
    }
    let missing: Vec<_> = every.difference(&covered).collect();
    assert!(missing.is_empty(), "in no group: {missing:?}");
    assert_eq!(covered.len(), every.len());
    assert!(
        wrong.is_empty(),
        "{} of {} addresses are wrong:\n{}",
        wrong.len(),
        covered.len(),
        wrong.join("\n")
    );
}

/// Only an Azure deployment has its address read as a resource's: `openai` is called where the
/// deployment says, at an official Azure host too.
#[tokio::test]
async fn an_openai_deployment_at_an_azure_address_is_called_where_it_says() {
    let bench = Bench::start(OrgHostnameTargets::Direct).await;
    for (service, right) in [
        (
            "chat",
            "https://contoso.openai.azure.com/openai/v1/chat/completions",
        ),
        (
            "speech",
            "https://contoso.openai.azure.com/openai/v1/audio/speech",
        ),
        (
            "realtime",
            "wss://contoso.openai.azure.com/openai/v1/realtime?model=prod",
        ),
    ] {
        let called = bench
            .called(
                "openai",
                service,
                "contoso.openai.azure.com/openai/v1",
                None,
            )
            .await;
        assert_eq!(called, right, "{service}");
    }
}

/// A document sent to the address of a request's own `api_base` is sent as the caller's: the
/// gateway's proxy never carries it, also when the call is moved to the root of the resource.
#[tokio::test]
async fn a_document_for_a_requests_own_address_stays_the_callers() {
    let bench = Bench::start(OrgHostnameTargets::Refuse).await;
    let target = Target::new(
        "azure_ai",
        "http://contoso.cognitiveservices.azure.com/openai",
        "doc-intelligence/prebuilt-layout",
    );
    let (ports, key) = (bench.ports("azure_ai"), bench.key("azure_ai"));

    let configured = target.view();
    let own = DeploymentView {
        client_base: true,
        ..configured
    };
    let refused = send(ports, "doc_intelligence", &own, &key)
        .await
        .unwrap_err();
    assert!(!refused.sent);
    assert_eq!(bench.upstream.requests().len(), 0);

    send(ports, "doc_intelligence", &configured, &key)
        .await
        .unwrap_err();
    let sent: Vec<String> = bench.upstream.requests().iter().map(meant_for).collect();
    assert_eq!(
        sent,
        [
            "https://contoso.cognitiveservices.azure.com/documentintelligence/documentModels/prebuilt-layout:analyze?api-version=2024-11-30"
        ]
    );
}

#[test]
fn an_official_address_is_cut_to_its_resource_or_to_its_project() {
    let cut = |root: fn(&Url) -> Option<Url>, address: &str| {
        root(&Url::parse(address).unwrap()).map(|root| root.to_string())
    };
    for (address, resource, v1) in [
        (
            "https://contoso.openai.azure.com",
            "https://contoso.openai.azure.com/",
            "https://contoso.openai.azure.com/",
        ),
        (
            "http://CONTOSO.CognitiveServices.azure.com:8080/openai/v1?api-version=1#chat",
            "http://contoso.cognitiveservices.azure.com:8080/",
            "http://contoso.cognitiveservices.azure.com:8080/",
        ),
        (
            "https://contoso.services.ai.azure.com/api/projects/demo/openai/v1?api-version=1#chat",
            "https://contoso.services.ai.azure.com/",
            "https://contoso.services.ai.azure.com/api/projects/demo",
        ),
        (
            "https://contoso.services.ai.azure.com/api/projects/",
            "https://contoso.services.ai.azure.com/",
            "https://contoso.services.ai.azure.com/",
        ),
        (
            "https://contoso.openai.azure.com/api/projects/demo",
            "https://contoso.openai.azure.com/",
            "https://contoso.openai.azure.com/",
        ),
    ] {
        assert_eq!(
            cut(resource_root, address).as_deref(),
            Some(resource),
            "{address}"
        );
        assert_eq!(
            cut(openai_v1_root, address).as_deref(),
            Some(v1),
            "{address}"
        );
    }
    for address in [
        "https://gw.example.com/azure/api/projects/demo",
        "https://openai.azure.com.example.com/openai",
        "https://contoso.openai.azure.com.example.com/openai",
        "https://example.com/.openai.azure.com",
        "https://contoso.search.windows.net/indexes",
        "http://127.0.0.1/openai",
    ] {
        assert_eq!(cut(resource_root, address), None, "{address}");
        assert_eq!(cut(openai_v1_root, address), None, "{address}");
        assert!(!ad_host_allowed(&Url::parse(address).unwrap()), "{address}");
    }
}
