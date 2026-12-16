//! The adaptive router's accumulator and flusher (design §8.24.4). The store here only records
//! what it is given and can be told to fail once: the SQL itself (commutative add, cap) is
//! covered on real PostgreSQL by `infra_postgres::adaptive`.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use litellm_app::router::smart::adaptive::{
    AdaptiveAccumulator, AdaptiveCellSource, AdaptiveFlusher, AdaptiveStrategy, MAX_PENDING,
};
use litellm_domain::ids::RouterProfileId;
use litellm_domain::smart_routing::adaptive::bandit::{
    Beta, COLD_START_MASS, Candidate, SAMPLE_CAP, SplitMix64, sample_pick,
};
use litellm_domain::smart_routing::adaptive::request_type::RequestType;
use litellm_domain::smart_routing::adaptive::signals::Signals;
use litellm_domain::smart_routing::profile::AdaptiveWeights;
use litellm_ports::adaptive::{
    AdaptiveStore, AdaptiveStoreError, CellDelta, FlushReport, SessionTotals, SessionWrite,
    StoredCell,
};
use litellm_ports::telemetry::LoopName;
use ulid::Ulid;

use crate::support::RecordedLoops;

#[derive(Default)]
struct Inner {
    fail_next: AtomicBool,
    flushed: Mutex<Vec<CellDelta>>,
}

#[derive(Clone, Default)]
struct Recording(Arc<Inner>);

impl AdaptiveStore for Recording {
    async fn flush_cells(&self, deltas: &[CellDelta]) -> Result<FlushReport, AdaptiveStoreError> {
        if self.0.fail_next.swap(false, Ordering::SeqCst) {
            return Err(AdaptiveStoreError::Db("down".to_owned()));
        }
        self.0
            .flushed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend(deltas.iter().cloned());
        Ok(FlushReport {
            applied: deltas.len() as u64,
            ..FlushReport::default()
        })
    }

    async fn cells(&self, _: RouterProfileId) -> Result<Vec<StoredCell>, AdaptiveStoreError> {
        Ok(Vec::new())
    }

    async fn session_totals(
        &self,
        _: RouterProfileId,
    ) -> Result<Vec<SessionTotals>, AdaptiveStoreError> {
        Ok(Vec::new())
    }

    async fn record_session(&self, _: &SessionWrite) -> Result<bool, AdaptiveStoreError> {
        Ok(false)
    }
}

fn profile() -> RouterProfileId {
    RouterProfileId::new(Ulid::new())
}

fn signal(satisfaction: u32, misalignment: u32, loop_calls: u32, exhaustion: u32) -> Signals {
    Signals {
        satisfaction,
        misalignment,
        loop_calls,
        exhaustion,
        ..Signals::default()
    }
}

#[test]
fn only_signals_that_teach_quality_are_recorded() {
    let acc = AdaptiveAccumulator::default();
    let id = profile();
    acc.record(id, RequestType::Writing, "fast", &Signals::default());
    acc.record(id, RequestType::Writing, "fast", &signal(0, 0, 0, 1));
    assert_eq!(
        acc.counters().pending,
        0,
        "no signal and exhaustion teach nothing"
    );
    acc.record(id, RequestType::Writing, "fast", &signal(1, 0, 0, 0));
    acc.record(id, RequestType::Writing, "fast", &signal(0, 1, 0, 0));
    acc.record(id, RequestType::Writing, "fast", &signal(0, 0, 1, 0));
    assert_eq!(acc.counters().pending, 3);
}

#[tokio::test]
async fn a_flush_hands_over_the_updates_in_order_with_their_increments() {
    let acc = Arc::new(AdaptiveAccumulator::default());
    let store = Recording::default();
    let id = profile();
    acc.record(id, RequestType::Writing, "fast", &signal(1, 0, 0, 0));
    acc.record(id, RequestType::Writing, "fast", &signal(0, 0, 1, 0));
    AdaptiveFlusher::new(
        Arc::clone(&acc),
        store.clone(),
        Arc::new(RecordedLoops::default()),
    )
    .flush_once()
    .await;
    let flushed = store
        .0
        .flushed
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    assert_eq!((flushed[0].alpha, flushed[0].beta), (1.0, 0.0));
    assert_eq!(
        (flushed[1].alpha, flushed[1].beta),
        (0.0, 0.5),
        "a loop is half a failure"
    );
    assert_eq!(acc.counters().pending, 0);
    assert_eq!(acc.counters().flushed, 2);
}

#[tokio::test]
async fn a_failed_flush_keeps_its_updates_ahead_of_newer_ones() {
    let acc = Arc::new(AdaptiveAccumulator::default());
    let store = Recording::default();
    let id = profile();
    acc.record(id, RequestType::Writing, "old", &signal(1, 0, 0, 0));
    store.0.fail_next.store(true, Ordering::SeqCst);
    let loops = Arc::new(RecordedLoops::default());
    let flusher = AdaptiveFlusher::new(
        Arc::clone(&acc),
        store.clone(),
        Arc::clone(&loops) as Arc<dyn litellm_ports::telemetry::LoopMetrics>,
    );
    flusher.flush_once().await;
    assert_eq!(acc.counters().failed_flushes, 1);
    assert_eq!(acc.counters().pending, 1, "the update is kept");
    assert_eq!(
        (
            loops.successes_of(LoopName::AdaptiveRouterFlush),
            loops.failures_of(LoopName::AdaptiveRouterFlush)
        ),
        (0, 1),
        "a failed flush is a failed pass"
    );
    acc.record(id, RequestType::Writing, "new", &signal(1, 0, 0, 0));
    flusher.flush_once().await;
    assert_eq!(loops.successes_of(LoopName::AdaptiveRouterFlush), 1);
    let flushed = store
        .0
        .flushed
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let order: Vec<&str> = flushed.iter().map(|d| d.model.as_str()).collect();
    assert_eq!(order, ["old", "new"]);
}

#[test]
fn updates_beyond_the_pending_bound_are_dropped_and_counted() {
    let acc = AdaptiveAccumulator::default();
    let id = profile();
    for _ in 0..MAX_PENDING + 3 {
        acc.record(id, RequestType::General, "fast", &signal(1, 0, 0, 0));
    }
    let counters = acc.counters();
    assert_eq!(counters.pending, MAX_PENDING as u64);
    assert_eq!(counters.dropped_pending_full, 3);
}

#[tokio::test]
async fn a_flush_with_nothing_to_add_reports_a_success() {
    let loops = Arc::new(RecordedLoops::default());
    let flusher = AdaptiveFlusher::new(
        Arc::new(AdaptiveAccumulator::default()),
        Recording::default(),
        Arc::clone(&loops) as Arc<dyn litellm_ports::telemetry::LoopMetrics>,
    );
    flusher.flush_once().await;
    assert_eq!(loops.successes_of(LoopName::AdaptiveRouterFlush), 1);
    assert_eq!(loops.failures_of(LoopName::AdaptiveRouterFlush), 0);
}

/// Hands out the cells it was built with and counts the reads; a flush is accepted and forgotten.
#[derive(Clone)]
struct Persisted {
    cells: Vec<StoredCell>,
    reads: Arc<AtomicUsize>,
}

impl AdaptiveStore for Persisted {
    async fn flush_cells(&self, deltas: &[CellDelta]) -> Result<FlushReport, AdaptiveStoreError> {
        Ok(FlushReport {
            applied: deltas.len() as u64,
            ..FlushReport::default()
        })
    }

    async fn cells(&self, _: RouterProfileId) -> Result<Vec<StoredCell>, AdaptiveStoreError> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        Ok(self.cells.clone())
    }

    async fn session_totals(
        &self,
        _: RouterProfileId,
    ) -> Result<Vec<SessionTotals>, AdaptiveStoreError> {
        Ok(Vec::new())
    }

    async fn record_session(&self, _: &SessionWrite) -> Result<bool, AdaptiveStoreError> {
        Ok(false)
    }
}

fn stored(model: &str, alpha_delta: f64, beta_delta: f64, total_samples: u64) -> StoredCell {
    StoredCell {
        request_type: RequestType::Writing,
        model: model.to_owned(),
        alpha_delta,
        beta_delta,
        total_samples,
    }
}

fn cell_of<'a>(cells: &'a [StoredCell], model: &str) -> &'a StoredCell {
    cells
        .iter()
        .find(|cell| cell.model == model)
        .unwrap_or_else(|| panic!("no cell for {model}: {cells:?}"))
}

/// Design §8.24.4: the cells a pick reads are the persisted ones, refreshed once per period, merged
/// with this instance's updates that are not flushed yet; the merge honours the sample cap as the
/// store does, and another profile's updates stay out.
#[tokio::test]
async fn posterior_refresh_merges_unflushed_local_deltas() {
    let id = profile();
    let other = profile();
    let room = SAMPLE_CAP - COLD_START_MASS;
    let store = Persisted {
        cells: vec![stored("fast", 4.0, 2.0, 6), stored("full", room, 0.0, 190)],
        reads: Arc::new(AtomicUsize::new(0)),
    };
    let acc = Arc::new(AdaptiveAccumulator::default());
    let strategy = AdaptiveStrategy::new(store.clone(), Duration::from_secs(60))
        .with_local_updates(Arc::clone(&acc));

    assert_eq!(
        *AdaptiveCellSource::cells(&strategy, id).await,
        store.cells,
        "nothing pending: the cells as persisted"
    );

    acc.record(id, RequestType::Writing, "fast", &signal(1, 0, 0, 0));
    acc.record(id, RequestType::Writing, "fast", &signal(0, 0, 1, 0));
    acc.record(id, RequestType::Writing, "slow", &signal(0, 1, 0, 0));
    acc.record(id, RequestType::Writing, "full", &signal(1, 0, 0, 0));
    acc.record(other, RequestType::Writing, "fast", &signal(1, 0, 0, 0));
    acc.record(other, RequestType::Writing, "other", &signal(1, 0, 0, 0));

    let merged = AdaptiveCellSource::cells(&strategy, id).await;
    assert_eq!(
        store.reads.load(Ordering::SeqCst),
        1,
        "the merge reads no store: the persisted cells are read once per refresh"
    );
    let fast = cell_of(&merged, "fast");
    assert_eq!(
        (fast.alpha_delta, fast.beta_delta, fast.total_samples),
        (5.0, 2.5, 8),
        "a satisfaction and a loop are added to the persisted deltas"
    );
    let slow = cell_of(&merged, "slow");
    assert_eq!(
        (slow.alpha_delta, slow.beta_delta, slow.total_samples),
        (0.0, 1.0, 1),
        "an update of a cell not persisted yet is a cell of its own"
    );
    let full = cell_of(&merged, "full");
    assert_eq!(
        (full.alpha_delta, full.total_samples),
        (room, 190),
        "an update past the sample cap is left out, as the store drops it"
    );
    assert_eq!(
        merged.len(),
        3,
        "another profile's updates stay out: {merged:?}"
    );
    assert_eq!(acc.counters().pending, 6, "reading never takes the updates");

    AdaptiveFlusher::new(
        Arc::clone(&acc),
        store.clone(),
        Arc::new(RecordedLoops::default()),
    )
    .flush_once()
    .await;
    assert_eq!(
        *AdaptiveCellSource::cells(&strategy, id).await,
        store.cells,
        "flushed updates are the store's to report and are not merged a second time"
    );
}

const GRID: usize = 20_000;

/// The Beta(alpha, beta) density on the midpoints of `GRID` equal steps of (0, 1), normalised to
/// sum to one. Only for shapes of at least one, whose density is bounded.
fn beta_weights(cell: Beta) -> Vec<f64> {
    let raw: Vec<f64> = (0..GRID)
        .map(|k| {
            let x = (k as f64 + 0.5) / GRID as f64;
            x.powf(cell.alpha - 1.0) * (1.0 - x).powf(cell.beta - 1.0)
        })
        .collect();
    let total: f64 = raw.iter().sum();
    raw.into_iter().map(|w| w / total).collect()
}

/// The CDF at each grid midpoint: the mass of the steps below plus half of its own.
fn beta_cdf(weights: &[f64]) -> Vec<f64> {
    let mut below = 0.0;
    weights
        .iter()
        .map(|w| {
            let at = below + w / 2.0;
            below += w;
            at
        })
        .collect()
}

/// Design §8.24.4 (K-S against this repository's own Beta distribution, OD-17): the posterior
/// draws of a cell follow Beta(alpha, beta), and the frequency with which a Thompson pick (quality
/// weight only, equal costs) chooses each model matches the probability that its Beta draw is the
/// largest, `P(i) = ∫ f_i(x) Π_{j≠i} F_j(x) dx`.
#[test]
fn sampled_pick_frequencies_match_beta_posteriors_within_tolerance() {
    let cells = [
        Beta {
            alpha: 7.0,
            beta: 3.0,
        },
        Beta {
            alpha: 5.0,
            beta: 5.0,
        },
        Beta {
            alpha: 14.0,
            beta: 8.0,
        },
    ];
    let weights: Vec<Vec<f64>> = cells.iter().map(|cell| beta_weights(*cell)).collect();
    let cdfs: Vec<Vec<f64>> = weights.iter().map(|w| beta_cdf(w)).collect();

    // One-sample Kolmogorov-Smirnov per cell; the critical value at the 0.001 level is
    // 1.949 / sqrt(n).
    let n = 5_000;
    let critical = 1.949 / (n as f64).sqrt();
    for (index, cell) in cells.iter().enumerate() {
        let mut draws = SplitMix64(0x5EED_0000 + index as u64);
        let mut samples: Vec<f64> = (0..n).map(|_| cell.sample(&mut draws)).collect();
        samples.sort_by(f64::total_cmp);
        let statistic = samples
            .iter()
            .enumerate()
            .map(|(rank, x)| {
                let step = ((x * GRID as f64) as usize).min(GRID - 1);
                let theory = cdfs[index][step];
                let above = (rank + 1) as f64 / n as f64 - theory;
                let below = theory - rank as f64 / n as f64;
                above.max(below)
            })
            .fold(0.0, f64::max);
        assert!(
            statistic < critical,
            "{cell:?}: K-S statistic {statistic} not below {critical}"
        );
    }

    let names = ["a", "b", "c"];
    let candidates: Vec<Candidate<'_>> = names
        .iter()
        .zip(cells)
        .map(|(model, cell)| Candidate {
            model,
            cell,
            cost: 1.0,
        })
        .collect();
    let quality_only = AdaptiveWeights {
        quality: 1.0,
        cost: 0.0,
    };
    let picks = 20_000;
    let mut draws = SplitMix64(0xADA9_7173);
    let mut counts = [0usize; 3];
    for _ in 0..picks {
        let picked = sample_pick(&candidates, &quality_only, &mut draws).unwrap();
        let slot = names.iter().position(|name| *name == picked).unwrap();
        counts[slot] += 1;
    }
    let mut expected_total = 0.0;
    for (index, name) in names.iter().enumerate() {
        let expected: f64 = (0..GRID)
            .map(|k| {
                let others: f64 = (0..cells.len())
                    .filter(|other| *other != index)
                    .map(|other| cdfs[other][k])
                    .product();
                weights[index][k] * others
            })
            .sum();
        expected_total += expected;
        let observed = counts[index] as f64 / picks as f64;
        // Four standard errors of a frequency over 20 000 picks are below 0.015.
        assert!(
            (observed - expected).abs() < 0.015,
            "{name}: picked {observed}, Beta posteriors give {expected}"
        );
    }
    assert!(
        (expected_total - 1.0).abs() < 1e-3,
        "the pick probabilities sum to one: {expected_total}"
    );
}
