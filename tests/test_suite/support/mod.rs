pub(crate) mod fake_idp;
pub(crate) mod guardrail_world;
pub(crate) mod saml_idp;
pub(crate) mod scim_replay;

use std::sync::{Arc, Mutex, PoisonError};
use std::{error::Error, io};

use bytes::{Bytes, BytesMut};
use futures_util::{Stream, stream};
use tokio_util::codec::Encoder;
use tracing_subscriber::fmt::MakeWriter;

pub fn encode_all<C, I>(mut codec: C, items: impl IntoIterator<Item = I>) -> Vec<u8>
where
    C: Encoder<I>,
    C::Error: std::fmt::Debug,
{
    let mut wire = BytesMut::new();
    for item in items {
        codec.encode(item, &mut wire).unwrap();
    }
    wire.to_vec()
}

pub fn cut_at(bytes: &[u8], offsets: impl IntoIterator<Item = usize>) -> Vec<Bytes> {
    let mut sorted: Vec<usize> = offsets
        .into_iter()
        .filter(|offset| *offset <= bytes.len())
        .collect();
    sorted.sort_unstable();
    sorted.dedup();
    let bounds = std::iter::once(0)
        .chain(sorted)
        .chain(std::iter::once(bytes.len()))
        .collect::<Vec<_>>();
    bounds
        .windows(2)
        .map(|pair| Bytes::copy_from_slice(&bytes[pair[0]..pair[1]]))
        .collect()
}

pub fn every(bytes: &[u8], size: usize) -> Vec<Bytes> {
    bytes
        .chunks(size.max(1))
        .map(Bytes::copy_from_slice)
        .collect()
}

pub fn input(pieces: Vec<Bytes>) -> impl Stream<Item = Result<Bytes, io::Error>> + Send {
    stream::iter(pieces.into_iter().map(Ok))
}

pub fn body_cause<T: Error + 'static>(body: &io::Error) -> Option<&T> {
    body.get_ref()?.downcast_ref::<T>()
}

pub fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
}

/// Runs a PG-touching test body and fails it after 45 seconds, so a deadlock never holds the
/// shared compile lock.
pub async fn bounded<F: std::future::Future>(body: F) -> F::Output {
    let limit = std::time::Duration::from_secs(45);
    match tokio::time::timeout(limit, body).await {
        Ok(out) => out,
        Err(_) => panic!("test body exceeded {limit:?}"),
    }
}

/// The EICAR antivirus test string, put together at run time: a test binary that holds it in reading
/// order is itself taken for malware by antivirus software.
pub fn eicar_text() -> String {
    "*H+H$!ELIF-TSET-SURIVITNA-DRADNATS-RACIE$}7)CC7)^P(45XZP\\4[PA@%P!O5X"
        .chars()
        .rev()
        .collect()
}

/// The suite's in-process stub providers (`STUB`, `STUB_EMBED`, `STUB_RUNS`, ...). Each stands in
/// for a vendor and is called with that vendor's model names.
pub const STUB_PROVIDERS: [&str; 9] = [
    "stubchat",
    "stubresponses",
    "stubembed",
    "stubcount",
    "stubmessages",
    "stubgemini",
    "stubmedia",
    "stubruns",
    "stubrealtime",
];

/// The stubs called with vendor-prefixed model names (`xai/grok-voice-3.0`, `soniox/stt-rt-v5`):
/// the realtime vendors' catalog rows are spelled with their prefix.
const VENDOR_PREFIXED_STUBS: [&str; 1] = ["stubrealtime"];

/// The rows of [`stub_priced_catalog`]: the embedded real catalog plus, for every stub provider,
/// a `{stub}/{model}` copy of each bare-named row with `litellm_provider` set to the stub. A stub
/// of [`VENDOR_PREFIXED_STUBS`] also gets a copy of each prefixed row
/// (`stubrealtime/xai/grok-voice-3.0`): a stub called with such a vendor model name looks up
/// `{stub}/{model}` first (`app::catalog::lookup`), and the bare row belongs to the vendor. The
/// other stubs get no prefixed copies, which keeps the catalog every ledger loads small.
fn stub_priced_entries() -> serde_json::Map<String, serde_json::Value> {
    let mut entries: serde_json::Map<String, serde_json::Value> =
        serde_json::from_slice(litellm_infra_catalog::embedded::EMBEDDED_PRICE_CATALOG).unwrap();
    let rows: Vec<(String, serde_json::Value)> = entries
        .iter()
        .filter(|(_, row)| row.is_object())
        .map(|(name, row)| (name.clone(), row.clone()))
        .collect();
    for stub in STUB_PROVIDERS {
        let prefixed = VENDOR_PREFIXED_STUBS.contains(&stub);
        for (name, row) in rows
            .iter()
            .filter(|(name, _)| prefixed || !name.contains('/'))
        {
            let mut row = row.clone();
            if let Some(fields) = row.as_object_mut() {
                fields.insert("litellm_provider".to_owned(), serde_json::json!(stub));
            }
            entries.insert(format!("{stub}/{name}"), row);
        }
    }
    entries
}

/// The real embedded price catalog with rows for the stub providers derived from it (ruling 228):
/// a provider prices a model only from its own rows (ruling 204), so a stub prices the vendor
/// model it is called with from a copy of that model's row under its own name.
pub fn stub_priced_catalog() -> &'static [u8] {
    static BYTES: std::sync::LazyLock<Vec<u8>> =
        std::sync::LazyLock::new(|| serde_json::to_vec(&stub_priced_entries()).unwrap());
    &BYTES
}

/// [`stub_priced_catalog`] with `model` removed, under its own name and under every stub: a
/// valid, distinct derivative (its content digest differs from the original).
pub fn catalog_without(model: &str) -> Vec<u8> {
    let mut entries = stub_priced_entries();
    assert!(
        entries.remove(model).is_some(),
        "{model} is not in the embedded catalog"
    );
    for stub in STUB_PROVIDERS {
        entries.remove(&format!("{stub}/{model}"));
    }
    serde_json::to_vec(&entries).unwrap()
}

/// Runs `scripts/upgrades/{script}` as `psql` does, in a session of its own and without its one
/// `psql` setting.
#[allow(
    clippy::disallowed_methods,
    reason = "the script under test is read from its file"
)]
pub async fn run_upgrade(pool: &sqlx::PgPool, script: &str) {
    use sqlx::Connection;
    let path = litellm_test_suite::workspace_root()
        .join("scripts/upgrades")
        .join(script);
    let statements =
        std::fs::read_to_string(path)
            .unwrap()
            .replacen("\\set ON_ERROR_STOP on\n", "", 1);
    let mut session = pool.acquire().await.unwrap().detach();
    sqlx::raw_sql(sqlx::AssertSqlSafe(statements))
        .execute(&mut session)
        .await
        .unwrap();
    session.close().await.unwrap();
}

/// Moves an instance's `last_seen_at` to `ago` before the database's `now()` (`register` and
/// `beat` always write `now()`).
pub async fn backdate_heartbeat(
    pool: &sqlx::PgPool,
    instance: litellm_domain::ids::InstanceId,
    ago: std::time::Duration,
) {
    let updated = sqlx::query!(
        "UPDATE instance_heartbeats \
         SET last_seen_at = now() - $2::bigint * interval '1 microsecond' WHERE instance_id = $1",
        litellm_infra_postgres::ids::to_uuid(instance.ulid()),
        i64::try_from(ago.as_micros()).unwrap()
    )
    .execute(pool)
    .await
    .unwrap()
    .rows_affected();
    assert_eq!(updated, 1);
}

/// Waits (up to 10 s) until at least `count` sessions of the database behind `pool` wait on a
/// lock: proof that a concurrent transaction is blocked, without a fixed sleep.
pub async fn wait_for_lock_waiters(pool: &sqlx::PgPool, count: i64) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let waiting = sqlx::query_scalar!(
            "SELECT count(*) AS \"n!\" FROM pg_stat_activity \
             WHERE datname = current_database() AND wait_event_type = 'Lock'"
        )
        .fetch_one(pool)
        .await
        .unwrap();
        if waiting >= count {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "only {waiting} of {count} sessions waited on a lock within 10s"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

/// A `tracing` writer that keeps what a test logs, for assertions on log lines.
#[derive(Clone, Default)]
pub struct LogBuf(Arc<Mutex<Vec<u8>>>);

pub struct LogWriter(Arc<Mutex<Vec<u8>>>);

impl io::Write for LogWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for LogBuf {
    type Writer = LogWriter;

    fn make_writer(&'a self) -> LogWriter {
        LogWriter(Arc::clone(&self.0))
    }
}

impl LogBuf {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap_or_else(PoisonError::into_inner)).into_owned()
    }
}

/// The thread's log lines (DEBUG and above) while the guard lives; the tasks a current-thread
/// runtime spawns log on this thread too.
pub fn capture_logs() -> (LogBuf, tracing::subscriber::DefaultGuard) {
    let logs = LogBuf::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(logs.clone())
        .with_ansi(false)
        .with_max_level(tracing::Level::DEBUG)
        .finish();
    (
        logs,
        litellm_test_suite::spans::set_thread_default(subscriber),
    )
}

/// Waits (up to 5 s) until `needle` was logged `count` times (background work logs late).
pub async fn logged_times(logs: &LogBuf, needle: &str, count: usize) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let text = logs.text();
        if text.matches(needle).count() >= count {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "`{needle}` not logged {count}x: {text}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

/// As [`capture_logs`], with every span's opening and closing (and so its fields) written as a
/// line too, for assertions that no span field or log line carries a secret.
pub fn capture_traces() -> (LogBuf, tracing::subscriber::DefaultGuard) {
    let logs = LogBuf::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(logs.clone())
        .with_ansi(false)
        .with_max_level(tracing::Level::DEBUG)
        .with_span_events(
            tracing_subscriber::fmt::format::FmtSpan::NEW
                | tracing_subscriber::fmt::format::FmtSpan::CLOSE,
        )
        .finish();
    (
        logs,
        litellm_test_suite::spans::set_thread_default(subscriber),
    )
}

/// A [`LoopMetrics`] that keeps every pass a background loop reports (design §8.9).
///
/// [`LoopMetrics`]: litellm_ports::telemetry::LoopMetrics
#[derive(Default)]
pub struct RecordedLoops {
    pub successes: Mutex<Vec<(litellm_ports::telemetry::LoopName, jiff::Timestamp)>>,
    pub failures: Mutex<Vec<litellm_ports::telemetry::LoopName>>,
}

impl litellm_ports::telemetry::LoopMetrics for RecordedLoops {
    fn success(&self, name: litellm_ports::telemetry::LoopName, at: jiff::Timestamp) {
        self.successes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((name, at));
    }

    fn failure(&self, name: litellm_ports::telemetry::LoopName) {
        self.failures
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(name);
    }
}

impl RecordedLoops {
    /// The successes reported for `name`.
    pub fn successes_of(&self, name: litellm_ports::telemetry::LoopName) -> usize {
        self.successes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|(reported, _)| *reported == name)
            .count()
    }

    /// The failures reported for `name`.
    pub fn failures_of(&self, name: litellm_ports::telemetry::LoopName) -> usize {
        self.failures
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|reported| **reported == name)
            .count()
    }

    /// Waits (up to 10 s, on the tokio clock) until `name` reported at least `successes`
    /// successes and `failures` failures: a loop reports after its pass, so later than the
    /// effect a test sees first.
    pub async fn reported(
        &self,
        name: litellm_ports::telemetry::LoopName,
        successes: usize,
        failures: usize,
    ) {
        litellm_test_suite::wait::until(
            &format!(
                "{} to report {successes} successes and {failures} failures",
                name.label()
            ),
            std::time::Duration::from_secs(10),
            || {
                std::future::ready(
                    self.successes_of(name) >= successes && self.failures_of(name) >= failures,
                )
            },
        )
        .await;
    }
}
