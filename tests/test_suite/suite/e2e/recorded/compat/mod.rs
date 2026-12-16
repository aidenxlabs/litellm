//! `e2e::recorded::compat::*`: the recorded cells of the six compat providers (plan Task 39, D14).
//! Each case reads the samples of one cell under `fixtures/replay/<provider>/<cell>/<mode>/`,
//! replays them through the compat adapter and compares the result with the approved
//! `expect.toml`. A cell is either a protocol (`chat`, `resp`, `msg`, `tc`, `emb`) or one response
//! rewrite point of a hook. With no sample on disk the case skips in `local` mode and fails in
//! `release` and `record` mode (E-LIVE-1). They are registered in
//! `docs/superpowers/live-acceptance-register.md` (G16, plan Task 39).

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use litellm_domain::ids::{DeploymentId, ModelGroupId};
use litellm_domain::router::Timeouts;
use litellm_domain::router::policy::{DeploymentParams, Endpoint};
use litellm_infra_providers_compat::adapter::CompatAdapter;
use litellm_infra_providers_compat::validate::SpecSet;
use litellm_ports::config::DeploymentRow;
use litellm_ports::provider::{
    Call, ChatProvider, CompletionProvider, DeploymentView, EmbeddingsProvider, MessagesProvider,
    ResponsesProvider,
};
use litellm_protocol::{chat, completions, embeddings, messages, responses};
use litellm_test_suite::live;
use litellm_test_suite::replay::{Observed, ReplayUpstream, Sample, StreamEvent, compare};
use litellm_test_suite::workspace_root;
use litellm_util::secret::SecretValue;
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use ulid::Ulid;
use url::Url;

use super::{Mode, Produced, collect_stream, deps, json_of, typed, usage_meters};

const KEY: &str = "replay-key";
const DONE: &str = "[DONE]";

#[derive(Debug, Clone, Copy)]
enum Wire {
    Chat,
    Resp,
    Msg,
    Tc,
    Emb,
}

fn specs() -> &'static SpecSet {
    static SET: OnceLock<SpecSet> = OnceLock::new();
    SET.get_or_init(|| {
        SpecSet::builtin(
            &litellm_infra_providers_openai::adapter::TOKENIZERS,
            &litellm_infra_providers_openai::QUIRKS,
        )
        .unwrap()
    })
}

fn adapter(provider: &str) -> CompatAdapter {
    CompatAdapter::new(deps(), Arc::clone(specs().get(provider).unwrap())).unwrap()
}

fn mode_dir(mode: Mode) -> &'static str {
    match mode {
        Mode::NonStream => "non_stream",
        Mode::Stream => "stream",
    }
}

fn samples(provider: &str, cell: &str, mode: Mode) -> Vec<PathBuf> {
    let dir = workspace_root()
        .join("tests/test_suite/fixtures/replay")
        .join(provider)
        .join(cell)
        .join(mode_dir(mode));
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut dirs: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    dirs.sort();
    dirs
}

async fn run_cell(test: &str, provider: &str, cell: &str, wire: Wire, mode: Mode) {
    let found = samples(provider, cell, mode);
    if found.is_empty() {
        let missing = format!(
            "recorded samples: replay/{provider}/{cell}/{}",
            mode_dir(mode)
        );
        let run_mode = live::mode().unwrap();
        live::evaluate(run_mode, test, &[&missing], live::skip_log().unwrap()).unwrap();
        return;
    }
    for dir in found {
        run_sample(&dir, provider, wire, mode).await;
    }
}

fn deployment_row(provider: &str, base_url: &str, model: &str) -> DeploymentRow {
    DeploymentRow {
        id: DeploymentId::new(Ulid::new()),
        model_group_id: ModelGroupId::new(Ulid::new()),
        owner_org: None,
        provider: provider.to_owned(),
        endpoint: Endpoint::Url {
            base_url: Url::parse(base_url).unwrap(),
        },
        upstream_model: model.to_owned(),
        protocol: None,
        weight: 1,
        region: None,
        tags: Vec::new(),
        params: DeploymentParams::default(),
        credential_id: None,
        enabled: true,
        version: 1,
        rpm: None,
        tpm: None,
        ptu_count: None,
        cost_per_ptu_per_hour: None,
        subscription_account: None,

        lar1_type: None,
    }
}

async fn produce(
    provider: &str,
    wire: Wire,
    row: &DeploymentRow,
    base: &Url,
    request: &Value,
) -> Produced {
    let view = DeploymentView {
        row,
        captured_model: None,
        base_url: base,
        client_base: false,
        provider_params: &row.params.provider,
        flags: None,
    };
    let adapter = adapter(provider);
    let creds = adapter
        .credentials_for(None, &SecretValue::new(KEY))
        .unwrap();
    let span = tracing::Span::none();
    macro_rules! call {
        ($req:expr) => {
            Call {
                request: $req,
                deployment: &view,
                credentials: &creds,
                timeouts: Timeouts::default(),
                request_budget: Instant::now() + Duration::from_secs(60),
                cancel: CancellationToken::new(),
                span: &span,
                attempt_index: 0,
                session_id: None,
                client_headers: litellm_ports::provider::ClientHeaders::default(),
            }
        };
    }
    match wire {
        Wire::Chat => {
            collect_stream(adapter.chat(call!(typed::<chat::Request>(request))).await).await
        }
        Wire::Resp => {
            collect_stream(
                adapter
                    .responses(call!(typed::<responses::Request>(request)))
                    .await,
            )
            .await
        }
        Wire::Msg => {
            collect_stream(
                adapter
                    .messages(call!(typed::<messages::Request>(request)))
                    .await,
            )
            .await
        }
        Wire::Tc => {
            collect_stream(
                adapter
                    .complete(call!(typed::<completions::Request>(request)))
                    .await,
            )
            .await
        }
        Wire::Emb => {
            match adapter
                .embed(call!(typed::<embeddings::Request>(request)))
                .await
            {
                Ok((resp, usage)) => Produced::Complete(json_of(&resp), usage),
                Err(err) => Produced::Failed(err),
            }
        }
    }
}

fn stream_event(wire: Wire, value: &Value) -> StreamEvent {
    let (kind, index, delta) = match wire {
        Wire::Resp => (
            value["type"].as_str(),
            value["output_index"].as_u64(),
            value["delta"].as_str(),
        ),
        Wire::Msg => (
            value["type"].as_str(),
            value["index"].as_u64(),
            value["delta"]["text"].as_str(),
        ),
        Wire::Tc => (
            value["object"].as_str(),
            value["choices"][0]["index"].as_u64(),
            value["choices"][0]["text"].as_str(),
        ),
        Wire::Chat | Wire::Emb => (
            value["object"].as_str(),
            value["choices"][0]["index"].as_u64(),
            value["choices"][0]["delta"]["content"].as_str(),
        ),
    };
    StreamEvent {
        kind: kind.unwrap_or_default().to_owned(),
        index,
        delta: delta.filter(|d| !d.is_empty()).map(str::to_owned),
        sequence_number: value["sequence_number"].as_u64(),
    }
}

async fn run_sample(dir: &Path, provider: &str, wire: Wire, mode: Mode) {
    let sample = Sample::load(dir).unwrap();
    let upstream = ReplayUpstream::start(&sample).await.unwrap();
    let model = sample.request["model"].as_str().unwrap_or_default();
    let row = deployment_row(provider, &upstream.base_url, model);
    let base = Url::parse(&upstream.base_url).unwrap();
    let produced = produce(provider, wire, &row, &base, &sample.request).await;
    let mut expect = sample.expect.clone();
    let mut observed = Observed::default();
    match produced {
        Produced::Complete(body, usage) => {
            observed.status = 200;
            observed.body = Some(body);
            observed.usage = Some(usage_meters(&usage));
        }
        Produced::Stream(events, usage, failure) => {
            observed.status = failure.as_ref().map_or(200, |e| e.status.unwrap_or(200));
            observed.events = events.iter().map(|e| stream_event(wire, e)).collect();
            if matches!(wire, Wire::Chat | Wire::Tc) && failure.is_none() {
                observed.events.push(StreamEvent {
                    kind: DONE.to_owned(),
                    index: None,
                    delta: None,
                    sequence_number: None,
                });
            }
            observed.usage = usage.as_ref().map(usage_meters);
        }
        Produced::Failed(err) => {
            observed.status = err.status.unwrap_or_default();
            if let Some(wanted) = expect.error.take() {
                assert_eq!(
                    wanted.code,
                    err.provider_code,
                    "{}: upstream error code",
                    dir.display()
                );
            }
        }
    }
    let upstream_result = upstream.finish();
    let mismatches: Vec<_> = compare(&expect, &observed)
        .into_iter()
        .filter(|m| !matches!(m.field, "F1" | "F7" | "F8" | "F10"))
        .collect();
    assert!(
        mismatches.is_empty(),
        "{} ({mode:?}): {mismatches:?}",
        dir.display()
    );
    upstream_result.unwrap();
}

mod mistral {
    use super::{Mode, Wire, run_cell};

    #[tokio::test]
    async fn chat_non_stream() {
        run_cell(
            &litellm_test_suite::test_id!(),
            "mistral",
            "chat",
            Wire::Chat,
            Mode::NonStream,
        )
        .await;
    }

    #[tokio::test]
    async fn chat_stream() {
        run_cell(
            &litellm_test_suite::test_id!(),
            "mistral",
            "chat",
            Wire::Chat,
            Mode::Stream,
        )
        .await;
    }

    #[tokio::test]
    async fn emb_non_stream() {
        run_cell(
            &litellm_test_suite::test_id!(),
            "mistral",
            "emb",
            Wire::Emb,
            Mode::NonStream,
        )
        .await;
    }

    #[tokio::test]
    async fn chat_error_context_window() {
        run_cell(
            &litellm_test_suite::test_id!(),
            "mistral",
            "chat_error",
            Wire::Chat,
            Mode::NonStream,
        )
        .await;
    }
}

mod deepseek {
    use super::{Mode, Wire, run_cell};

    #[tokio::test]
    async fn chat_non_stream() {
        run_cell(
            &litellm_test_suite::test_id!(),
            "deepseek",
            "chat",
            Wire::Chat,
            Mode::NonStream,
        )
        .await;
    }

    #[tokio::test]
    async fn chat_stream() {
        run_cell(
            &litellm_test_suite::test_id!(),
            "deepseek",
            "chat",
            Wire::Chat,
            Mode::Stream,
        )
        .await;
    }

    #[tokio::test]
    async fn msg_non_stream() {
        run_cell(
            &litellm_test_suite::test_id!(),
            "deepseek",
            "msg",
            Wire::Msg,
            Mode::NonStream,
        )
        .await;
    }

    #[tokio::test]
    async fn msg_stream() {
        run_cell(
            &litellm_test_suite::test_id!(),
            "deepseek",
            "msg",
            Wire::Msg,
            Mode::Stream,
        )
        .await;
    }

    #[tokio::test]
    async fn chat_cache_hit_non_stream() {
        run_cell(
            &litellm_test_suite::test_id!(),
            "deepseek",
            "chat_cache",
            Wire::Chat,
            Mode::NonStream,
        )
        .await;
    }

    #[tokio::test]
    async fn chat_cache_hit_stream() {
        run_cell(
            &litellm_test_suite::test_id!(),
            "deepseek",
            "chat_cache",
            Wire::Chat,
            Mode::Stream,
        )
        .await;
    }
}

mod xai {
    use super::{Mode, Wire, run_cell};

    #[tokio::test]
    async fn chat_non_stream() {
        run_cell(
            &litellm_test_suite::test_id!(),
            "xai",
            "chat",
            Wire::Chat,
            Mode::NonStream,
        )
        .await;
    }

    #[tokio::test]
    async fn chat_stream() {
        run_cell(
            &litellm_test_suite::test_id!(),
            "xai",
            "chat",
            Wire::Chat,
            Mode::Stream,
        )
        .await;
    }

    #[tokio::test]
    async fn resp_non_stream() {
        run_cell(
            &litellm_test_suite::test_id!(),
            "xai",
            "resp",
            Wire::Resp,
            Mode::NonStream,
        )
        .await;
    }

    #[tokio::test]
    async fn resp_stream() {
        run_cell(
            &litellm_test_suite::test_id!(),
            "xai",
            "resp",
            Wire::Resp,
            Mode::Stream,
        )
        .await;
    }

    #[tokio::test]
    async fn chat_tool_call_finish_reason() {
        run_cell(
            &litellm_test_suite::test_id!(),
            "xai",
            "chat_tool_call",
            Wire::Chat,
            Mode::NonStream,
        )
        .await;
    }

    #[tokio::test]
    async fn chat_reasoning_usage_non_stream() {
        run_cell(
            &litellm_test_suite::test_id!(),
            "xai",
            "chat_reasoning",
            Wire::Chat,
            Mode::NonStream,
        )
        .await;
    }

    #[tokio::test]
    async fn chat_reasoning_usage_stream() {
        run_cell(
            &litellm_test_suite::test_id!(),
            "xai",
            "chat_reasoning",
            Wire::Chat,
            Mode::Stream,
        )
        .await;
    }

    #[tokio::test]
    async fn resp_reasoning_usage() {
        run_cell(
            &litellm_test_suite::test_id!(),
            "xai",
            "resp_reasoning",
            Wire::Resp,
            Mode::NonStream,
        )
        .await;
    }
}

mod groq {
    use super::{Mode, Wire, run_cell};

    #[tokio::test]
    async fn chat_non_stream() {
        run_cell(
            &litellm_test_suite::test_id!(),
            "groq",
            "chat",
            Wire::Chat,
            Mode::NonStream,
        )
        .await;
    }

    #[tokio::test]
    async fn chat_stream() {
        run_cell(
            &litellm_test_suite::test_id!(),
            "groq",
            "chat",
            Wire::Chat,
            Mode::Stream,
        )
        .await;
    }

    #[tokio::test]
    async fn chat_response_format_fake_stream() {
        run_cell(
            &litellm_test_suite::test_id!(),
            "groq",
            "chat_response_format",
            Wire::Chat,
            Mode::Stream,
        )
        .await;
    }

    #[tokio::test]
    async fn chat_response_format_non_stream() {
        run_cell(
            &litellm_test_suite::test_id!(),
            "groq",
            "chat_response_format",
            Wire::Chat,
            Mode::NonStream,
        )
        .await;
    }

    #[tokio::test]
    async fn chat_reasoning_non_stream() {
        run_cell(
            &litellm_test_suite::test_id!(),
            "groq",
            "chat_reasoning",
            Wire::Chat,
            Mode::NonStream,
        )
        .await;
    }

    #[tokio::test]
    async fn chat_reasoning_stream() {
        run_cell(
            &litellm_test_suite::test_id!(),
            "groq",
            "chat_reasoning",
            Wire::Chat,
            Mode::Stream,
        )
        .await;
    }
}

mod fireworks_ai {
    use super::{Mode, Wire, run_cell};

    #[tokio::test]
    async fn chat_non_stream() {
        run_cell(
            &litellm_test_suite::test_id!(),
            "fireworks_ai",
            "chat",
            Wire::Chat,
            Mode::NonStream,
        )
        .await;
    }

    #[tokio::test]
    async fn chat_stream() {
        run_cell(
            &litellm_test_suite::test_id!(),
            "fireworks_ai",
            "chat",
            Wire::Chat,
            Mode::Stream,
        )
        .await;
    }

    #[tokio::test]
    async fn tc_non_stream() {
        run_cell(
            &litellm_test_suite::test_id!(),
            "fireworks_ai",
            "tc",
            Wire::Tc,
            Mode::NonStream,
        )
        .await;
    }

    #[tokio::test]
    async fn tc_stream() {
        run_cell(
            &litellm_test_suite::test_id!(),
            "fireworks_ai",
            "tc",
            Wire::Tc,
            Mode::Stream,
        )
        .await;
    }

    #[tokio::test]
    async fn emb_non_stream() {
        run_cell(
            &litellm_test_suite::test_id!(),
            "fireworks_ai",
            "emb",
            Wire::Emb,
            Mode::NonStream,
        )
        .await;
    }

    #[tokio::test]
    async fn chat_response_format_tools() {
        run_cell(
            &litellm_test_suite::test_id!(),
            "fireworks_ai",
            "chat_response_format",
            Wire::Chat,
            Mode::NonStream,
        )
        .await;
    }

    #[tokio::test]
    async fn chat_debug_fields_stripped() {
        run_cell(
            &litellm_test_suite::test_id!(),
            "fireworks_ai",
            "chat_debug",
            Wire::Chat,
            Mode::NonStream,
        )
        .await;
    }
}

mod together_ai {
    use super::{Mode, Wire, run_cell};

    #[tokio::test]
    async fn chat_non_stream() {
        run_cell(
            &litellm_test_suite::test_id!(),
            "together_ai",
            "chat",
            Wire::Chat,
            Mode::NonStream,
        )
        .await;
    }

    #[tokio::test]
    async fn chat_stream() {
        run_cell(
            &litellm_test_suite::test_id!(),
            "together_ai",
            "chat",
            Wire::Chat,
            Mode::Stream,
        )
        .await;
    }

    #[tokio::test]
    async fn tc_non_stream() {
        run_cell(
            &litellm_test_suite::test_id!(),
            "together_ai",
            "tc",
            Wire::Tc,
            Mode::NonStream,
        )
        .await;
    }

    #[tokio::test]
    async fn tc_stream() {
        run_cell(
            &litellm_test_suite::test_id!(),
            "together_ai",
            "tc",
            Wire::Tc,
            Mode::Stream,
        )
        .await;
    }

    #[tokio::test]
    async fn emb_non_stream() {
        run_cell(
            &litellm_test_suite::test_id!(),
            "together_ai",
            "emb",
            Wire::Emb,
            Mode::NonStream,
        )
        .await;
    }

    #[tokio::test]
    async fn chat_reasoning_non_stream() {
        run_cell(
            &litellm_test_suite::test_id!(),
            "together_ai",
            "chat_reasoning",
            Wire::Chat,
            Mode::NonStream,
        )
        .await;
    }

    #[tokio::test]
    async fn chat_reasoning_stream() {
        run_cell(
            &litellm_test_suite::test_id!(),
            "together_ai",
            "chat_reasoning",
            Wire::Chat,
            Mode::Stream,
        )
        .await;
    }

    #[tokio::test]
    async fn chat_error_context_window() {
        run_cell(
            &litellm_test_suite::test_id!(),
            "together_ai",
            "chat_error",
            Wire::Chat,
            Mode::NonStream,
        )
        .await;
    }
}
