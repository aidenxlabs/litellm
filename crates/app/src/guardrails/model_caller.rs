//! The model calls of LLM-backed guardrails (§8.20.5): each call is an internal chat request made
//! as the caller of the request it belongs to, through the same pipeline, so it is admitted,
//! limited, routed and billed under the caller's scopes and hard budgets, and is never
//! guardrailed again.

use std::future::Future;
use std::sync::{Arc, OnceLock, Weak};
use std::time::{Duration, Instant};

use futures_util::future::BoxFuture;
use litellm_domain::billing::{Slot, UsageOrigin};
use litellm_domain::ids::RequestId;
use litellm_domain::router::UpstreamErrorClass;
use litellm_ports::billing::OperationKey;
use litellm_ports::guardrail::{
    DecideReply, EmbedReply, ImageCallRequest, ModelCallError, ModelCallReply, ModelCallRequest,
    ModelCaller, PredicateQuestion,
};
use litellm_ports::provider::UpstreamError;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use tracing::Instrument;

use super::binder::RequestModelsFactory;
use super::runner::RequestModels;
use crate::auth::Principal;
use crate::error::AppError;
use crate::identity::api_auth::ApiAuthentication;
use crate::inference::{
    CallPipeline, CallResponse, ChatEndpoint, EmbeddingsEndpoint, InternalCall, PipelineServices,
    ResponseBody,
};
use crate::platform::decisions::DecisionsEndpoint;
use crate::request_log::RequestLogContext;
use crate::subcall::internal_inbound;

/// The longest a guardrail's model call may take. It is the latest end of the call's request
/// budget ([`InternalCall::deadline`]), earlier when the check that makes the call ends before it
/// ([`ModelCaller::bounded_by`]), so the adapter itself gives up there with a timeout and the call
/// settles as a failed attempt (§8.7.1), never abandoned with its operation dispatched (user ruling
/// 262).
const CALL_TIMEOUT: Duration = Duration::from_secs(60);

/// Makes a [`ModelCaller`] per request over the pipeline services. The services hold the binder
/// that holds this factory, so the link is made once the services exist.
pub struct PipelineModels<A: ApiAuthentication> {
    services: OnceLock<Weak<PipelineServices<A>>>,
}

impl<A: ApiAuthentication> Default for PipelineModels<A> {
    fn default() -> PipelineModels<A> {
        PipelineModels {
            services: OnceLock::new(),
        }
    }
}

impl<A: ApiAuthentication> PipelineModels<A> {
    pub fn connect(&self, services: &Arc<PipelineServices<A>>) {
        if self.services.set(Arc::downgrade(services)).is_err() {
            tracing::error!("the guardrail model caller was connected twice");
        }
    }
}

impl<A: ApiAuthentication + 'static> RequestModelsFactory for PipelineModels<A> {
    fn for_request(&self, principal: &Principal, parent: RequestId) -> RequestModels {
        RequestModels(Arc::new(RequestCaller {
            services: self.services.get().cloned().unwrap_or_default(),
            principal: Arc::new(principal.clone()),
            parent: OperationKey {
                request_id: parent,
                attempt_index: 0,
                part_index: 0,
                slot: Slot::PRIMARY,
            },
            deadline: None,
        }))
    }
}

struct RequestCaller<A: ApiAuthentication> {
    services: Weak<PipelineServices<A>>,
    principal: Arc<Principal>,
    parent: OperationKey,
    /// The end of the check the calls are made for; `None` outside one.
    deadline: Option<Instant>,
}

fn chat_request(group: &str, req: &ModelCallRequest) -> Value {
    let system = req
        .system
        .iter()
        .map(|text| json!({ "role": "system", "content": text }));
    let messages: Vec<Value> = system
        .chain(std::iter::once(
            json!({ "role": "user", "content": req.user }),
        ))
        .collect();
    let body = json!({ "model": group, "messages": messages, "stream": false });
    match (req.max_output_tokens, body) {
        (Some(max), Value::Object(mut object)) => {
            object.insert("max_tokens".to_owned(), json!(max));
            Value::Object(object)
        }
        (_, body) => body,
    }
}

fn image_chat_request(group: &str, req: &ImageCallRequest) -> Value {
    let system = req
        .system
        .iter()
        .map(|text| json!({ "role": "system", "content": text }));
    let parts: Vec<Value> = req
        .images
        .iter()
        .map(|image| json!({ "type": "image_url", "image_url": { "url": image.data_url() } }))
        .collect();
    let messages: Vec<Value> = system
        .chain(std::iter::once(json!({ "role": "user", "content": parts })))
        .collect();
    let mut body = json!({ "model": group, "messages": messages, "stream": false });
    if let (Some(max), Some(object)) = (req.max_output_tokens, body.as_object_mut()) {
        object.insert("max_tokens".to_owned(), json!(max));
    }
    body
}

fn failure(error: &AppError) -> ModelCallError {
    match error {
        AppError::Admission(_) | AppError::Auth(_) | AppError::Control(_) => {
            ModelCallError::Rejected
        }
        AppError::Upstream(UpstreamError {
            class: UpstreamErrorClass::Timeout,
            ..
        })
        | AppError::UpstreamFallbacksSkipped {
            error:
                UpstreamError {
                    class: UpstreamErrorClass::Timeout,
                    ..
                },
            ..
        } => ModelCallError::Timeout,
        AppError::ModelNotFound | AppError::ModelUnavailable { .. } | AppError::Routing(_) => {
            ModelCallError::Unavailable
        }
        _ => ModelCallError::Unavailable,
    }
}

fn reply_of(response: &Value) -> Option<ModelCallReply> {
    let text = response
        .pointer("/choices/0/message/content")?
        .as_str()?
        .to_owned();
    let count = |pointer: &str| {
        response
            .pointer(pointer)
            .and_then(Value::as_u64)
            .unwrap_or_default()
    };
    Some(ModelCallReply {
        text,
        tokens_in: count("/usage/prompt_tokens"),
        tokens_out: count("/usage/completion_tokens"),
    })
}

fn embed_request(group: &str, inputs: &[String]) -> Value {
    json!({ "model": group, "input": inputs, "encoding_format": "float" })
}

fn vectors_of(response: &Value, expected: usize) -> Option<Vec<Vec<f32>>> {
    let data = response.get("data")?.as_array()?;
    if data.len() != expected {
        return None;
    }
    data.iter()
        .enumerate()
        .map(|(position, item)| {
            let in_place = item
                .get("index")
                .is_none_or(|index| index.as_u64() == u64::try_from(position).ok());
            if !in_place {
                return None;
            }
            item.get("embedding")?
                .as_array()?
                .iter()
                .map(|n| n.as_f64().map(|v| v as f32))
                .collect()
        })
        .collect()
}

fn decide_request(group: &str, text: &str, questions: &[PredicateQuestion]) -> Value {
    let questions: Vec<Value> = questions
        .iter()
        .map(|q| json!({ "type": "predicate", "name": q.name, "instructions": q.instructions }))
        .collect();
    json!({ "model": group, "input": text, "questions": questions })
}

fn probabilities_of(response: &Value, questions: &[PredicateQuestion]) -> Option<Vec<Option<f64>>> {
    let answers = response.get("answers")?.as_array()?;
    Some(
        questions
            .iter()
            .map(|question| {
                let answer = answers.iter().find(|answer| {
                    answer.get("name").and_then(Value::as_str) == Some(question.name.as_str())
                })?;
                if answer.get("type").and_then(Value::as_str) != Some("predicate") {
                    return None;
                }
                answer
                    .get("probability")
                    .and_then(Value::as_f64)
                    .filter(|probability| (0.0..=1.0).contains(probability))
            })
            .collect(),
    )
}

impl<A: ApiAuthentication> RequestCaller<A> {
    /// The internal call a model call of this request is made as: a system-origin child of the
    /// request, not guardrailed again, without plugins, its request budget ending
    /// [`CALL_TIMEOUT`] from now or with the check it is made for, whichever comes first.
    fn internal_call(&self, single_attempt: bool) -> InternalCall {
        let now = Instant::now();
        let latest = now.checked_add(CALL_TIMEOUT).unwrap_or(now);
        InternalCall {
            parent: Some(self.parent),
            origin: UsageOrigin::System,
            single_attempt,
            part_index: 0,
            guarded: false,
            run_gateway_plugins: false,
            job_budget: None,
            deadline: Some(
                self.deadline
                    .map_or(latest, |check_end| check_end.min(latest)),
            ),
        }
    }
}

impl<A: ApiAuthentication + 'static> RequestCaller<A> {
    /// Runs `call` on a task of its own, in the request log context of the request, and waits for
    /// it. A check that stops waiting (its instance's `timeout_ms`) drops only the wait: the call
    /// runs on to the end of its request budget, which ends with the check, and settles there like
    /// any failed attempt instead of being abandoned with its operation dispatched (user ruling
    /// 262).
    async fn detached<T: Send + 'static>(
        services: &PipelineServices<A>,
        call: impl Future<Output = Result<T, AppError>> + Send + 'static,
    ) -> Result<T, ModelCallError> {
        let log = RequestLogContext::current();
        let task = services.tasks.spawn(
            async move {
                match log {
                    Some(log) => log.scope(call).await,
                    None => call.await,
                }
            }
            .instrument(tracing::Span::current()),
        );
        task.await
            .map_err(|error| {
                tracing::error!(event = "guardrail_model_call_task_failed", %error);
                ModelCallError::Unavailable
            })?
            .map_err(|error| failure(&error))
    }

    /// One non-streamed chat call through the pipeline as a child of the request: admitted,
    /// limited, routed and billed under the caller's scopes, a model with no price refused.
    async fn chat(&self, body: Value) -> Result<ModelCallReply, ModelCallError> {
        let services = self.services.upgrade().ok_or(ModelCallError::Unavailable)?;
        let request = serde_json::from_value(body).map_err(|_| ModelCallError::Rejected)?;
        let pipeline = CallPipeline::<ChatEndpoint, A>::new(Arc::clone(&services));
        let (principal, call) = (Arc::clone(&self.principal), self.internal_call(false));
        let CallResponse { body, .. } = Self::detached(&services, async move {
            let inbound =
                internal_inbound("/internal/guardrail-model-call", CancellationToken::new());
            pipeline
                .run_internal(principal, inbound, request, call)
                .await
        })
        .await?;
        let ResponseBody::Complete(response) = body else {
            return Err(ModelCallError::Unavailable);
        };
        let value = serde_json::to_value(response).map_err(|_| ModelCallError::Unavailable)?;
        reply_of(&value).ok_or(ModelCallError::Unavailable)
    }
}

impl<A: ApiAuthentication + 'static> ModelCaller for RequestCaller<A> {
    fn call<'a>(
        &'a self,
        group: &'a str,
        req: ModelCallRequest,
    ) -> BoxFuture<'a, Result<ModelCallReply, ModelCallError>> {
        Box::pin(async move { self.chat(chat_request(group, &req)).await })
    }

    fn call_with_images<'a>(
        &'a self,
        group: &'a str,
        req: ImageCallRequest,
    ) -> BoxFuture<'a, Result<ModelCallReply, ModelCallError>> {
        Box::pin(async move { self.chat(image_chat_request(group, &req)).await })
    }

    fn embed<'a>(
        &'a self,
        group: &'a str,
        inputs: Vec<String>,
    ) -> BoxFuture<'a, Result<EmbedReply, ModelCallError>> {
        Box::pin(async move {
            let services = self.services.upgrade().ok_or(ModelCallError::Unavailable)?;
            let request = serde_json::from_value(embed_request(group, &inputs))
                .map_err(|_| ModelCallError::Rejected)?;
            let pipeline = CallPipeline::<EmbeddingsEndpoint, A>::new(Arc::clone(&services));
            let (principal, call) = (Arc::clone(&self.principal), self.internal_call(false));
            let CallResponse { body, .. } = Self::detached(&services, async move {
                let inbound =
                    internal_inbound("/internal/guardrail-model-call", CancellationToken::new());
                pipeline
                    .run_internal(principal, inbound, request, call)
                    .await
            })
            .await?;
            let ResponseBody::Complete(response) = body else {
                return Err(ModelCallError::Unavailable);
            };
            let value = serde_json::to_value(response).map_err(|_| ModelCallError::Unavailable)?;
            let vectors = vectors_of(&value, inputs.len()).ok_or(ModelCallError::Unavailable)?;
            let tokens_in = value
                .pointer("/usage/prompt_tokens")
                .and_then(Value::as_u64)
                .unwrap_or_default();
            Ok(EmbedReply { vectors, tokens_in })
        })
    }

    fn decide<'a>(
        &'a self,
        group: &'a str,
        text: String,
        questions: Vec<PredicateQuestion>,
    ) -> BoxFuture<'a, Result<DecideReply, ModelCallError>> {
        Box::pin(async move {
            let services = self.services.upgrade().ok_or(ModelCallError::Unavailable)?;
            let request = serde_json::from_value(decide_request(group, &text, &questions))
                .map_err(|_| ModelCallError::Rejected)?;
            let pipeline = CallPipeline::<DecisionsEndpoint, A>::new(Arc::clone(&services));
            let (principal, call) = (Arc::clone(&self.principal), self.internal_call(true));
            let CallResponse { body, .. } = Self::detached(&services, async move {
                let inbound =
                    internal_inbound("/internal/guardrail-model-call", CancellationToken::new());
                pipeline
                    .run_internal(principal, inbound, request, call)
                    .await
            })
            .await?;
            let ResponseBody::Complete(response) = body else {
                return Err(ModelCallError::Unavailable);
            };
            let value = serde_json::to_value(response).map_err(|_| ModelCallError::Unavailable)?;
            let probabilities =
                probabilities_of(&value, &questions).ok_or(ModelCallError::Unavailable)?;
            let count = |pointer: &str| {
                value
                    .pointer(pointer)
                    .and_then(Value::as_u64)
                    .unwrap_or_default()
            };
            Ok(DecideReply {
                probabilities,
                tokens_in: count("/usage/input_tokens"),
                tokens_out: count("/usage/output_tokens"),
            })
        })
    }

    fn bounded_by(&self, deadline: Instant) -> Option<Arc<dyn ModelCaller>> {
        Some(Arc::new(RequestCaller {
            services: Weak::clone(&self.services),
            principal: Arc::clone(&self.principal),
            parent: self.parent,
            deadline: Some(self.deadline.map_or(deadline, |own| own.min(deadline))),
        }))
    }
}
