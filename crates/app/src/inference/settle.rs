//! Settlement of a call's operations (design §4.2 steps 8–10, §8.7.1): the pricing of an
//! operation, the items of each way a call ends, and the retries of a ledger write that
//! PostgreSQL did not confirm.

use std::collections::BTreeSet;
use std::sync::{Arc, OnceLock, Weak};

use litellm_domain::billing::{CallEnd, PartialEvidence, PartialReason, partial_usage};
use litellm_domain::cost::apply::PricingContext;
use litellm_domain::cost::catalog::CatalogEntry;
use litellm_domain::cost::price::{Adjustments, Prices};
use litellm_domain::cost::version::PriceVersion;
use litellm_domain::ids::OperationId;
use litellm_domain::ids::{DeploymentId, ModelGroupId};
use litellm_domain::integrations::policy::{ContentMode, RequestOverride};
use litellm_domain::usage::detail::UsageDetail;
use litellm_domain::usage::{ServiceUnit, Usage, UsageSource};
use litellm_ports::billing::{OperationKey, SettleItem, Settled};
use litellm_ports::config::DeploymentRow;
use litellm_ports::provider::{DeploymentView, ProviderId, ProviderRegistry, UpstreamError};
use litellm_ports::telemetry::TokenDirections;
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use super::CallEndpoint;
use super::services::{CallAdmission, PipelineServices};
use crate::admission::{SettleError, SettleRetry, Ticket};
use crate::auth::Principal;
use crate::billing::{Pricing, ledger_retry_pause, settle_item_for_end, settle_item_partial_usage};
use crate::error::AppError;
use crate::identity::api_auth::ApiAuthentication;
use crate::integrations::CallContent;

/// An attempt's admitted operation, resolved once before the dispatch so that nothing after it
/// can fail to find the operation or its admission time.
#[derive(Debug, Clone, Copy)]
pub(super) struct Admitted {
    pub(super) op: OperationId,
    pub(super) key: OperationKey,
    pub(super) event_at: jiff::Timestamp,
    /// When the operation moved to dispatched; `None` before the dispatch.
    pub(super) dispatched: Option<jiff::Timestamp>,
    /// When the stream committed its first chunks; only a stream has one.
    pub(super) first_token: Option<jiff::Timestamp>,
}

impl Admitted {
    pub(super) fn of(ticket: &Ticket, key: &OperationKey) -> Result<Admitted, AppError> {
        let op = ticket.operation(key).ok_or(AppError::Internal(
            "the attempt's operation was not admitted",
        ))?;
        let event_at = ticket
            .operations()
            .iter()
            .find(|admitted| admitted.key == *key)
            .map(|admitted| admitted.event_at)
            .ok_or(AppError::Internal(
                "the attempt's operation was not admitted",
            ))?;
        Ok(Admitted {
            op,
            key: *key,
            event_at,
            dispatched: None,
            first_token: None,
        })
    }
}

/// The prices an operation settles under: its catalog entry (a model the catalog does not price
/// settles with no rates, so its usage is reported as `price_missing`, §8.4.2.3) and the pricing
/// context of its admission.
pub(crate) struct OwnedPricing {
    prices: Prices,
    adjustments: Adjustments,
    ctx: PricingContext,
}

impl OwnedPricing {
    pub(crate) fn new(
        entry: Option<&CatalogEntry>,
        event_at: jiff::Timestamp,
        version: PriceVersion,
    ) -> OwnedPricing {
        OwnedPricing::from_rates(
            entry.map(|e| (e.lowered.prices.clone(), e.lowered.adjustments.clone())),
            event_at,
            version,
        )
    }

    /// Pricing over the rates of `rates`, none settling with no rates (usage reported as
    /// `price_missing`).
    pub(crate) fn from_rates(
        rates: Option<(Prices, Adjustments)>,
        event_at: jiff::Timestamp,
        version: PriceVersion,
    ) -> OwnedPricing {
        let (prices, adjustments) = rates.unwrap_or_default();
        OwnedPricing {
            prices,
            adjustments,
            ctx: PricingContext {
                at: event_at,
                explicit_cache: false,
                price_version: version,
            },
        }
    }

    pub(crate) fn view(&self) -> Pricing<'_> {
        Pricing {
            prices: &self.prices,
            adjustments: &self.adjustments,
            ctx: self.ctx,
        }
    }
}

/// What a call to a deployment served: the model call detail of its usage event.
pub(super) fn llm_detail(
    requested: ModelGroupId,
    served: ModelGroupId,
    deployment: DeploymentId,
    provider: &str,
    captured: Option<&str>,
    usage: Usage,
) -> UsageDetail {
    UsageDetail::Llm {
        requested_group: requested,
        served_group: served,
        deployment,
        provider: provider.to_owned(),
        captured_model: captured.map(str::to_owned),
        usage,
        cache_hit: false,
    }
}

/// How a successful call ends: on the upstream's own figures, or on the adapter's estimate.
pub(crate) fn completed(usage: &Usage) -> CallEnd {
    match usage.usage_source {
        UsageSource::Upstream => CallEnd::CompletedWithUsage,
        UsageSource::Estimated => CallEnd::CompletedEstimated,
    }
}

/// How a failed attempt ends (§8.7.1, user ruling 245): a request that never left is not invoked;
/// a status the adapter contract declares as not billed is proven zero; a failure after the send
/// and before any byte of an answer ([`UpstreamError::failed_before_answer`]: a 5xx, a timeout,
/// a reset) is partial, settled on the estimate of [`PartialEvidence::unanswered`] and never left
/// uncertain; any other failure after the send is an answer the gateway received and could not use
/// (an unreadable body), which cannot prove that nothing was generated and settles as unknown.
pub(crate) fn failed(error: &UpstreamError, proven_zero: &BTreeSet<u16>) -> CallEnd {
    failed_as(error, proven_zero, error.failed_before_answer())
}

/// How an attempt whose stream failed before its commit point ends (§8.3, user ruling 245): no
/// content of the answer reached the gateway, so any failure on the upstream's side
/// ([`UpstreamError::failed_upstream_side`], an error event of the stream included) is one before
/// any answer; otherwise as [`failed`].
pub(super) fn failed_before_commit(error: &UpstreamError, proven_zero: &BTreeSet<u16>) -> CallEnd {
    failed_as(error, proven_zero, error.failed_upstream_side())
}

/// The statuses `deployment`'s adapter declares as not billed (`Provider::proven_zero_statuses`,
/// §8.7.1), the set [`failed`] judges a failure of a call to it against; empty without an adapter
/// or a base URL, so nothing is proven zero then. The one lookup of the attempts, the attached
/// operations (user ruling 254) and the realtime sessions.
pub(crate) fn proven_zero_of(
    providers: &ProviderRegistry,
    deployment: &DeploymentRow,
    captured: Option<&str>,
) -> BTreeSet<u16> {
    let (Some(ports), Some(base)) = (
        providers.get(&ProviderId(deployment.provider.clone())),
        super::pipeline::deployment_url(deployment),
    ) else {
        return BTreeSet::new();
    };
    ports.provider().proven_zero_statuses(&DeploymentView {
        row: deployment,
        captured_model: captured,
        base_url: &base,
        client_base: false,
        provider_params: &deployment.params.provider,
        flags: None,
    })
}

impl<A: ApiAuthentication> PipelineServices<A> {
    /// [`proven_zero_of`] over these services' providers: what an attached runtime judges a
    /// failure of its upstream against without reaching the provider registry itself.
    pub(crate) fn proven_zero(
        &self,
        deployment: &DeploymentRow,
        captured: Option<&str>,
    ) -> BTreeSet<u16> {
        proven_zero_of(&self.providers, deployment, captured)
    }
}

/// [`failed`] with `unanswered` saying whether the failure came before any answer.
fn failed_as(error: &UpstreamError, proven_zero: &BTreeSet<u16>, unanswered: bool) -> CallEnd {
    match (error.sent, error.status) {
        (false, _) => CallEnd::NotInvoked,
        (true, Some(status)) if proven_zero.contains(&status) => CallEnd::ErrorBeforeCommit {
            no_charge_declared: true,
        },
        (true, _) if unanswered => CallEnd::Partial {
            reason: PartialReason::UpstreamFailedBeforeAnswer,
        },
        (true, _) => CallEnd::ErrorBeforeCommit {
            no_charge_declared: false,
        },
    }
}

/// The usage a call of endpoint `E` settles on under `evidence`: the endpoint's own units when it
/// does not bill by tokens, else the token rule of §8.7.1 over `admitted_prompt`.
pub(crate) fn evidence_usage<E: CallEndpoint>(
    req: &E::Req,
    evidence: &PartialEvidence,
    admitted_prompt: u64,
) -> Result<Usage, AppError> {
    match E::partial_usage(req, evidence, admitted_prompt) {
        Some(usage) => Ok(usage),
        None => partial_usage(evidence, admitted_prompt)
            .map_err(|_| AppError::Internal("the partial evidence overflows")),
    }
}

/// The images and the seconds of video a call generated, as the media metrics count them.
pub(super) fn media_generated(usage: &Usage) -> (u64, u64) {
    let units = |pick: fn(&ServiceUnit) -> bool| {
        usage
            .service
            .iter()
            .filter(|(unit, _)| pick(unit))
            .map(|(_, quantity)| Decimal::from(*quantity).ceil().to_u64().unwrap_or(0))
            .fold(0, u64::saturating_add)
    };
    let images = units(|unit| matches!(unit, ServiceUnit::ImageCount { .. }));
    let video = units(|unit| matches!(unit, ServiceUnit::VideoOutSeconds { .. }));
    (usage.image_out.saturating_add(images), video)
}

/// The tokens a call used, as the rate limiter counts them.
pub(super) fn tokens_of(usage: &Usage) -> u64 {
    [
        usage.input_uncached,
        usage.cache_read,
        usage.cache_write_5m,
        usage.cache_write_1h,
        usage.cache_write_12h,
        usage.audio_in,
        usage.cache_read_audio,
        usage.output_text,
        usage.output_reasoning,
    ]
    .into_iter()
    .fold(0, u64::saturating_add)
}

/// The token directions of a call beyond input and output, as the token metric counts them.
pub(super) fn extra_tokens(usage: &Usage) -> TokenDirections {
    TokenDirections {
        cache_read: usage.cache_read,
        cache_write: [
            usage.cache_write_5m,
            usage.cache_write_1h,
            usage.cache_write_12h,
        ]
        .into_iter()
        .fold(0, u64::saturating_add),
        reasoning: usage.output_reasoning,
        audio_in: usage.audio_in,
        audio_out: usage.audio_out,
    }
}

/// The settlement item of an attempt that ended as `end` without completing (see [`failed`]): a
/// partial end settles on [`PartialEvidence::unanswered`] at the usage `estimate` gives for it
/// (the input counted at admission), any other end as [`settle_item_for_end`] settles it.
pub(crate) fn failed_item(
    op: OperationId,
    end: CallEnd,
    detail: UsageDetail,
    pricing: &Pricing<'_>,
    estimate: impl FnOnce(&PartialEvidence) -> Result<Usage, AppError>,
) -> Result<SettleItem, AppError> {
    match end {
        CallEnd::Partial { reason } => {
            let evidence = PartialEvidence::unanswered(reason);
            let usage = estimate(&evidence)?;
            settle_item_partial_usage(op, evidence, usage, detail, pricing)
        }
        end => settle_item_for_end(op, end, detail, pricing),
    }
    .map_err(|_| AppError::Internal("the failed attempt cannot be settled"))
}

/// Settles `items` and `ticket`'s remaining reservations, retrying a write PostgreSQL did not
/// confirm (§4.2 step 8, E-FR-1 ⑤); `actual_tokens` is what the rate limiter settles to. The one
/// settlement retry loop of every call path (ruling 145).
///
/// A ticket holding dispatched operations ([`Ticket::lease`]) keeps its ticket and items and
/// retries, paced by [`ledger_retry_pause`]: its measured usage exists nowhere else. PostgreSQL
/// that comes back finds the operations still held (writes are fenced by the lease generation, and
/// recovery takes no dispatched operation over for one lease TTL after it observes PostgreSQL
/// back, D8), or taken over, and then [`CallAdmission::settle`] submits the usage as evidence
/// (`submit_evidence`, §8.7.1). A retry never settles twice: a settled operation reads back its
/// result. The request waits at most one lease TTL ([`Ticket::lease_ttl`]) from the first
/// unconfirmed attempt (ruling 148); past it the ticket and the items go to the background
/// submitter ([`CallAdmission::settle_later`], [`SettlementSubmitter`]), which goes on with the
/// same loop, and the request answers [`AppError::SettlementUnavailable`]. When nothing can take
/// them over, the request keeps them and goes on retrying (an ERROR): they are never dropped while
/// the process lives.
///
/// A ticket with nothing dispatched holds only reserved operations, which recovery cancels at
/// their lease expiry with the same zero outcome, so it gives up after `retries` retries
/// (`inference.settle_retries`) with [`AppError::SettlementUnavailable`].
pub async fn settle_with_retries(
    admission: &dyn CallAdmission,
    retries: u32,
    ticket: Ticket,
    items: Vec<SettleItem>,
    actual_tokens: u64,
) -> Result<Settled, AppError> {
    crate::request_log::RequestLogContext::with_current(|log| log.note_settlement(&items));
    match retry_settlement(admission, retries, ticket, items, actual_tokens, 0, true).await {
        Retried::Done(outcome) => outcome,
        Retried::PastDeadline(again, retry) => match admission.settle_later(again, actual_tokens) {
            Ok(()) => {
                tracing::warn!(event = "settlement_handed_to_background", retry);
                Err(AppError::SettlementUnavailable)
            }
            Err(back) => {
                tracing::error!(
                    event = "settlement_background_unavailable",
                    retry,
                    "the request keeps retrying its settlement"
                );
                let SettleRetry { ticket, items, .. } = *back;
                settle_unbounded(admission, retries, ticket, items, actual_tokens, retry).await
            }
        },
    }
}

/// One settlement, and what the ledger made of it in the log of the current request.
async fn settle_and_note(
    admission: &dyn CallAdmission,
    ticket: Ticket,
    items: Vec<SettleItem>,
    actual_tokens: u64,
) -> Result<Settled, SettleError> {
    let event_at = ticket.operations().first().map(|op| op.event_at);
    let outcome = admission.settle(ticket, items, actual_tokens).await;
    crate::request_log::RequestLogContext::with_current(|log| match &outcome {
        Ok(settled) => log.note_ledger(event_at, settled, &[]),
        Err(SettleError::Uncertain { settled, uncertain }) => {
            log.note_ledger(event_at, settled, uncertain);
        }
        Err(SettleError::Retry(_) | SettleError::Failed(_)) => {}
    });
    outcome
}

/// What the shared retry loop ended with.
enum Retried {
    /// The ledger answered.
    Done(Result<Settled, AppError>),
    /// A dispatched ticket's settlement stayed unconfirmed for one lease TTL in the request; the
    /// retry count it reached.
    PastDeadline(Box<SettleRetry>, u32),
}

/// The one retry loop of a settlement (ruling 145), from retry number `retry`. With `bounded`, a
/// dispatched ticket stops at one lease TTL after the first unconfirmed attempt (ruling 148).
async fn retry_settlement(
    admission: &dyn CallAdmission,
    retries: u32,
    ticket: Ticket,
    items: Vec<SettleItem>,
    actual_tokens: u64,
    retry: u32,
    bounded: bool,
) -> Retried {
    let mut ticket = ticket;
    let mut items = items;
    let mut retry = retry;
    let mut deadline: Option<Instant> = None;
    loop {
        match settle_and_note(admission, ticket, items, actual_tokens).await {
            Ok(settled) => return Retried::Done(Ok(settled)),
            Err(SettleError::Uncertain { .. }) => {
                return Retried::Done(Err(AppError::SettlementUncertain));
            }
            Err(SettleError::Failed(error)) => {
                return Retried::Done(Err(AppError::Admission(error.into())));
            }
            Err(SettleError::Retry(again)) => {
                let dispatched = again.ticket.lease().is_some();
                tracing::warn!(
                    event = "settlement_retry",
                    retry,
                    dispatched,
                    lease_lost = again.ticket.lease_lost(),
                    error = %again.error
                );
                if !dispatched && retry >= retries {
                    return Retried::Done(Err(AppError::SettlementUnavailable));
                }
                if dispatched && bounded {
                    let until =
                        *deadline.get_or_insert_with(|| Instant::now() + again.ticket.lease_ttl());
                    if Instant::now() >= until {
                        return Retried::PastDeadline(again, retry);
                    }
                }
                let SettleRetry {
                    ticket: held,
                    items: kept,
                    ..
                } = *again;
                ticket = held;
                items = kept;
                tokio::time::sleep(ledger_retry_pause(retry)).await;
                retry = retry.saturating_add(1);
            }
        }
    }
}

/// The shared loop with no deadline: retries until the ledger answers.
async fn settle_unbounded(
    admission: &dyn CallAdmission,
    retries: u32,
    ticket: Ticket,
    items: Vec<SettleItem>,
    actual_tokens: u64,
    retry: u32,
) -> Result<Settled, AppError> {
    let mut outcome = retry_settlement(
        admission,
        retries,
        ticket,
        items,
        actual_tokens,
        retry,
        false,
    )
    .await;
    loop {
        match outcome {
            Retried::Done(settled) => return settled,
            Retried::PastDeadline(again, reached) => {
                let SettleRetry { ticket, items, .. } = *again;
                outcome = retry_settlement(
                    admission,
                    retries,
                    ticket,
                    items,
                    actual_tokens,
                    reached,
                    false,
                )
                .await;
            }
        }
    }
}

/// Settles in the background the dispatched tickets whose in-request retries reached their
/// lease-TTL deadline (ruling 148): each runs the shared loop on the gateway's `TaskTracker`
/// until the ledger answers (under the lease while it is held, else as evidence through
/// `submit_evidence`), so shutdown waits for it. Shutdown stops it: the ticket is dropped
/// unfinished and recovery takes the operations over, as for any call still running then.
pub struct SettlementSubmitter {
    tasks: TaskTracker,
    shutdown: CancellationToken,
    /// The admission the background settlements go through; weak, so the submitter, held by the
    /// admission, does not keep it alive.
    admission: OnceLock<Weak<dyn CallAdmission>>,
}

impl std::fmt::Debug for SettlementSubmitter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SettlementSubmitter")
            .field("tasks", &self.tasks.len())
            .field("serving", &self.admission.get().is_some())
            .finish_non_exhaustive()
    }
}

impl SettlementSubmitter {
    /// A submitter running its settlements on `tasks` until `shutdown`.
    pub fn new(tasks: TaskTracker, shutdown: CancellationToken) -> SettlementSubmitter {
        SettlementSubmitter {
            tasks,
            shutdown,
            admission: OnceLock::new(),
        }
    }

    /// Settles through `admission` from now on; set once, after the admission is shared.
    pub fn serve(&self, admission: &Arc<dyn CallAdmission>) {
        if self.admission.set(Arc::downgrade(admission)).is_err() {
            tracing::warn!(event = "settlement_submitter_already_serving");
        }
    }

    /// Takes over `again` (ticket and items) and settles it in the background; hands it back when
    /// it serves no admission.
    pub fn submit(
        &self,
        again: Box<SettleRetry>,
        actual_tokens: u64,
    ) -> Result<(), Box<SettleRetry>> {
        let Some(admission) = self.admission.get().and_then(Weak::upgrade) else {
            return Err(again);
        };
        let shutdown = self.shutdown.clone();
        self.tasks.spawn(async move {
            let SettleRetry { ticket, items, .. } = *again;
            let operations = ticket.operations().len();
            tokio::select! {
                settled = settle_unbounded(&*admission, 0, ticket, items, actual_tokens, 0) => {
                    match settled {
                        Ok(_) => tracing::info!(event = "background_settlement_done", operations),
                        Err(error) => tracing::error!(
                            event = "background_settlement_failed",
                            operations,
                            %error
                        ),
                    }
                }
                () = shutdown.cancelled() => tracing::warn!(
                    event = "background_settlement_stopped",
                    operations,
                    "left to billing recovery"
                ),
            }
        });
        Ok(())
    }
}

/// Seals the content of a completed call under its logging policy and attaches it to the
/// settlement item of `op`, so the settlement transaction stores it beside the usage event. A
/// call whose policy keeps no content costs nothing here: the request and response are not
/// serialized.
///
/// `redact` is the request's `litellm.logging.redact` (A.3.13.8): `true` keeps at most redacted
/// content whatever the policy allows (it only tightens); `false` asks to relax, which the
/// logging policy honours only when it allows request overrides and never past redacted
/// content (the capability to ask was judged with the controls).
pub(super) async fn attach_content(
    content: &dyn CallContent,
    principal: &Principal,
    redact: Option<bool>,
    request: &serde_json::Value,
    response: &(impl serde::Serialize + Sync),
    op: OperationId,
    items: &mut [SettleItem],
) {
    let relax = (redact == Some(false)).then_some(RequestOverride {
        content: ContentMode::Full,
    });
    let Some(mut plan) = content.plan(principal, relax) else {
        return;
    };
    if redact == Some(true) {
        plan.mode = plan.mode.min(ContentMode::Redacted);
    }
    let Ok(response) = serde_json::to_value(response) else {
        tracing::warn!(
            event = "event_content_not_kept",
            reason = "response_not_serializable"
        );
        return;
    };
    let Some(item) = items.iter_mut().find(|item| item.op == op) else {
        return;
    };
    item.meta.payload = content.seal(&plan, request, &response).await;
}
