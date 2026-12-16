//! The `/v1/utils/*` token and cost tools (design §8.2, appendix A.4.1): `tokenize` and
//! `detokenize` under the public tokenizer of the group's deployment, `cost` of a usage in each
//! wire shape the gateway reads, and the parameter table of a group served by two providers.

use litellm_app::error::AppError;
use litellm_app::inference::utils::Utils;
use litellm_domain::admission::models::ModelGroupKind;
use litellm_domain::money::Money;
use litellm_infra_tokenizer::{Encoding, TiktokenTokenizer};
use litellm_ports::tokenizer::Tokenizer;
use serde_json::{Value, json};

use super::count_tokens::limited;
use super::rig::{Rig, STUB, TOKENIZING, closed_base};
use super::stream::quick;
use super::success::PRICED_MODEL;
use crate::support::bounded;

const TEXT: &str = "the quick brown fox jumps over the lazy dog";

async fn served(rig: &mut Rig, name: &str, deployments: &[(&str, &str)]) {
    let group = rig.group(name, ModelGroupKind::Exact, quick(|_| {})).await;
    for (provider, model) in deployments {
        rig.deployment(group, provider, closed_base(), model).await;
    }
    rig.publish().await;
}

fn refused_with(error: &AppError, expected: &str) -> bool {
    matches!(error, AppError::InvalidRequest { reason } if reason.contains(expected))
}

#[tokio::test]
async fn tokenize_and_detokenize_round_trip_under_the_groups_public_tokenizer() {
    bounded(async {
        let mut rig = Rig::open("utils_tokenize", limited(100)).await;
        served(&mut rig, "tokens", &[(TOKENIZING, "mistral-small-latest")]).await;
        let utils = Utils::new(rig.services());
        let expected = TiktokenTokenizer::new(Encoding::O200kBase)
            .unwrap()
            .encode(TEXT)
            .unwrap();

        let tokenized = utils
            .tokenize(&rig.inbound(json!({ "model": "tokens", "text": TEXT }), &[]))
            .await
            .unwrap()
            .answer;
        assert_eq!(tokenized.model, "tokens");
        assert_eq!(tokenized.tokenizer, "o200k_base");
        assert_eq!(tokenized.tokens, expected);
        assert_eq!(tokenized.count, expected.len());

        let detokenized = utils
            .detokenize(&rig.inbound(
                json!({ "model": "tokens", "tokens": tokenized.tokens }),
                &[],
            ))
            .await
            .unwrap()
            .answer;
        assert_eq!(detokenized.model, "tokens");
        assert_eq!(detokenized.tokenizer, "o200k_base");
        assert_eq!(detokenized.text, TEXT);
        assert_eq!(
            rig.stack.operations().await,
            0,
            "a tokenizer call bills nothing"
        );
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn detokenize_refuses_an_id_outside_the_tokenizer_and_both_refuse_a_malformed_body() {
    bounded(async {
        let mut rig = Rig::open("utils_detokenize_refusals", limited(100)).await;
        served(&mut rig, "tokens", &[(TOKENIZING, "mistral-small-latest")]).await;
        let utils = Utils::new(rig.services());

        let unknown = utils
            .detokenize(&rig.inbound(
                json!({ "model": "tokens", "tokens": [4_000_000_000u32] }),
                &[],
            ))
            .await
            .unwrap_err();
        assert!(
            refused_with(
                &unknown,
                "token id 4000000000 is not in the model's tokenizer"
            ),
            "{unknown:?}"
        );

        let no_text = utils
            .tokenize(&rig.inbound(json!({ "model": "tokens" }), &[]))
            .await
            .unwrap_err();
        assert!(
            refused_with(&no_text, r#"the request must be {"model", "text"}"#),
            "{no_text:?}"
        );
        let no_tokens = utils
            .detokenize(&rig.inbound(json!({ "model": "tokens", "text": TEXT }), &[]))
            .await
            .unwrap_err();
        assert!(
            refused_with(&no_tokens, r#"the request must be {"model", "tokens"}"#),
            "{no_tokens:?}"
        );
        let missing = utils
            .tokenize(&rig.inbound(json!({ "model": "missing", "text": TEXT }), &[]))
            .await
            .unwrap_err();
        assert!(matches!(missing, AppError::ModelNotFound), "{missing:?}");
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn tokenize_refuses_a_group_whose_deployments_name_no_public_tokenizer() {
    bounded(async {
        let mut rig = Rig::open("utils_tokenize_private", limited(100)).await;
        served(&mut rig, "private", &[(STUB, PRICED_MODEL)]).await;
        let utils = Utils::new(rig.services());
        let refused = utils
            .tokenize(&rig.inbound(json!({ "model": "private", "text": TEXT }), &[]))
            .await
            .unwrap_err();
        assert!(
            refused_with(&refused, "the model has no public tokenizer"),
            "{refused:?}"
        );
        let refused = utils
            .detokenize(&rig.inbound(json!({ "model": "private", "tokens": [1, 2] }), &[]))
            .await
            .unwrap_err();
        assert!(
            refused_with(&refused, "the model has no public tokenizer"),
            "{refused:?}"
        );
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn cost_prices_the_same_usage_alike_in_the_chat_responses_and_messages_shapes() {
    bounded(async {
        let mut rig = Rig::open("utils_cost_shapes", limited(100)).await;
        served(&mut rig, "priced", &[(STUB, PRICED_MODEL)]).await;
        let utils = Utils::new(rig.services());
        let shapes = [
            json!({ "model": "priced",
                    "usage": { "prompt_tokens": 1000, "completion_tokens": 500, "total_tokens": 1500 } }),
            json!({ "model": "priced", "object": "response",
                    "usage": { "input_tokens": 1000, "output_tokens": 500, "total_tokens": 1500 } }),
            json!({ "model": "priced",
                    "usage": { "input_tokens": 1000, "output_tokens": 500 } }),
        ];
        let mut costs = Vec::new();
        for body in shapes {
            let costed = utils
                .cost(&rig.inbound(body.clone(), &[]))
                .await
                .unwrap()
                .answer;
            assert_eq!(costed.model, "priced", "{body}");
            assert!(costed.cost > Money::ZERO, "{body}");
            assert!(!costed.lines.is_empty(), "{body}");
            assert!(
                costed.price_missing.is_empty(),
                "input and output are priced: {body}"
            );
            costs.push(costed.cost);
        }
        assert!(
            costs.windows(2).all(|pair| pair[0] == pair[1]),
            "one usage costs the same in every shape: {costs:?}"
        );
        assert_eq!(rig.stack.operations().await, 0, "a cost call bills nothing");
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn cost_refuses_a_body_without_a_readable_usage() {
    bounded(async {
        let mut rig = Rig::open("utils_cost_refusals", limited(100)).await;
        served(&mut rig, "priced", &[(STUB, PRICED_MODEL)]).await;
        let utils = Utils::new(rig.services());
        let cases: [(Value, &str); 8] = [
            (json!([1, 2]), "the request body must be a JSON object"),
            (
                json!({ "usage": { "prompt_tokens": 1, "completion_tokens": 1 } }),
                "the request must name a model",
            ),
            (
                json!({ "model": "priced", "usage": 7 }),
                "the request must carry a `usage` object",
            ),
            (
                json!({ "model": "priced", "usage": { "total_tokens": 7 } }),
                "the `usage` object names neither prompt_tokens nor input_tokens",
            ),
            (
                json!({ "model": "priced", "usage": { "prompt_tokens": "many", "completion_tokens": 1 } }),
                "the `usage` object is not a usage this gateway reads",
            ),
            (
                json!({ "model": "priced", "service_tier": "turbo",
                        "usage": { "prompt_tokens": 1, "completion_tokens": 1 } }),
                "usage: unknown service tier `turbo`",
            ),
            (
                json!({ "model": "priced", "usage": { "prompt_tokens": 1, "completion_tokens": 1,
                        "prompt_tokens_details": { "cached_tokens": 5 } } }),
                "usage: cached tokens 5 exceed prompt tokens 1",
            ),
            (
                json!({ "model": "priced", "usage": { "input_tokens": 3 } }),
                "usage: provider did not report required field `output_tokens`",
            ),
        ];
        for (body, reason) in cases {
            let refused = utils
                .cost(&rig.inbound(body.clone(), &[]))
                .await
                .unwrap_err();
            assert!(refused_with(&refused, reason), "{body}: {refused:?}");
        }
        let missing = utils
            .cost(&rig.inbound(
                json!({ "model": "missing", "usage": { "input_tokens": 1, "output_tokens": 1 } }),
                &[],
            ))
            .await
            .unwrap_err();
        assert!(matches!(missing, AppError::ModelNotFound), "{missing:?}");
        rig.close().await;
    })
    .await;
}

#[tokio::test]
async fn supported_params_of_two_providers_keeps_only_the_shared_names_in_the_intersection() {
    bounded(async {
        let mut rig = Rig::open("utils_params_pair", limited(100)).await;
        served(
            &mut rig,
            "pair",
            &[(TOKENIZING, "mistral-small-latest"), (STUB, PRICED_MODEL)],
        )
        .await;
        served(&mut rig, "single", &[(TOKENIZING, "mistral-small-latest")]).await;
        let utils = Utils::new(rig.services());
        let pair = utils
            .supported_params(&rig.inbound(json!({}), &[]), "pair")
            .await
            .unwrap()
            .answer;
        let single = utils
            .supported_params(&rig.inbound(json!({}), &[]), "single")
            .await
            .unwrap()
            .answer;
        assert!(!single.union.is_empty());
        assert!(
            single.union.iter().all(|name| pair.union.contains(name)),
            "the union keeps every parameter of either deployment"
        );
        assert!(pair.union.iter().any(|name| name == "stream_options"));
        let shared: Vec<String> = single
            .union
            .iter()
            .filter(|name| *name == "stream_options")
            .cloned()
            .collect();
        assert_eq!(
            pair.intersection, shared,
            "the chat stub supports only stream_options, so only it can be shared"
        );
        rig.close().await;
    })
    .await;
}
