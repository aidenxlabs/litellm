//! Every figure the console shows, held against what it should be: priced traffic through a real
//! gateway and imported history, with amounts worked out by hand (`fixtures/console/figures.json`),
//! compared row by row in the ledger, its rollups, the management API and the browser. What is
//! proven and what is known to be wrong is listed in `fixtures/console/proof.json`.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read as _;
use std::path::Path;
use std::str::FromStr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use flate2::read::MultiGzDecoder;
use jiff::ToSpan;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use litellm_domain::admin::VisibleScope;
use litellm_domain::cost::apply::CostBreakdown;
use litellm_domain::cost::bound::UpperBound;
use litellm_domain::cost::version::{OverridesRevision, PriceVersion};
use litellm_domain::ids::{
    ApiKeyId, CatalogVersionId, EventId, MembershipId, ModelGroupId, OrgId, RequestId,
    ShadowEvalJobId, TagId, TeamId, UserId,
};
use litellm_domain::money::Money;
use litellm_domain::request_log::{Outcome, RequestLogRecord};
use litellm_domain::resource::ResourceRef;
use litellm_domain::smart_routing::decision::{Cause, RoutingDecision};
use litellm_domain::smart_routing::profile::RouterKind;
use litellm_domain::smart_routing::rollup::cache_facts;
use litellm_domain::usage::Usage;
use litellm_domain::usage::detail::UsageDetail;
use litellm_infra_postgres::ids::{from_uuid, to_uuid};
use litellm_infra_postgres::pools::{PgPools, PoolsConfig};
use litellm_infra_postgres::request_log::PgAnalytics;
use litellm_infra_postgres::revision::read_all;
use litellm_infra_postgres::shadow_evals::PgShadowEvalRunRepo;
use litellm_infra_postgres::smart_rollups::PgSmartRollupStore;
use litellm_ports::billing_import::{
    BillingImportRepo, ImportOutcome, ImportedOperation, ImportedTag,
};
use litellm_ports::config::RevisionVector;
use litellm_ports::request_log::{AnalyticsQuery, DayWindow, RequestGrouping, RequestLogSink};
use litellm_ports::shadow_evals::{AttemptOutcome, NewAttempt, ShadowEvalRunRepo};
use litellm_ports::smart_rollups::{RollupTurn, SmartRollupStore, TurnOutcome};
use litellm_test_suite::console::{console_dir, ensure_browser_ready, run_playwright};
use litellm_test_suite::dist_dir;
use litellm_test_suite::mcp_client::{McpTestClient, PROTOCOL_VERSION_HEADER, rpc_body};
use litellm_test_suite::mcp_fixture::{FakeMcpConfig, FakeMcpUpstream};
use litellm_test_suite::pg::test_pool_sizes;
use litellm_test_suite::recording_server::{RecordingServer, Reply};
use litellm_test_suite::server::{ServerProcess, free_port, run};
use litellm_test_suite::stalled_sse_peer::StalledSsePeer;
use litellm_util::secret::SecretValue;
use rust_decimal::{Decimal, RoundingStrategy};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{Connection, PgConnection};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use ulid::Ulid;
use uuid::Uuid;

use super::e2e::build_console;
use super::fixture_json;
use super::gateway_seed::{FigureSeed, audit, seed_figures};
use crate::app::admin::billing_import::contract_record;
use crate::infra_postgres::billing::Ledger;
use crate::infra_postgres::request_log_writer::{Mask, Writer, fast, record, start_writer};
use crate::server::p3_wiring::{post_request, send, test_key};
use crate::server::p6_wiring::{ADMIN_EMAIL, http, with_master_key};
use crate::server::{Fixture, STARTUP, set};

/// The layer whose values are what a reader sees, compared letter by letter.
const PAGE: &str = "page";
/// The layer of the cases that run on a database without a gateway: each holds its own part of the
/// proof, so the run of the whole does not ask for it.
const STORE: &str = "store";

/// One value one layer gives. `place` is `<figure>/<layer>/<caller>/<window>`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Figure {
    place: String,
    row: Vec<String>,
    column: String,
    value: String,
}

impl Figure {
    fn new(place: &str, row: &[&str], column: &str, value: &str) -> Figure {
        Figure {
            place: place.to_owned(),
            row: row.iter().map(|part| (*part).to_owned()).collect(),
            column: column.to_owned(),
            value: value.to_owned(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Difference {
    /// A value that should be there and is not.
    Missing(Figure),
    /// A value that should not be there.
    Extra(Figure),
    Changed {
        expected: Figure,
        actual: String,
    },
}

impl Difference {
    fn place(&self) -> &str {
        match self {
            Difference::Missing(figure) | Difference::Extra(figure) => &figure.place,
            Difference::Changed { expected, .. } => &expected.place,
        }
    }
}

fn layer_of(place: &str) -> &str {
    place.split('/').nth(1).unwrap_or_default()
}

/// `figure`'s value as it is compared: a page shows letters, every other layer gives numbers, in
/// which zeros behind the last digit say nothing.
fn comparable(figure: &Figure) -> String {
    match Decimal::from_str(&figure.value) {
        Ok(number) if layer_of(&figure.place) != PAGE => number.normalize().to_string(),
        Ok(_) | Err(_) => figure.value.clone(),
    }
}

/// What tells `actual` from `expected`, in both directions; empty when they are the same.
fn differences(expected: &[Figure], actual: &[Figure]) -> Vec<Difference> {
    let mut cells: BTreeMap<_, (Vec<&Figure>, Vec<&Figure>)> = BTreeMap::new();
    let cell = |figure: &Figure| {
        (
            figure.place.clone(),
            figure.row.clone(),
            figure.column.clone(),
        )
    };
    for figure in expected {
        cells.entry(cell(figure)).or_default().0.push(figure);
    }
    for figure in actual {
        cells.entry(cell(figure)).or_default().1.push(figure);
    }
    let mut found = Vec::new();
    for (mut missing, mut extra) in cells.into_values() {
        missing.retain(|wanted| {
            let same = |given: &&Figure| comparable(given) == comparable(wanted);
            let at = extra.iter().position(same);
            at.map(|at| extra.remove(at)).is_none()
        });
        if let ([wanted], [given]) = (missing.as_slice(), extra.as_slice()) {
            found.push(Difference::Changed {
                expected: (*wanted).clone(),
                actual: given.value.clone(),
            });
        } else {
            found.extend(missing.into_iter().cloned().map(Difference::Missing));
            found.extend(extra.into_iter().cloned().map(Difference::Extra));
        }
    }
    found.sort();
    found
}

/// The objects of the run by the name the fixtures call them by.
#[derive(Debug, Clone)]
struct Names(BTreeMap<String, Ulid>);

impl Names {
    fn id(&self, name: &str) -> Ulid {
        *self
            .0
            .get(name)
            .unwrap_or_else(|| panic!("no object is called {name}"))
    }

    /// `text` with the name of every known object in the place of its id, in any spelling.
    fn symbolic(&self, text: &str) -> String {
        self.0.iter().fold(text.to_owned(), |text, (name, id)| {
            text.replace(&format!("req_{id}"), name)
                .replace(&id.to_string(), name)
                .replace(&Uuid::from(*id).to_string(), name)
        })
    }
}

/// The spans of days a page offers, all of them up to and with the day of `now`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Span {
    Month,
    Week,
    Days30,
}

impl Span {
    /// Its first and its last day.
    fn days(self, now: jiff::Timestamp) -> (Date, Date) {
        let last = utc_day(now);
        let first = match self {
            Span::Month => last.first_of_month(),
            Span::Week => last.saturating_sub(6.days()),
            Span::Days30 => last.saturating_sub(29.days()),
        };
        (first, last)
    }
}

/// What the fixtures call the day the live traffic is sent on.
const LIVE_DAY: &str = "{live_day}";
/// And the first days of the week and of the month that day is in.
const LIVE_WEEK: &str = "{live_week}";
const LIVE_MONTH: &str = "{live_month}";

/// `text` with the days that follow from `live`, the day of the run, which keeps its own name.
fn dated(text: &str, live: Date) -> String {
    let since_monday = i64::from(live.weekday().to_monday_zero_offset());
    let monday = live.saturating_sub(since_monday.days());
    let days = [(LIVE_WEEK, monday), (LIVE_MONTH, live.first_of_month())];
    days.into_iter().fold(text.to_owned(), |text, (name, day)| {
        if day == live {
            text.replace(name, LIVE_DAY)
        } else {
            text.replace(name, &day.to_string())
        }
    })
}

/// How long the main case may take, with room to spare.
const RUN: jiff::SignedDuration = jiff::SignedDuration::from_mins(10);

/// How long to wait at `now` for a day that is long enough for a run.
fn until_a_long_day(now: jiff::Timestamp) -> Option<Duration> {
    let midnight = utc_day(now).tomorrow().unwrap();
    let midnight = midnight.to_zoned(TimeZone::UTC).unwrap().timestamp();
    let left = midnight.duration_since(now);
    (left < RUN).then(|| left.unsigned_abs())
}

fn utc_day(at: jiff::Timestamp) -> Date {
    at.to_zoned(TimeZone::UTC).date()
}

/// Whether `day` lies in the window, whose first and last day both belong to it.
fn in_window(day: Date, from: Date, to: Date) -> bool {
    from <= day && day <= to
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Status {
    Proven,
    Defective,
    Unproven,
}

/// What is known of one function or one figure; `D` is how its defects are written down.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Claim<D> {
    pub(super) status: Status,
    /// The cases that prove it.
    pub(super) tests: Vec<String>,
    /// What the proof does not cover, and why something is unproven.
    pub(super) limits: String,
    /// What is wrong.
    pub(super) defect: Vec<D>,
}

impl<D> Claim<D> {
    /// What a claim of this status has to say and does not.
    pub(super) fn lacks(&self) -> Option<&'static str> {
        match self.status {
            Status::Unproven if self.limits.is_empty() => Some("needs a reason"),
            Status::Proven | Status::Defective if self.tests.is_empty() => Some("names no case"),
            Status::Proven if !self.defect.is_empty() => Some("is proven and names a defect"),
            Status::Defective if self.defect.is_empty() => Some("names no defect"),
            Status::Unproven | Status::Proven | Status::Defective => None,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Proof {
    /// By `<page>/<function>`; a defect is the number it is registered under.
    pub(super) functions: BTreeMap<String, Claim<String>>,
    /// By `F01` to `F20`; a defect is what differs, to the last value.
    figures: BTreeMap<String, Claim<Difference>>,
    /// The figures of every route `pages.json` declares; empty for a route without one.
    routes: BTreeMap<String, Vec<String>>,
    /// The same of the routes the console reads and `pages.json` does not declare.
    undeclared: BTreeMap<String, Vec<String>>,
}

pub(super) fn proof() -> Proof {
    serde_json::from_value(fixture_json("proof.json")).unwrap()
}

/// What the run found of each figure; `None` for one it did not read on a page.
type Findings = BTreeMap<String, Option<Vec<Difference>>>;

/// The claims that do not say what their status needs.
pub(super) fn wanting<D>(claims: &BTreeMap<String, Claim<D>>) -> Vec<String> {
    let claims = claims.iter();
    claims
        .filter_map(|(name, claim)| claim.lacks().map(|what| format!("{name} {what}")))
        .collect()
}

/// Where the claims of `proof` and what the run found part; empty when they agree.
fn verdicts(proof: &Proof, findings: &Findings) -> Vec<String> {
    let mut said = wanting(&proof.functions);
    said.extend(wanting(&proof.figures));
    for (name, claim) in &proof.figures {
        let found = match (claim.status, findings.get(name).and_then(Option::as_ref)) {
            (Status::Unproven, None) => continue,
            (Status::Proven | Status::Defective, None) => {
                said.push(format!("{name} was not read"));
                continue;
            }
            (Status::Proven | Status::Defective | Status::Unproven, Some(found)) => found,
        };
        let mut registered: Vec<&Difference> = claim
            .defect
            .iter()
            .filter(|difference| layer_of(difference.place()) != STORE)
            .collect();
        for difference in found {
            match registered.iter().position(|known| *known == difference) {
                Some(at) => {
                    registered.remove(at);
                }
                None => said.push(format!("{name} has more than registered: {difference:?}")),
            }
        }
        for gone in registered {
            said.push(format!("{name} is fixed: update the proof: {gone:?}"));
        }
    }
    said
}

/// How many claims of `proof` stand where, and the names of those that are not proven.
fn standing(proof: &Proof) -> Vec<String> {
    vec![
        line_of("functions", &proof.functions),
        line_of("figures", &proof.figures),
    ]
}

fn line_of<D>(kind: &str, claims: &BTreeMap<String, Claim<D>>) -> String {
    let of = |status: Status| -> Vec<&str> {
        let claims = claims.iter().filter(|(_, claim)| claim.status == status);
        claims.map(|(name, _)| name.as_str()).collect()
    };
    let (proven, defective) = (of(Status::Proven).len(), of(Status::Defective).len());
    let unproven = of(Status::Unproven);
    let names = match unproven.is_empty() {
        true => String::new(),
        false => format!(": {}", unproven.join(", ")),
    };
    let unproven = unproven.len();
    format!("{kind}: {proven} proven, {defective} defective, {unproven} unproven{names}")
}

/// How much of what one settled call used, by what it is priced as.
type Used = BTreeMap<String, u64>;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Charge {
    /// Whose prices apply; an object priced by the call has its price in `units`.
    of: String,
    usage: Used,
    /// Tokens the gateway counts although the price does not ask for them.
    #[serde(default)]
    counted: Used,
    amount: Decimal,
    #[serde(rename = "_source")]
    source: String,
}

#[derive(Debug, Clone, Deserialize)]
struct KeyOwner {
    team: String,
    user: String,
    project: Option<String>,
    #[serde(default)]
    limit_policy: Option<Value>,
}

/// One entry of the live traffic: one or more requests of one key.
#[derive(Debug, Clone, Deserialize)]
struct Live {
    id: String,
    key: Option<String>,
    /// The status the client gets of each request.
    statuses: Vec<u16>,
    /// The charges of each settlement, by request.
    settled: Vec<Vec<String>>,
    /// What the log says each request cost; none where it has no amount.
    log_cost: Vec<Option<Decimal>>,
    /// The request of each status, by its name in `requests`.
    requests: Vec<String>,
    /// The deployments that answer, in the order they are asked.
    served_by: Vec<Served>,
    /// How often each of them is asked.
    received: Vec<usize>,
    /// Whether the gateway keeps the answers.
    #[serde(default)]
    cached: bool,
    /// The charge that stays reserved, for a call nobody knows the outcome of.
    #[serde(default)]
    held: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct Past {
    id: String,
    at: jiff::Timestamp,
    team: String,
    key: Option<String>,
    user: Option<String>,
    model: String,
    provider: Option<String>,
    origin: String,
    tags: Vec<String>,
    amount: Decimal,
    /// Counted, and not charged for.
    #[serde(default)]
    metered_only: bool,
}

impl Past {
    /// What it adds to the cost of whoever made it.
    fn billed(&self) -> Decimal {
        match self.metered_only {
            true => Decimal::ZERO,
            false => self.amount,
        }
    }
}

/// A record on each of many days, the amount growing by `step` a day.
#[derive(Debug, Clone, Deserialize)]
struct Bulk {
    from: Date,
    days: u32,
    step: Decimal,
    key: String,
    model: String,
    provider: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Relative {
    days_ago: u32,
    amount: Decimal,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct Total {
    cost: Decimal,
    /// The settlements a user caused, which is what the ledger counts as requests.
    requests: u64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Totals {
    /// Of the live traffic, by key, user, team or organization; `*` is all of it.
    live: BTreeMap<String, Total>,
    /// How many requests clients sent, which is what the log counts.
    live_sent: BTreeMap<String, u64>,
    /// Of April 2026, by the same.
    april: BTreeMap<String, Total>,
    /// Of the bulk records, by month.
    bulk: BTreeMap<String, Decimal>,
    /// Of `@b1` in the last 7 and the last 30 days, by the number of days.
    recent: BTreeMap<u32, Total>,
    /// Of the week from 30 March to 5 April 2026.
    week_of_30_march: Decimal,
}

/// One turn a router sent to a model: what it cost, and what it would have cost otherwise.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Routed {
    at: jiff::Timestamp,
    cost: Decimal,
    baseline: Decimal,
    tokens: u64,
}

/// One request a second model answered as well, and which answer was found better.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Judged {
    outcome: String,
    judge_cost: Decimal,
    shadow_cost: Decimal,
    real_cost: Decimal,
    /// What it cost to choose the model, where that was recorded.
    real_classifier_cost: Option<Decimal>,
    shadow_classifier_cost: Option<Decimal>,
}

/// `fixtures/console/figures.json`: what is sent and imported, and what has to come of it.
#[derive(Debug, Clone, Deserialize)]
struct Sheet {
    prices: BTreeMap<String, BTreeMap<String, Decimal>>,
    units: BTreeMap<String, Decimal>,
    /// How many tokens of an answer that broke off are charged for each one passed on.
    broken_off_factor: Decimal,
    charges: BTreeMap<String, Charge>,
    teams: BTreeMap<String, String>,
    keys: BTreeMap<String, KeyOwner>,
    /// The monthly budget of a team or an organization.
    budgets: BTreeMap<String, Decimal>,
    /// What is credited to the budget of a key.
    adjusted: BTreeMap<String, Decimal>,
    requests: BTreeMap<String, Ask>,
    replies: BTreeMap<String, Answer>,
    endings: Vec<Ending>,
    live: Vec<Live>,
    history: Vec<Past>,
    bulk: Bulk,
    relative: Vec<Relative>,
    /// An account that is paid by the month.
    subscription: Value,
    routed: Vec<Routed>,
    judged: Vec<Judged>,
    /// What is read of the management API, and what it has to answer.
    reads: Vec<Read>,
    views: Vec<View>,
    tampering: Tampering,
    expected: Expected,
    /// What the guardrail decided: the team, the guardrail, the decision and how often.
    decisions: Vec<(String, String, String, u64)>,
    totals: Totals,
}

fn sheet() -> Sheet {
    serde_json::from_value(fixture_json("figures.json")).unwrap()
}

/// The amount of `charge` from its usage and the prices of the sheet; none without a price.
fn worked_out(sheet: &Sheet, charge: &Charge) -> Option<Decimal> {
    let price = |kind: &str| match sheet.units.get(&charge.of) {
        Some(unit) => (kind == "call").then_some(unit),
        None => sheet.prices.get(&charge.of)?.get(kind),
    };
    charge
        .usage
        .iter()
        .map(|(kind, count)| {
            let count = Decimal::from(*count);
            if kind == "passed_on" {
                return Some((count * sheet.broken_off_factor).ceil() * price("output")?);
            }
            Some(count * price(kind)?)
        })
        .sum()
}

/// Adds to the total of each of `names`.
fn count_for(totals: &mut BTreeMap<String, Total>, names: &[&str], cost: Decimal, requests: u64) {
    for name in names {
        let total = totals.entry((*name).to_owned()).or_default();
        total.cost += cost;
        total.requests += requests;
    }
}

/// The settled costs and calls of the live traffic, and the requests clients sent, by whom they
/// count for.
fn live_totals(sheet: &Sheet) -> (BTreeMap<String, Total>, BTreeMap<String, u64>) {
    let (mut settled, mut sent) = (BTreeMap::new(), BTreeMap::new());
    for live in &sheet.live {
        let requests = live.statuses.iter().map(|_| 1).sum::<u64>();
        let Some(key) = &live.key else {
            // Nobody's request, which only the platform counts.
            *sent.entry("*".to_owned()).or_default() += requests;
            continue;
        };
        let owner = &sheet.keys[key];
        let org = &sheet.teams[&owner.team];
        for charge in live.settled.iter().flatten() {
            let names = [key.as_str(), &owner.team, &owner.user, org, "*"];
            count_for(&mut settled, &names, sheet.charges[charge].amount, 1);
        }
        for name in [owner.team.as_str(), org, "*"] {
            *sent.entry(name.to_owned()).or_default() += requests;
        }
    }
    (settled, sent)
}

/// The costs and calls of the history from `from` to `to`.
fn past_totals(sheet: &Sheet, from: Date, to: Date) -> BTreeMap<String, Total> {
    let mut totals = BTreeMap::new();
    for past in &sheet.history {
        if in_window(utc_day(past.at), from, to) {
            let mut names = vec![past.team.as_str(), &sheet.teams[&past.team], "*"];
            names.extend(past.user.as_deref());
            let requests = u64::from(past.origin == "user");
            count_for(&mut totals, &names, past.billed(), requests);
        }
    }
    totals
}

fn bulk_by_month(bulk: &Bulk) -> BTreeMap<String, Decimal> {
    let mut months = BTreeMap::new();
    for before in 0..bulk.days {
        let day = bulk.from.saturating_add(i64::from(before).days());
        let amount = Decimal::from(before + 1) * bulk.step;
        *months.entry(day.strftime("%Y-%m").to_string()).or_default() += amount;
    }
    months
}

/// What does not add up in `sheet`, worked out again with plain decimal sums.
fn sums_that_are_wrong(sheet: &Sheet) -> Vec<String> {
    let mut wrong = Vec::new();
    for (name, charge) in &sheet.charges {
        let amount = worked_out(sheet, charge);
        if amount != Some(charge.amount) || charge.source.is_empty() {
            wrong.push(format!("charge {name}: {} is {amount:?}", charge.amount));
        }
    }
    for live in &sheet.live {
        let sums: Vec<Decimal> = live
            .settled
            .iter()
            .map(|settled| settled.iter().map(|one| sheet.charges[one].amount).sum())
            .collect();
        let logged = live.log_cost.iter().zip(&sums);
        let agree = logged.fold(true, |all, (cost, sum)| {
            all && cost.map_or(sum.is_zero(), |cost| cost == *sum)
        });
        let each = [live.settled.len(), live.log_cost.len()];
        if !agree || each != [live.statuses.len(); 2] {
            wrong.push(format!("{}: the log costs are {sums:?}", live.id));
        }
    }
    wrong.extend(totals_that_are_wrong(sheet));
    wrong
}

/// `live` and the relative records of the last `days` days.
fn with_recent(sheet: &Sheet, days: u32, live: &Total) -> Total {
    let mut sum = live.clone();
    for one in sheet.relative.iter().filter(|one| one.days_ago < days) {
        sum.cost += one.amount;
        sum.requests += 1;
    }
    sum
}

fn totals_that_are_wrong(sheet: &Sheet) -> Vec<String> {
    let mut wrong = Vec::new();
    let mut hold = |what: &str, name: &str, stated: String, sum: String| {
        if stated != sum {
            wrong.push(format!("{what} {name}: {stated} is {sum}"));
        }
    };
    let day = |month, day| jiff::civil::date(2026, month, day);
    let (settled, sent) = live_totals(sheet);
    let april = past_totals(sheet, day(4, 1), day(4, 30));
    for (what, stated, sums) in [
        ("live", &sheet.totals.live, &settled),
        ("april", &sheet.totals.april, &april),
    ] {
        for (name, total) in stated {
            hold(
                what,
                name,
                format!("{total:?}"),
                format!("{:?}", sums[name]),
            );
        }
    }
    for (name, count) in &sheet.totals.live_sent {
        hold("sent", name, count.to_string(), sent[name].to_string());
    }
    for (days, total) in &sheet.totals.recent {
        let sum = with_recent(sheet, *days, &settled["@b1"]);
        let (stated, sum) = (format!("{total:?}"), format!("{sum:?}"));
        hold("recent", &days.to_string(), stated, sum);
    }
    let months = bulk_by_month(&sheet.bulk);
    hold(
        "bulk",
        "months",
        format!("{:?}", sheet.totals.bulk),
        format!("{months:?}"),
    );
    let week = past_totals(sheet, day(3, 30), day(4, 5));
    let stated = sheet.totals.week_of_30_march;
    hold(
        "week",
        "30 March",
        stated.to_string(),
        week["*"].cost.to_string(),
    );
    wrong
}

const COST: &str = "cost";

fn day_cost(place: &str, day: &str, value: &str) -> Figure {
    Figure::new(place, &[day, "@a1"], COST, value)
}

#[test]
fn differences_name_the_row_that_was_broken() {
    let api = "F01/api/admin/april";
    let first = day_cost(api, "2026-04-01", "0.04816");
    let second = day_cost(api, "2026-04-02", "0.0005");
    let expected = [first.clone(), second.clone()];

    assert_eq!(differences(&expected, &expected), []);
    assert_eq!(
        differences(&expected, &[second.clone(), first.clone()]),
        [],
        "the order of the rows says nothing"
    );
    assert_eq!(
        differences(&expected, std::slice::from_ref(&first)),
        [Difference::Missing(second.clone())]
    );
    let other = day_cost(api, "2026-04-03", "1");
    assert_eq!(
        differences(&expected, &[first.clone(), second.clone(), other.clone()]),
        [Difference::Extra(other)]
    );
    assert_eq!(
        differences(&expected, &[first.clone(), first.clone(), second.clone()]),
        [Difference::Extra(first.clone())],
        "the same row twice"
    );
    assert_eq!(
        differences(
            &expected,
            &[day_cost(api, "2026-04-01", "0.04817"), second.clone()]
        ),
        [Difference::Changed {
            expected: first.clone(),
            actual: "0.04817".to_owned(),
        }]
    );
    assert_eq!(
        differences(
            &expected,
            &[day_cost(api, "2026-04-01", "0.0481600"), second]
        ),
        [],
        "zeros behind an amount are no difference"
    );
}

#[test]
fn a_page_is_held_to_its_letters() {
    let page = "F01/page/admin/april";
    assert_eq!(
        differences(
            &[day_cost(page, "2026-04-01", "$0.05")],
            &[day_cost(page, "2026-04-01", "$0.050")]
        ),
        [Difference::Changed {
            expected: day_cost(page, "2026-04-01", "$0.05"),
            actual: "$0.050".to_owned(),
        }]
    );
    assert_eq!(
        differences(
            &[day_cost(page, "2026-04-01", "0.5")],
            &[day_cost(page, "2026-04-01", "0.50")]
        )
        .len(),
        1
    );
}

#[test]
fn both_spellings_of_an_id_are_one_name() {
    let (org, team) = (Ulid::from_parts(1, 2), Ulid::from_parts(3, 4));
    let names = Names(BTreeMap::from([
        ("@org-a".to_owned(), org),
        ("@a1".to_owned(), team),
    ]));
    let uuid = |id: Ulid| Uuid::from_u128(id.0).to_string();
    assert_eq!(names.symbolic(&format!("req_{team}")), "@a1");
    assert_eq!(names.id("@a1"), team);
    assert_eq!(names.symbolic(&team.to_string()), "@a1");
    assert_eq!(names.symbolic(&uuid(team)), "@a1");
    assert_eq!(
        names.symbolic(&format!("{org}:{}", uuid(team))),
        "@org-a:@a1"
    );
    assert_eq!(names.symbolic("openai"), "openai");
}

#[test]
fn windows_follow_the_day_of_the_record() {
    let at = |text: &str| text.parse::<jiff::Timestamp>().unwrap();
    let written = at("2026-12-31T23:59:50Z");
    let sheet = sheet();
    let sum = |span: Span, now: &str| -> Decimal {
        let (from, to) = span.days(at(now));
        sheet
            .relative
            .iter()
            .filter(|one| {
                let day = utc_day(written)
                    .checked_sub(i64::from(one.days_ago).days())
                    .unwrap();
                in_window(day, from, to)
            })
            .map(|one| one.amount)
            .sum()
    };
    let amount = |text: &str| Decimal::from_str(text).unwrap();
    // The records are of 31, 30, 25, 24, 2 and 1 December.
    let before = "2026-12-31T23:59:59Z";
    assert_eq!(sum(Span::Week, before), amount("0.07"));
    assert_eq!(sum(Span::Days30, before), amount("0.31"));
    assert_eq!(sum(Span::Month, before), amount("0.63"));
    let after = "2027-01-01T00:00:01Z";
    assert_eq!(sum(Span::Week, after), amount("0.03"));
    assert_eq!(sum(Span::Days30, after), amount("0.15"));
    assert_eq!(sum(Span::Month, after), Decimal::ZERO);
}

/// A proof of the one figure `F01`, and what a run found of it.
fn claimed(status: &str, limits: &str, defect: &[Difference]) -> Proof {
    serde_json::from_value(serde_json::json!({
        "functions": {},
        "figures": {"F01": {
            "status": status, "tests": ["a_case"], "limits": limits, "defect": defect,
        }},
        "routes": {},
        "undeclared": {},
    }))
    .unwrap()
}

fn found(differences: Option<Vec<Difference>>) -> Findings {
    BTreeMap::from([("F01".to_owned(), differences)])
}

/// What is asked for by the week or by the month is found under its first day, which the pages and
/// the API call by its date unless it is the day of the run.
#[test]
fn the_week_and_the_month_of_the_run_have_a_first_day() {
    let of = |live: &str| {
        dated(
            "{live_week} | {live_month} | {live_day}",
            live.parse().unwrap(),
        )
    };
    assert_eq!(of("2026-12-30"), "2026-12-28 | 2026-12-01 | {live_day}");
    assert_eq!(of("2027-01-03"), "2026-12-28 | 2027-01-01 | {live_day}");
    assert_eq!(of("2027-02-01"), "{live_day} | {live_day} | {live_day}");
}

/// What is sent after midnight is of another day than the one that is asked for.
#[test]
fn a_run_does_not_begin_shortly_before_midnight() {
    let wait = |at: &str| until_a_long_day(at.parse().unwrap());
    assert_eq!(wait("2026-04-01T00:00:00Z"), None);
    assert_eq!(wait("2026-04-01T23:50:00Z"), None);
    assert_eq!(wait("2026-04-01T23:50:01Z"), Some(Duration::from_secs(599)));
    assert_eq!(
        wait("2026-04-01T23:59:59.5Z"),
        Some(Duration::from_millis(500))
    );
}

/// An answer without the list that is read is wrong, not one without rows.
#[test]
fn a_list_that_is_not_there_is_no_empty_one() {
    let answer = json!({"items": [], "one": {"id": 1}});
    assert_eq!(rows_at(&answer, "/items"), Some([].as_slice()));
    let one = [json!({"id": 1})];
    assert_eq!(rows_at(&answer, "/one"), Some(one.as_slice()));
    assert_eq!(rows_at(&answer, "/rows"), None);
}

/// A column of a page that is neither compared nor left out for a reason is named, and so is a
/// reason for one that is not there.
#[test]
fn a_column_nobody_compares_is_named() {
    let view = json!({
        "figure": "F02", "caller": "@admin", "what": "spend", "key": ["Day"],
        "columns": ["Cost"], "left_out": {"Share": "worked out from the cost"},
    });
    let view: View = serde_json::from_value(view).unwrap();
    let read = |columns: &[&str]| {
        let cells = columns.iter().map(|column| Cell {
            row: vec!["2026-04-01".to_owned()],
            column: (*column).to_owned(),
            value: "1".to_owned(),
        });
        view.unaccounted(&cells.collect::<Vec<Cell>>())
    };
    assert_eq!(read(&["Day", "Cost", "Share"]), Vec::<String>::new());
    assert_eq!(
        read(&["Day", "Cost", "Share", "Requests", "Requests"]),
        ["F02/page/admin/spend shows Requests"]
    );
    assert_eq!(
        read(&["Day", "Cost"]),
        ["F02/page/admin/spend has no Share"]
    );
}

#[test]
fn a_registered_defect_must_match_exactly() {
    let lost = Difference::Missing(day_cost("F01/api/admin/april", "2026-04-01", "1"));
    let other = Difference::Missing(day_cost("F01/api/admin/april", "2026-04-02", "2"));
    let stored = Difference::Missing(day_cost("F01/store/admin/april", "2026-04-02", "2"));
    let known = claimed("defective", "D1", std::slice::from_ref(&lost));

    assert_eq!(
        verdicts(&known, &found(Some(vec![lost.clone()]))),
        Vec::<String>::new()
    );
    let more = verdicts(&known, &found(Some(vec![lost.clone(), other.clone()])));
    assert_eq!(more.len(), 1, "{more:?}");
    assert!(more[0].contains("more than registered"), "{more:?}");
    let changed = verdicts(&known, &found(Some(vec![other])));
    assert_eq!(changed.len(), 2, "one more and one less: {changed:?}");
    let fixed = verdicts(&known, &found(Some(Vec::new())));
    assert_eq!(fixed.len(), 1, "{fixed:?}");
    assert!(fixed[0].contains("fixed: update the proof"), "{fixed:?}");

    let proven = claimed("proven", "", &[]);
    let broken = verdicts(&proven, &found(Some(vec![lost.clone()])));
    assert_eq!(broken.len(), 1, "{broken:?}");
    assert!(broken[0].contains("more than registered"), "{broken:?}");
    assert_eq!(
        verdicts(&proven, &found(Some(Vec::new()))),
        Vec::<String>::new()
    );

    let with_store = claimed("defective", "D1, D4", &[lost.clone(), stored]);
    assert_eq!(
        verdicts(&with_store, &found(Some(vec![lost]))),
        Vec::<String>::new(),
        "what a case of the store holds is not asked of the run"
    );
}

#[test]
fn a_claim_says_what_its_status_needs() {
    let lost = Difference::Missing(day_cost("F01/api/admin/april", "2026-04-01", "1"));
    let one = |proof: &Proof, findings: &Findings, text: &str| {
        let said = verdicts(proof, findings);
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(said[0].contains(text), "{said:?}");
    };
    let clean = found(Some(Vec::new()));
    let wrong = found(Some(vec![lost.clone()]));
    one(&claimed("defective", "D1", &[]), &clean, "names no defect");
    one(
        &claimed("proven", "", std::slice::from_ref(&lost)),
        &wrong,
        "is proven and names a defect",
    );
    one(
        &claimed("unproven", "read in part", &[]),
        &wrong,
        "more than registered",
    );
    let mut silent = claimed("proven", "", &[]);
    let function = Claim {
        status: Status::Unproven,
        tests: Vec::new(),
        limits: String::new(),
        defect: Vec::new(),
    };
    silent
        .functions
        .insert("home/overview".to_owned(), function);
    one(&silent, &clean, "home/overview needs a reason");
}

#[test]
fn a_figure_that_was_not_read_is_not_proven() {
    let unread = verdicts(&claimed("proven", "", &[]), &found(None));
    assert_eq!(unread.len(), 1, "{unread:?}");
    assert!(unread[0].contains("was not read"), "{unread:?}");
    let missing = verdicts(&claimed("proven", "", &[]), &Findings::new());
    assert_eq!(missing.len(), 1, "{missing:?}");
    assert!(missing[0].contains("was not read"), "{missing:?}");

    let silent = verdicts(&claimed("unproven", "", &[]), &found(None));
    assert_eq!(silent.len(), 1, "{silent:?}");
    assert!(silent[0].contains("needs a reason"), "{silent:?}");
    assert_eq!(
        verdicts(&claimed("unproven", "no stand-in", &[]), &found(None)),
        Vec::<String>::new()
    );

    let mut nameless = claimed("proven", "", &[]);
    nameless.figures.get_mut("F01").unwrap().tests.clear();
    let nameless = verdicts(&nameless, &found(Some(Vec::new())));
    assert_eq!(nameless.len(), 1, "{nameless:?}");
    assert!(nameless[0].contains("names no case"), "{nameless:?}");
}

#[test]
fn the_fixture_adds_up() {
    assert_eq!(sums_that_are_wrong(&sheet()), Vec::<String>::new());
}

/// What `pages.json` declares: every `<page>/<function>` and every route.
fn declared() -> (BTreeSet<String>, BTreeMap<String, Vec<String>>) {
    let path = litellm_test_suite::workspace_root().join("console/pages.json");
    let pages: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let texts = |value: &serde_json::Value| -> Vec<String> {
        value
            .as_array()
            .unwrap()
            .iter()
            .map(|one| one.as_str().unwrap().to_owned())
            .collect()
    };
    let mut functions = BTreeSet::new();
    let mut routes = BTreeMap::new();
    for page in pages["pages"].as_array().unwrap() {
        let id = page["id"].as_str().unwrap();
        for function in texts(&page["functions"]) {
            functions.insert(format!("{id}/{function}"));
        }
        routes.insert(id.to_owned(), texts(&page["api"]));
    }
    (functions, routes)
}

#[test]
fn the_proof_lists_every_function_figure_and_route() {
    let proof = proof();
    let (functions, pages) = declared();
    let routes: BTreeSet<String> = pages.into_values().flatten().collect();
    let figures: BTreeSet<String> = (1..=20).map(|n| format!("F{n:02}")).collect();
    // The names only one of the two has.
    let apart = |listed: Vec<&String>, wanted: &BTreeSet<String>| -> Vec<String> {
        let listed: BTreeSet<String> = listed.into_iter().cloned().collect();
        listed.symmetric_difference(wanted).cloned().collect()
    };
    let none = Vec::<String>::new();
    assert_eq!(apart(proof.functions.keys().collect(), &functions), none);
    assert_eq!(apart(proof.figures.keys().collect(), &figures), none);
    assert_eq!(apart(proof.routes.keys().collect(), &routes), none);
    let twice: Vec<&String> = proof
        .undeclared
        .keys()
        .filter(|route| routes.contains(*route))
        .collect();
    assert_eq!(twice, Vec::<&String>::new(), "declared after all");
    let named: BTreeSet<String> = proof
        .routes
        .values()
        .chain(proof.undeclared.values())
        .flatten()
        .cloned()
        .collect();
    assert_eq!(named, figures, "every figure has a route");
}
/// What a client sends; `$group` in a body stands for the model group of the entry.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Ask {
    Json {
        path: String,
        #[serde(default)]
        headers: BTreeMap<String, String>,
        body: Value,
    },
    Form {
        path: String,
        fields: BTreeMap<String, Value>,
        file: Upload,
    },
    /// A call of the tool `name` of the MCP server.
    Tool { name: String, arguments: Value },
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Upload {
    name: String,
    #[serde(rename = "type")]
    content_type: String,
    text: String,
}

/// What a stand-in answers; `$<name>` in a body stands for the usage in
/// `fixtures/usage/<name>.json`.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Answer {
    Json {
        status: u16,
        #[serde(default)]
        delay_ms: u64,
        body: Value,
    },
    /// 200 with a body that is no JSON.
    Text(String),
    /// A stream of these events, closed after the last.
    Events(Vec<Value>),
    /// A stream that stays open after this event and says nothing more.
    StallsAfter(Value),
}

/// One deployment an entry is answered by.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Served {
    provider: String,
    model: String,
    /// One for each time it is asked; the last answers every time after.
    replies: Vec<String>,
}

/// A stream without a closing event: how the ledger and the log have to state it.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Ending {
    live: Live,
    basis: String,
    outcome: String,
    #[serde(rename = "_source")]
    source: String,
}

/// `value` with what its placeholders stand for.
fn filled(value: &Value, group: &str) -> Value {
    match value {
        Value::String(text) => match text.strip_prefix('$') {
            Some("group") => json!(group),
            Some(name) => fixture_json(&format!("../usage/{name}.json"))["usage"].clone(),
            None => value.clone(),
        },
        Value::Array(items) => items.iter().map(|item| filled(item, group)).collect(),
        Value::Object(fields) => fields
            .iter()
            .map(|(name, field)| (name.clone(), filled(field, group)))
            .collect(),
        Value::Null | Value::Bool(_) | Value::Number(_) => value.clone(),
    }
}

/// A text as it is, anything else as JSON.
fn as_text(value: Value) -> String {
    match value {
        Value::String(text) => text,
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::Array(_) | Value::Object(_) => {
            value.to_string()
        }
    }
}

fn reply(answer: &Answer) -> Reply {
    match answer {
        Answer::Json {
            status,
            delay_ms,
            body,
        } => Reply::json(*status, &filled(body, "")).with_delay(Duration::from_millis(*delay_ms)),
        Answer::Text(text) => Reply::bytes("application/json", text.as_bytes()),
        Answer::Events(events) => {
            let data: Vec<String> = events
                .iter()
                .map(|event| as_text(filled(event, "")))
                .collect();
            Reply::sse(&data.iter().map(String::as_str).collect::<Vec<_>>())
        }
        Answer::StallsAfter(_) => panic!("a stream that stalls is all its stand-in answers"),
    }
}

/// What answers in the place of a provider or an agent.
enum Upstream {
    Recording(RecordingServer),
    Stalled(StalledSsePeer),
}

impl Upstream {
    async fn start(sheet: &Sheet, replies: &[String]) -> Upstream {
        if let [only] = replies
            && let Answer::StallsAfter(event) = &sheet.replies[only]
        {
            let peer = StalledSsePeer::start(&event.to_string()).await.unwrap();
            return Upstream::Stalled(peer);
        }
        let server = RecordingServer::start().await.unwrap();
        for name in replies {
            server.queue(reply(&sheet.replies[name]));
        }
        Upstream::Recording(server)
    }

    fn base_url(&self) -> String {
        let root = match self {
            Upstream::Recording(server) => server.base_url(),
            Upstream::Stalled(peer) => peer.base_url(),
        };
        format!("{}/v1", root.trim_end_matches('/'))
    }

    fn requests(&self) -> usize {
        match self {
            Upstream::Recording(server) => server.requests().len(),
            Upstream::Stalled(peer) => peer.requests(),
        }
    }
}

/// One gateway on a database of its own, with everything the entries of `live` need.
struct World {
    fx: Fixture,
    /// The day it was opened on.
    since: Date,
    config: toml::Table,
    server: ServerProcess,
    /// What the browser needs to sign in, as every spec of the console gets it.
    seed: Value,
    /// A key nobody was given.
    unknown_key: String,
    /// Everyone who reads the console, signed in; `@admin` runs the platform.
    readers: BTreeMap<String, Session>,
    sheet: Sheet,
    live: Vec<Live>,
    /// The imported records; none before the import.
    past: Vec<Past>,
    names: Names,
    /// The secrets of the keys, made by the gateway in this run.
    secrets: BTreeMap<String, SecretValue>,
    /// The stand-ins of each entry in the order they are asked.
    upstreams: BTreeMap<String, Vec<Upstream>>,
    tools: FakeMcpUpstream,
    agent: Upstream,
}

/// What the clients of one entry got.
#[derive(Debug)]
struct Sent {
    id: String,
    statuses: Vec<u16>,
    request_ids: Vec<Ulid>,
}

impl Sent {
    /// Each request by its name, `@<entry>/<number>`, and its id.
    fn requests(&self) -> impl Iterator<Item = (String, Ulid)> {
        let ids = self.request_ids.iter().enumerate();
        ids.map(|(at, id)| (format!("@{}/{}", self.id, at + 1), *id))
    }
}

impl Names {
    /// These and the requests of `sent`.
    fn with_requests(&self, sent: &[Sent]) -> Names {
        let mut names = self.clone();
        names.0.extend(sent.iter().flat_map(Sent::requests));
        names
    }
}

/// A browser that is signed in, as far as the API can tell.
#[derive(Debug, Clone)]
struct Session {
    cookie: String,
    csrf: String,
}

/// Signs in with the `email` and the `password` of `who`.
async fn signed_in(server: &ServerProcess, who: &Value) -> Session {
    let body = json!({"email": who["email"], "password": who["password"]}).to_string();
    let login = post_request("/auth/v1/local/login", None, &[], &body);
    let reply = send(server.port(), &login).await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    let cookies: Vec<&str> = reply
        .headers
        .iter()
        .filter(|(name, _)| name.eq_ignore_ascii_case("set-cookie"))
        .filter_map(|(_, cookie)| cookie.split(';').next())
        .collect();
    let csrf = cookies
        .iter()
        .find_map(|cookie| cookie.strip_prefix("litellm_csrf="));
    Session {
        csrf: csrf.unwrap().to_owned(),
        cookie: cookies.join("; "),
    }
}

/// The settings of the gateway. Its own address is among them: without one it serves no agents.
pub(super) fn configured(fx: &Fixture) -> toml::Table {
    let mut config = with_master_key(fx);
    let own = format!("127.0.0.1:{}", free_port().unwrap());
    let text = |text: &str| toml::Value::String(text.to_owned());
    let dist = console_dir().join("dist");
    let loopback = toml::Value::Array(vec![text("127.0.0.0/8")]);
    let tools = toml::Value::Array(vec![text("127.0.0.1")]);
    // One run reads and writes more than a caller may in a minute, and the imported months stay
    // however long ago they are.
    for (path, value) in [
        ("server.listen", text(&own)),
        ("server.public_base_url", text(&format!("http://{own}"))),
        ("heartbeat.interval", text("1s")),
        ("console.dist_dir", text(&dist.display().to_string())),
        ("request_log.policy_refresh", text("1s")),
        ("request_log.rollup_interval", text("1s")),
        ("admin.rate_limit.read_per_min", 100_000.into()),
        ("admin.rate_limit.write_per_min", 100_000.into()),
        ("http.egress.allow_private_cidrs", loopback),
        ("mcp.allowed_hosts", tools),
        ("billing.retention.spend_events", text("1200 months")),
    ] {
        set(&mut config, path, value);
    }
    config
}

/// Waits until the gateway on `database` goes by everything that has been changed so far. It is not
/// asked for its models: that would be one more request in its log each time.
pub(super) async fn applied(database: &str) {
    let mut conn = PgConnection::connect(database).await.unwrap();
    let until = Instant::now() + STARTUP;
    loop {
        let changed = read_all(&mut conn).await.unwrap();
        let applied = sqlx::query_scalar!(
            "SELECT applied_revisions FROM instance_heartbeats ORDER BY started_at DESC LIMIT 1"
        )
        .fetch_one(&mut conn)
        .await
        .unwrap();
        if serde_json::from_value::<RevisionVector>(applied).unwrap() == changed {
            return;
        }
        assert!(Instant::now() < until, "{changed:?} is not applied");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn open_world(test: &str, live: Vec<Live>) -> World {
    if let Some(wait) = until_a_long_day(jiff::Timestamp::now()) {
        tokio::time::sleep(wait).await;
    }
    let fx = Fixture::new(test);
    let config = configured(&fx);
    let server = fx.spawn(test, &config, &[]);
    server.wait_ready(STARTUP).await.unwrap();
    let FigureSeed { json, names } = seed_figures(&fx, &server).await;
    let mut readers = BTreeMap::new();
    for reader in ["admin", "org_admin", "team_admin", "dual", "member"] {
        let session = signed_in(&server, &json[reader]).await;
        readers.insert(format!("@{reader}"), session);
    }
    let sheet = sheet();
    let agent = Upstream::start(&sheet, &["agent".to_owned()]).await;
    let tools = FakeMcpUpstream::start(FakeMcpConfig::default());
    let mut world = World {
        fx,
        since: utc_day(jiff::Timestamp::now()),
        config,
        server,
        seed: json,
        unknown_key: test_key(),
        readers,
        sheet,
        live,
        past: Vec::new(),
        names: Names(names),
        secrets: BTreeMap::new(),
        upstreams: BTreeMap::new(),
        tools: tools.await.unwrap(),
        agent,
    };
    world.set_prices_and_budgets().await;
    world.name_memberships().await;
    world.make_keys().await;
    world.make_tool_agent_and_guardrail().await;
    world.make_groups().await;
    world.make_groups_of_the_past().await;
    world.wait_until_applied().await;
    world
}

/// The field of a price the fixture calls `what`.
fn price_field(what: &str) -> &'static str {
    match what {
        "input" => "input_cost_per_token",
        "cache_read" => "cache_read_input_token_cost",
        "cache_write_5m" => "cache_creation_input_token_cost",
        "cache_write_1h" => "cache_creation_input_token_cost_above_1hr",
        "output" => "output_cost_per_token",
        "audio_in" => "input_cost_per_audio_token",
        "second" => "input_cost_per_second",
        other => panic!("no price is called {other}"),
    }
}

impl World {
    fn id(&self, name: &str) -> String {
        self.names.id(name).to_string()
    }

    /// One call of the management API by `reader`.
    async fn call(
        &self,
        reader: &str,
        method: &str,
        path: &str,
        version: Option<&str>,
        body: &Value,
    ) -> (u16, String) {
        let once = Ulid::new().to_string();
        let session = &self.readers[reader];
        let mut headers = vec![
            ("Cookie", session.cookie.as_str()),
            ("X-CSRF-Token", session.csrf.as_str()),
            ("Content-Type", "application/json"),
            ("Idempotency-Key", once.as_str()),
        ];
        headers.extend(version.map(|version| ("If-Match", version)));
        let body = match body {
            Value::Null => String::new(),
            body => body.to_string(),
        };
        http(&self.server, method, path, &headers, &body).await
    }

    /// One call by the administrator of the platform; it has to succeed.
    async fn manage(&self, method: &str, path: &str, version: Option<&str>, body: &Value) -> Value {
        let (status, answer) = self.call("@admin", method, path, version, body).await;
        let done = (200..300).contains(&status);
        assert!(done, "{method} {path}: {status} {answer}");
        serde_json::from_str(&answer).unwrap_or(Value::Null)
    }

    /// Makes an object and remembers it as `name`.
    async fn make(&mut self, name: &str, path: &str, body: &Value) -> String {
        let made = self.manage("POST", path, None, body).await;
        let id = made["id"].as_str().unwrap().to_owned();
        self.names.0.insert(name.to_owned(), id.parse().unwrap());
        id
    }

    /// Changes an object that counts its versions, or the `part` of it.
    async fn revise(&self, method: &str, object: &str, part: &str, body: &Value) {
        let read = self.manage("GET", object, None, &Value::Null).await;
        let version = format!("\"{}\"", read["version"]);
        let path = format!("{object}{part}");
        self.manage(method, &path, Some(&version), body).await;
    }

    /// `day` as the fixtures call it when it is one this run has seen: two of them, if midnight
    /// comes in between.
    fn day_name(&self, day: Date) -> String {
        if in_window(day, self.since, utc_day(jiff::Timestamp::now())) {
            LIVE_DAY.to_owned()
        } else {
            day.to_string()
        }
    }

    /// Knows the membership of a user in a team as `<team>/<user>`.
    async fn name_memberships(&mut self) {
        let mut conn = PgConnection::connect(&self.fx.db.url()).await.unwrap();
        let rows = sqlx::query!(
            r#"SELECT id, team_id AS "team!", user_id FROM memberships WHERE team_id IS NOT NULL"#
        )
        .fetch_all(&mut conn)
        .await
        .unwrap();
        for row in rows {
            let of = format!("{}/{}", row.team, row.user_id);
            let name = self.names.symbolic(&of);
            self.names.0.insert(name, from_uuid(row.id));
        }
    }

    /// The names after `sent`: its requests, and `@end` for the end user one of them names.
    async fn names_after(&self, sent: &[Sent]) -> Names {
        let mut conn = PgConnection::connect(&self.fx.db.url()).await.unwrap();
        let end = sqlx::query_scalar!("SELECT id FROM end_users")
            .fetch_one(&mut conn)
            .await
            .unwrap();
        let tool = sqlx::query_scalar!("SELECT id FROM mcp_tools WHERE tool_name = 'echo'")
            .fetch_optional(&mut conn)
            .await
            .unwrap();
        let mut names = self.names.with_requests(sent);
        let tool = tool.map(|tool| ("@mcp/echo".to_owned(), from_uuid(tool)));
        names.0.extend(tool);
        names.0.insert("@end".to_owned(), from_uuid(end));
        names
    }

    /// Takes `user` out of `team`.
    async fn let_go(&self, team: &str, user: &str) {
        let membership = self.id(&format!("{team}/{user}"));
        let path = format!("/admin/v1/teams/{}/members/{membership}", self.id(team));
        self.manage("DELETE", &path, None, &Value::Null).await;
    }

    /// Credits the budgets the sheet names, which takes an account that is open.
    async fn adjust_budgets(&self) {
        for (key, amount) in &self.sheet.adjusted {
            let body = json!({
                "scope_type": "key", "scope_id": self.id(key), "period": "month",
                "amount": amount.to_string(), "reason": "a credit of the figures",
            });
            self.manage("POST", "/admin/v1/budget-adjustments", None, &body)
                .await;
        }
    }

    async fn set_prices_and_budgets(&self) {
        for (model, prices) in &self.sheet.prices {
            let price: BTreeMap<&str, serde_json::Number> = prices
                .iter()
                .map(|(what, price)| (price_field(what), price.to_string().parse().unwrap()))
                .collect();
            let body = json!({"key": model, "price": price});
            let path = "/admin/v1/price-overrides";
            self.manage("POST", path, None, &body).await;
        }
        for (name, hard_limit) in &self.sheet.budgets {
            let kind = match self.sheet.teams.contains_key(name) {
                true => "teams",
                false => "organizations",
            };
            let budget = json!({"hard_limit": hard_limit, "soft_limit": null, "period": "month"});
            let object = format!("/admin/v1/{kind}/{}", self.id(name));
            let body = json!({"policy": {"budget": budget}});
            self.revise("PUT", &object, "/limit-policy", &body).await;
        }
    }

    async fn make_keys(&mut self) {
        let body = json!({"name": "fig-p1", "team_id": self.id("@a1")});
        self.make("@p1", "/admin/v1/projects", &body).await;
        for tag in ["t1", "t2"] {
            let body = json!({"name": format!("fig-{tag}"), "org_id": self.id("@org-a")});
            self.make(&format!("@{tag}"), "/admin/v1/tags", &body).await;
        }
        let body = |(name, of): (&String, &KeyOwner)| {
            let body = json!({
                "name": format!("fig-{}", name.trim_start_matches('@')),
                "team_id": self.id(&of.team),
                "owner": {"user_id": self.id(&of.user)},
                "project_id": of.project.as_deref().map(|project| self.id(project)),
                "limit_policy": of.limit_policy,
                "scopes": ["inference", "mcp"],
            });
            (name.clone(), body)
        };
        let keys: Vec<(String, Value)> = self.sheet.keys.iter().map(body).collect();
        for (name, body) in keys {
            let made = self.manage("POST", "/admin/v1/keys", None, &body).await;
            let id = made["key_id"].as_str().unwrap().parse().unwrap();
            let secret = SecretValue::new(made["secret"].as_str().unwrap());
            self.names.0.insert(name.clone(), id);
            self.secrets.insert(name, secret);
        }
    }

    /// What a stand-in on this machine answers for belongs to the platform: an organization may not
    /// point its own objects at an internal address.
    async fn make_tool_agent_and_guardrail(&mut self) {
        let org = self.id("@org-a");
        let body = json!({
            "owner_org": null, "name": "fig_tools", "transport": "http",
            "url": self.tools.url().unwrap(), "auth": {"kind": "none"},
            "default_cost_per_query": "0", "visibility": "all_keys",
        });
        let server = self.make("@mcp", "/admin/v1/mcp-servers", &body).await;
        let price = self.sheet.units["@mcp/echo"];
        let body = json!({"server_id": server, "tool": "echo", "unit_price": price});
        let path = "/admin/v1/mcp-tool-prices";
        self.manage("PUT", path, None, &body).await;
        let url = self.agent.base_url();
        let body = json!({
            "owner_org_id": null, "name": "fig-agent", "backend_kind": "a2a", "backend_url": url,
            "card": {"name": "fig-agent", "url": url, "protocolVersion": "0.3"},
            "card_version": "0.3", "price": {"cost_per_query": self.sheet.units["@agent"]},
        });
        let agent = self.make("@agent", "/admin/v1/agents", &body).await;
        let path = format!("/admin/v1/agents/{agent}/grants");
        let body = json!({"kind": "org", "id": org});
        self.manage("POST", &path, None, &body).await;
        let body = json!({
            "owner_org": org, "name": "fig-guardrail", "driver": "block_code_execution",
            "modes": ["pre_call"], "params": {},
        });
        self.make("@guardrail", "/admin/v1/guardrails", &body).await;
        let body = self.sheet.subscription.clone();
        self.make("@subscription", "/admin/v1/subscription-accounts", &body)
            .await;
        let team = format!("/admin/v1/teams/{}", self.id("@a1"));
        // A request may name the guardrails and the tags its team allows, and no others.
        let body = json!({
            "allow_request_modification": true, "allowed_tags": ["fig-t1", "fig-t2"],
        });
        self.revise("PATCH", &team, "", &body).await;
    }

    /// For each entry a model group and a stand-in of its own: a deployment that failed is left
    /// alone for a while, which must not reach the next entry.
    async fn make_groups(&mut self) {
        let live = std::mem::take(&mut self.live);
        for entry in &live {
            let Some(key) = &entry.key else { continue };
            let org = self.sheet.teams[&self.sheet.keys[key].team].clone();
            let mut groups = Vec::new();
            for (served, asked) in entry.served_by.iter().zip(&entry.received) {
                // A request is not tried again on a deployment that has just failed it.
                let tries = asked.div_ceil(entry.requests.len());
                let name = match groups.len() {
                    0 => group_of(entry),
                    _ => format!("{}-next", group_of(entry)),
                };
                let (group, upstream) = self.make_group(&name, served, tries).await;
                let body = json!({
                    "grantee_kind": "org", "grantee_id": self.id(&org), "model_group_id": group,
                });
                self.manage("POST", "/admin/v1/grants", None, &body).await;
                groups.push(group);
                let asked = self.upstreams.entry(entry.id.clone()).or_default();
                asked.push(upstream);
            }
            let Some(first) = groups.first() else {
                continue;
            };
            let object = format!("/admin/v1/model-groups/{first}");
            if let [_, next] = groups.as_slice() {
                let body = json!({"general": [next]});
                self.revise("PUT", &object, "/fallbacks", &body).await;
            }
            if entry.cached {
                let body = json!({"enabled": true, "ttl_s": 600});
                self.revise("PUT", &object, "/cache-policy", &body).await;
            }
        }
        self.live = live;
    }

    /// A group whose deployments one stand-in answers. A call
    /// that failed is not tried again at the same deployment, so there is one for each time the
    /// stand-in is to be asked.
    /// The groups the imported history was served by. Nothing is asked of them now.
    async fn make_groups_of_the_past(&mut self) {
        let past = whole_past(&self.sheet, jiff::Timestamp::now());
        let models: BTreeSet<String> = past.into_iter().map(|past| past.model).collect();
        for model in models {
            let body = json!({"owner_org_id": null, "name": model});
            let path = "/admin/v1/model-groups";
            self.make(&format!("@{model}"), path, &body).await;
        }
    }

    async fn make_group(
        &mut self,
        name: &str,
        served: &Served,
        tries: usize,
    ) -> (String, Upstream) {
        let upstream = Upstream::start(&self.sheet, &served.replies).await;
        let body = json!({
            "owner_org_id": null, "name": name, "kind": "api_key",
            "payload": {"api_key": Ulid::new().to_string()},
        });
        let path = "/admin/v1/credentials";
        let credential = self.manage("POST", path, None, &body).await;
        let body = json!({"owner_org_id": null, "name": name});
        let path = "/admin/v1/model-groups";
        let group = self.make(&format!("@{name}"), path, &body).await;
        let body = json!({
            "group_id": group, "provider": served.provider, "upstream_model": served.model,
            "endpoint": {"kind": "url", "base_url": upstream.base_url()},
            "credential_id": credential["id"],
            // Where a request goes whose own tags no deployment has.
            "tags": ["default"],
        });
        for _ in 0..tries.max(1) {
            let path = "/admin/v1/deployments";
            self.manage("POST", path, None, &body).await;
        }
        (group, upstream)
    }

    async fn wait_until_applied(&self) {
        applied(&self.fx.db.url()).await;
    }

    /// Sends one request of `entry` and gives the status and the id it was answered with.
    async fn ask(&self, entry: &Live, ask: &Ask) -> (u16, String) {
        let key = match &entry.key {
            Some(key) => self.secrets[key].expose(),
            None => &self.unknown_key,
        };
        let raw = match ask {
            Ask::Json {
                path,
                headers,
                body,
            } => {
                let headers: Vec<(&str, &str)> = headers
                    .iter()
                    .map(|(name, value)| (name.as_str(), value.as_str()))
                    .collect();
                let body = filled(body, &group_of(entry)).to_string();
                post_request(path, Some(key), &headers, &body)
            }
            Ask::Form { path, fields, file } => {
                let body = form(fields, file, &group_of(entry));
                let kind = format!("multipart/form-data; boundary={BOUNDARY}");
                post_request(path, Some(key), &[], &body).replacen("application/json", &kind, 1)
            }
            Ask::Tool { name, arguments } => return self.call_tool(key, name, arguments).await,
        };
        let stand_ins = self.upstreams.get(&entry.id);
        let stalls = stand_ins.is_some_and(|all| matches!(all.as_slice(), [Upstream::Stalled(_)]));
        if stalls {
            return leave_after_text(self.server.port(), &raw).await;
        }
        let reply = send(self.server.port(), &raw).await;
        let id = reply.header(REQUEST_ID).unwrap_or_default();
        (reply.status, bare(id))
    }

    async fn call_tool(&self, key: &str, name: &str, arguments: &Value) -> (u16, String) {
        let client = McpTestClient::new(&self.server.base_url())
            .unwrap()
            .with_token(key);
        let params = json!({"name": format!("fig_tools-{name}"), "arguments": arguments});
        let headers = [(PROTOCOL_VERSION_HEADER, "2025-11-25")];
        let body = rpc_body(1, "tools/call", params);
        let reply = client
            .send("POST", "/mcp", &headers, Some(&body))
            .await
            .unwrap();
        assert_eq!(
            reply.result()["isError"].as_bool(),
            Some(false),
            "{reply:?}"
        );
        (reply.status, self.request_of_the_tool().await)
    }

    /// The answer to a tool call does not name its request: the ledger does, where it is the only
    /// one of a tool.
    async fn request_of_the_tool(&self) -> String {
        let mut conn = PgConnection::connect(&self.fx.db.url()).await.unwrap();
        let until = Instant::now() + STARTUP;
        loop {
            let request = sqlx::query_scalar!(
                "SELECT request_id FROM spend_events WHERE resource_kind = 'mcp_tool'"
            );
            if let Some(request) = request.fetch_optional(&mut conn).await.unwrap() {
                return from_uuid(request).to_string();
            }
            assert!(
                Instant::now() < until,
                "the call of the tool is not settled"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

const REQUEST_ID: &str = "x-request-id";

/// A request id as the answers write it, without the letters before its number.
fn bare(id: &str) -> String {
    id.trim_start_matches("req_").to_owned()
}
const BOUNDARY: &str = "figures";

/// The model a client of `entry` asks for.
fn group_of(entry: &Live) -> String {
    format!("fig-{}", entry.id)
}

fn form(fields: &BTreeMap<String, Value>, file: &Upload, group: &str) -> String {
    let mut body = String::new();
    for (name, value) in fields {
        let value = as_text(filled(value, group));
        body.push_str(&format!(
            "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
        ));
    }
    let Upload {
        name,
        content_type,
        text,
    } = file;
    body.push_str(&format!(
        "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\nContent-Type: {content_type}\r\n\r\n{text}\r\n--{BOUNDARY}--\r\n"
    ));
    body
}

/// Sends `raw` and hangs up as soon as the text of the stalled stream has come.
async fn leave_after_text(port: u16, raw: &str) -> (u16, String) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    stream.write_all(raw.as_bytes()).await.unwrap();
    let mut seen = Vec::new();
    let read = async {
        while !String::from_utf8_lossy(&seen).contains("how are you today?") {
            assert_ne!(stream.read_buf(&mut seen).await.unwrap(), 0, "closed early");
        }
    };
    tokio::time::timeout(STARTUP, read).await.unwrap();
    let text = String::from_utf8_lossy(&seen).into_owned();
    let (head, _) = text.split_once("\r\n\r\n").unwrap();
    let status = head.split(' ').nth(1).unwrap().parse().unwrap();
    let id = head
        .lines()
        .filter_map(|line| line.split_once(": "))
        .find(|(name, _)| name.eq_ignore_ascii_case(REQUEST_ID))
        .map(|(_, id)| bare(id));
    (status, id.unwrap_or_default())
}

/// Sends the entries `ids` one after another, each request once the one before is answered.
async fn send_live(world: &World, ids: &[&str]) -> Vec<Sent> {
    let mut all = Vec::new();
    for id in ids {
        let entry = world.live.iter().find(|entry| entry.id == *id).unwrap();
        let mut sent = Sent {
            id: entry.id.clone(),
            statuses: Vec::new(),
            request_ids: Vec::new(),
        };
        for name in &entry.requests {
            let (status, request) = world.ask(entry, &world.sheet.requests[name]).await;
            sent.statuses.push(status);
            let request = request.parse();
            sent.request_ids.push(
                request.unwrap_or_else(|_| panic!("{} {name}: {status}, no request id", entry.id)),
            );
        }
        all.push(sent);
    }
    all
}
/// The records of the fixture, the relative ones counted back from `now`.
fn whole_past(sheet: &Sheet, now: jiff::Timestamp) -> Vec<Past> {
    let bulk = &sheet.bulk;
    let of_bulk = (1..=bulk.days).map(|day| Past {
        id: format!("bulk {day}"),
        at: noon(bulk.from.checked_add(i64::from(day - 1).days()).unwrap()),
        team: "@b1".to_owned(),
        key: Some(bulk.key.clone()),
        user: Some("@dual".to_owned()),
        model: bulk.model.clone(),
        provider: Some(bulk.provider.clone()),
        origin: "user".to_owned(),
        tags: Vec::new(),
        amount: bulk.step * Decimal::from(day),
        metered_only: false,
    });
    let of_relative = sheet.relative.iter().map(|relative| Past {
        id: format!("{} days", relative.days_ago),
        at: now - jiff::SignedDuration::from_hours(24 * i64::from(relative.days_ago)),
        team: "@b1".to_owned(),
        key: Some("@k3".to_owned()),
        user: Some("@dual".to_owned()),
        model: "o3-mini".to_owned(),
        provider: Some("openai".to_owned()),
        origin: "user".to_owned(),
        tags: Vec::new(),
        amount: relative.amount,
        metered_only: false,
    });
    let listed = sheet.history.iter().cloned();
    listed.chain(of_bulk).chain(of_relative).collect()
}

fn noon(day: Date) -> jiff::Timestamp {
    day.at(12, 0, 0, 0)
        .to_zoned(TimeZone::UTC)
        .unwrap()
        .timestamp()
}

fn imported(world: &World, price: PriceVersion, past: &Past) -> ImportedOperation {
    let id = |name: &String| world.names.id(name);
    let tags = past.tags.iter().map(|tag| ImportedTag {
        id: TagId::new(id(tag)),
        name: format!("fig-{}", tag.trim_start_matches('@')),
    });
    let (org, team) = (
        OrgId::new(id(&world.sheet.teams[&past.team])),
        TeamId::new(id(&past.team)),
    );
    let group = ModelGroupId::new(id(&format!("@{}", past.model)));
    let base = settlement(
        (org, team, group),
        price,
        past.at,
        past.amount,
        &past.provider,
    );
    ImportedOperation {
        request_id: RequestId::from_ulid(id(&format!("@{}", past.id))),
        origin: past.origin.clone(),
        charge_policy: match past.metered_only {
            true => "metered_only".to_owned(),
            false => base.charge_policy.clone(),
        },
        key: past.key.as_ref().map(|key| ApiKeyId::new(id(key))),
        user: past.user.as_ref().map(|user| UserId::new(id(user))),
        membership: past
            .user
            .as_ref()
            .map(|user| MembershipId::new(world.names.id(&format!("{}/{user}", past.team)))),
        tags: tags.collect(),
        ..base
    }
}

/// A settlement of `amount` at `at`, as an export of the ledger states it.
fn settlement(
    (org, team, group): (OrgId, TeamId, ModelGroupId),
    price: PriceVersion,
    at: jiff::Timestamp,
    amount: Decimal,
    provider: &Option<String>,
) -> ImportedOperation {
    let base = contract_record(org, team, price);
    let amount = Money::new(amount);
    ImportedOperation {
        resource_id: group.ulid(),
        provider: provider.clone(),
        upper_bound: amount,
        bound_units: UpperBound {
            amount,
            ..base.bound_units
        },
        period_anchor: at,
        event_at: at,
        terminal_at: at,
        amount,
        detail: UsageDetail::Operation {
            resource: ResourceRef::ModelGroup(group),
            deployment: None,
            provider: provider.clone(),
        },
        cost: CostBreakdown {
            total: amount,
            ..base.cost
        },
        ..base
    }
}

/// The partitions of the ledger from March 2026 to last month, without which an import refuses a
/// record of those months.
async fn make_months(pool: &sqlx::PgPool) {
    sqlx::query!(
        r#"DO $$ DECLARE m date; BEGIN
           FOR m IN SELECT g::date FROM generate_series(date '2026-03-01', date_trunc('month', now() AT TIME ZONE 'UTC') - interval '1 month', interval '1 month') g LOOP
             IF to_regclass(format('spend_events_p%s', to_char(m, 'YYYYMM'))) IS NULL THEN
               EXECUTE format('CREATE TABLE spend_events_p%s PARTITION OF spend_events FOR VALUES FROM (%L) TO (%L)',
                              to_char(m, 'YYYYMM'), m::timestamp AT TIME ZONE 'UTC', (m + interval '1 month')::timestamp AT TIME ZONE 'UTC');
             END IF;
           END LOOP; END $$"#
    )
    .execute(pool)
    .await
    .unwrap();
}

/// Imports the history as a restore does it: with the gateway down, into partitions of the months
/// the records are of, by the command line of the server in maintenance.
async fn import_history(world: &mut World, test: &str) {
    let pool = world.fx.db.pool().await.unwrap();
    let price = sqlx::query!(
        r#"SELECT (SELECT id FROM catalog_versions
                    WHERE is_active AND doc_kind = 'price_catalog') AS "catalog!",
                  (SELECT max(revision) FROM price_override_versions) AS "overrides!""#
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let price = PriceVersion {
        catalog: CatalogVersionId::new(from_uuid(price.catalog)),
        overrides: OverridesRevision(price.overrides.try_into().unwrap()),
    };
    world.past = whole_past(&world.sheet, jiff::Timestamp::now());
    let requests = world
        .past
        .iter()
        .map(|past| (format!("@{}", past.id), Ulid::new()));
    world.names.0.extend(requests);
    let past = world.past.iter();
    let records = past.map(|past| imported(world, price, past)).collect();
    let left = world.server.stop(STARTUP).unwrap();
    assert!(left.success(), "{left:?}");
    make_months(&pool).await;
    pool.close().await;
    let mut config = world.config.clone();
    set(
        &mut config,
        "billing.maintenance",
        toml::Value::Boolean(true),
    );
    run_import(&format!("{test}_import"), config, records).await;
    world.server = world.fx.spawn(test, &world.config, &[]);
    world.server.wait_ready(STARTUP).await.unwrap();
    world.wait_until_applied().await;
}

async fn run_import(case: &str, config: toml::Table, records: Vec<ImportedOperation>) {
    let dir = dist_dir(case).unwrap();
    let (settings, file) = (dir.join("litellm.toml"), dir.join("history.jsonl"));
    std::fs::write(&settings, toml::to_string(&config).unwrap()).unwrap();
    let lines: Vec<String> = records
        .iter()
        .map(|record| serde_json::to_string(record).unwrap())
        .collect();
    std::fs::write(&file, lines.join("\n") + "\n").unwrap();
    let output = tokio::task::spawn_blocking(move || {
        let (settings, file) = (settings.display().to_string(), file.display().to_string());
        let args = [
            "--config",
            &settings,
            "billing-import",
            "--file",
            &file,
            "--actor",
            ADMIN_EMAIL,
        ];
        run(&args, &[]).unwrap()
    })
    .await
    .unwrap();
    let said = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "{said}{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let done = said.matches(r#""status":"imported""#).count();
    assert_eq!(done, records.len(), "{said}");
}
/// One settlement as the ledger states it, with names in the place of ids.
#[derive(Debug, Clone)]
struct LedgerRow {
    request: String,
    day: Date,
    org: String,
    team: String,
    key: Option<String>,
    user: Option<String>,
    project: Option<String>,
    membership: Option<String>,
    end_user: Option<String>,
    tags: Vec<String>,
    /// The kind of the object that was used, and the object.
    resource: (String, String),
    provider: Option<String>,
    origin: String,
    metered_only: bool,
    basis: Option<String>,
    amount: Decimal,
    /// Input, output, cache read and cache write.
    tokens: [u64; 4],
}

/// The usage in the detail of a settlement.
fn usage_of(detail: &Value) -> &Value {
    match (detail.get("llm"), detail.get("service")) {
        (Some(of), _) | (None, Some(of)) => &of["usage"],
        (None, None) => &Value::Null,
    }
}

/// Input, output, cache read and cache write of `usage`, each the sum of its parts.
fn tokens_of(usage: &Value) -> [u64; 4] {
    let sum = |parts: &[&str]| parts.iter().filter_map(|part| usage[*part].as_u64()).sum();
    [
        sum(&["input_uncached", "audio_in", "image_in", "video_in"]),
        sum(&["output_text", "output_reasoning", "audio_out", "image_out"]),
        sum(&["cache_read", "cache_read_audio", "cache_read_image"]),
        sum(&["cache_write_5m", "cache_write_1h", "cache_write_12h"]),
    ]
}

async fn ledger(conn: &mut PgConnection, names: &Names) -> Vec<LedgerRow> {
    let name = |id: Uuid| names.symbolic(&id.to_string());
    let rows = sqlx::query!(
        r#"SELECT e.request_id, (e.event_at AT TIME ZONE 'UTC')::date::text AS "day!", e.org_id,
                  e.team_id, e.key_id, e.user_id, e.project_id, e.end_user_id, o.membership_id,
                  o.tag_ids, e.resource_kind, e.resource_id, e.provider, e.origin, e.charge_policy,
                  e.settlement_basis, e.cost, e.detail
             FROM spend_events e JOIN billing_operations o ON o.id = e.operation_id
            ORDER BY e.event_at, e.event_id"#
    )
    .fetch_all(conn)
    .await
    .unwrap();
    rows.into_iter()
        .map(|row| LedgerRow {
            request: name(row.request_id),
            day: row.day.parse().unwrap(),
            org: name(row.org_id),
            team: name(row.team_id),
            key: row.key_id.map(name),
            user: row.user_id.map(name),
            project: row.project_id.map(name),
            membership: row.membership_id.map(name),
            end_user: row.end_user_id.map(name),
            tags: row.tag_ids.into_iter().map(name).collect(),
            resource: (row.resource_kind, name(row.resource_id)),
            provider: row.provider,
            origin: row.origin,
            metered_only: row.charge_policy == "metered_only",
            basis: row.settlement_basis,
            amount: row.cost,
            tokens: tokens_of(usage_of(&row.detail)),
        })
        .collect()
}

const ROLLUP_COLUMNS: [&str; 7] = [
    "cost",
    "metered_only_cost",
    "input_tokens",
    "output_tokens",
    "cache_read_tokens",
    "cache_write_tokens",
    "requests",
];

/// What the rollups have to hold for `rows`: every settlement counts once in each scope it was
/// made in, on its day and in its month; a call counts as a request when a user made it.
fn rolled_up(rows: &[LedgerRow]) -> Vec<Figure> {
    let mut sums: BTreeMap<Vec<String>, [Decimal; 7]> = BTreeMap::new();
    for row in rows {
        let (cost, metered_only) = match row.metered_only {
            true => (Decimal::ZERO, row.amount),
            false => (row.amount, Decimal::ZERO),
        };
        let [input, output, read, write] = row.tokens.map(Decimal::from);
        let request = Decimal::from(u8::from(row.origin == "user"));
        let adds = [cost, metered_only, input, output, read, write, request];
        let month = row.day.first_of_month();
        for (scope, id) in scopes_of(row) {
            for (period, start) in [("day", row.day), ("month", month)] {
                let (kind, resource) = &row.resource;
                let at = [scope, &id, period, &start.to_string(), kind, resource]
                    .map(str::to_owned)
                    .into_iter()
                    .chain([row.provider.clone().unwrap_or_default()]);
                let sum = sums.entry(at.collect()).or_default();
                sum.iter_mut().zip(adds).for_each(|(sum, add)| *sum += add);
            }
        }
    }
    sums.into_iter()
        .flat_map(|(at, sums)| cells("F02/spend_rollups", &at, &ROLLUP_COLUMNS, &sums))
        .collect()
}

fn scopes_of(row: &LedgerRow) -> Vec<(&'static str, String)> {
    let mut scopes = vec![
        ("org", row.org.clone()),
        ("team", row.team.clone()),
        ("org_team", format!("{}:{}", row.org, row.team)),
    ];
    for (scope, id) in [
        ("key", &row.key),
        ("project", &row.project),
        ("membership", &row.membership),
        ("end_user", &row.end_user),
    ] {
        scopes.extend(id.clone().map(|id| (scope, id)));
    }
    scopes.extend(row.tags.iter().cloned().map(|tag| ("tag", tag)));
    scopes
}

/// One figure for each of `columns`.
fn cells(place: &str, row: &[String], columns: &[&str], values: &[Decimal]) -> Vec<Figure> {
    let row: Vec<&str> = row.iter().map(String::as_str).collect();
    columns
        .iter()
        .zip(values)
        .map(|(column, value)| Figure::new(place, &row, column, &value.to_string()))
        .collect()
}

async fn rollups(conn: &mut PgConnection, names: &Names) -> Vec<Figure> {
    let rows = sqlx::query!(
        r#"SELECT scope_type, scope_id, period_type, period_start::text AS "start!", resource_kind,
                  resource_id, provider, cost, metered_only_cost, input_tokens, output_tokens,
                  cache_read_tokens, cache_write_tokens, requests
             FROM spend_rollups"#
    )
    .fetch_all(conn)
    .await
    .unwrap();
    rows.into_iter()
        .flat_map(|row| {
            let at = [
                row.scope_type,
                names.symbolic(&row.scope_id),
                row.period_type,
                row.start,
                row.resource_kind,
                names.symbolic(&row.resource_id.to_string()),
                row.provider,
            ];
            let counts = [
                row.input_tokens,
                row.output_tokens,
                row.cache_read_tokens,
                row.cache_write_tokens,
                row.requests,
            ];
            let mut values = vec![row.cost, row.metered_only_cost];
            values.extend(counts.map(Decimal::from));
            cells("F02/spend_rollups", &at, &ROLLUP_COLUMNS, &values)
        })
        .collect()
}

/// The accounts of the scopes as a whole, by the start of their period.
async fn budgets(conn: &mut PgConnection, names: &Names) -> Vec<Figure> {
    let rows = sqlx::query!(
        r#"SELECT scope_kind, scope_id, period_type, period_start::text AS "start!", settled,
                  reserved, adjustments
             FROM budget_accounts WHERE resource_kind IS NULL"#
    )
    .fetch_all(conn)
    .await
    .unwrap();
    rows.into_iter()
        .flat_map(|row| {
            let scope = names.symbolic(&row.scope_id);
            let at = [row.scope_kind, scope, row.period_type, row.start];
            let values = [row.settled, row.reserved, row.adjustments];
            cells(
                "F04/budget_accounts",
                &at,
                &["settled", "reserved", "adjustments"],
                &values,
            )
        })
        .collect()
}
/// One request as the log states it, with names in the place of ids.
#[derive(Debug, Clone)]
struct LogRow {
    request: String,
    day: Date,
    status: Option<i16>,
    outcome: String,
    cost: Option<Decimal>,
    duration_ms: i32,
    /// Input, output, cache read and cache write.
    tokens: [u64; 4],
    team: Option<String>,
    key: Option<String>,
    provider: Option<String>,
    tool: Option<String>,
}

async fn log_rows(conn: &mut PgConnection, names: &Names) -> Vec<LogRow> {
    let name = |id: Uuid| names.symbolic(&id.to_string());
    let rows = sqlx::query!(
        r#"SELECT request_id, (started_at AT TIME ZONE 'UTC')::date::text AS "day!", http_status,
                  outcome, cost_display, duration_ms, usage_summary, team_id, key_id,
                  provider, tool_name
             FROM request_logs ORDER BY started_at, request_id"#
    )
    .fetch_all(conn)
    .await
    .unwrap();
    rows.into_iter()
        .map(|row| LogRow {
            request: names.symbolic(&row.request_id),
            day: row.day.parse().unwrap(),
            status: row.http_status,
            outcome: row.outcome,
            cost: row.cost_display,
            duration_ms: row.duration_ms.unwrap_or_default(),
            tokens: tokens_of(&row.usage_summary.unwrap_or_default()),
            team: row.team_id.map(name),
            key: row.key_id.map(name),
            provider: row.provider,
            tool: row.tool_name,
        })
        .collect()
}

/// The log is written in the background, so a row comes a moment after its answer.
const LOGGED: Duration = Duration::from_secs(20);

/// Waits until the log has a row for every request of `sent`; the names of those it still lacks
/// when the wait is over.
async fn wait_for_logs(world: &World, sent: &[Sent]) -> Result<(), Vec<String>> {
    let names = world.names.with_requests(sent);
    let until = Instant::now() + LOGGED;
    let mut conn = PgConnection::connect(&world.fx.db.url()).await.unwrap();
    loop {
        let kept: BTreeSet<String> = sqlx::query_scalar!("SELECT request_id FROM request_logs")
            .fetch_all(&mut conn)
            .await
            .unwrap()
            .iter()
            .map(|id| names.symbolic(id))
            .collect();
        let lacks: Vec<String> = sent
            .iter()
            .flat_map(Sent::requests)
            .map(|(name, _)| name)
            .filter(|name| !kept.contains(name))
            .collect();
        if lacks.is_empty() {
            return Ok(());
        }
        if Instant::now() > until {
            return Err(lacks);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}
/// What a page reads of the summary of requests, and the input of them, audio and all. It has columns
/// for the tokens of the cache too, which no page reads.
const LOG_COLUMNS: [&str; 5] = [
    "requests",
    "errors",
    "duration_ms_sum",
    "input_tokens",
    "output_tokens",
];
const CALL_COLUMNS: [&str; 3] = ["calls", "errors", "duration_ms_sum"];

/// The summary of requests by day, team, key, provider and status.
async fn request_rollups(conn: &mut PgConnection, names: &Names) -> Vec<Figure> {
    let name = |id: Option<Uuid>| {
        let name = id.map(|id| names.symbolic(&id.to_string()));
        name.unwrap_or_default()
    };
    let rows = sqlx::query!(
        r#"SELECT day::text AS "day!", team_id, key_id, provider, http_status,
                  sum(requests)::numeric AS "requests!", sum(errors)::numeric AS "errors!",
                  sum(duration_ms_sum)::numeric AS "duration!", sum(input_tokens)::numeric AS "input!",
                  sum(output_tokens)::numeric AS "output!"
             FROM request_rollups GROUP BY 1, 2, 3, 4, 5"#
    )
    .fetch_all(conn)
    .await
    .unwrap();
    let cells = rows.into_iter().map(|row| {
        let status = row.http_status.unwrap_or_default().to_string();
        let provider = row.provider.unwrap_or_default();
        let at = [
            row.day,
            name(row.team_id),
            name(row.key_id),
            provider,
            status,
        ];
        let values = [
            row.requests,
            row.errors,
            row.duration,
            row.input,
            row.output,
        ];
        cells("F09/request_rollups", &at, &LOG_COLUMNS, &values)
    });
    cells.flatten().collect()
}

/// The summary of the calls of tools.
async fn tool_rollups(conn: &mut PgConnection, names: &Names) -> Vec<Figure> {
    let rows = sqlx::query!(
        r#"SELECT day::text AS "day!", team_id, tool_name, calls, errors, duration_ms_sum
             FROM tool_call_rollups"#
    )
    .fetch_all(conn)
    .await
    .unwrap();
    let cells = rows.into_iter().map(|row| {
        let team = row.team_id.map(|id| names.symbolic(&id.to_string()));
        let tool = row.tool_name.unwrap_or_default();
        let at = [row.day, team.unwrap_or_default(), tool];
        let values = [row.calls, row.errors, row.duration_ms_sum].map(Decimal::from);
        cells("F11/tool_call_rollups", &at, &CALL_COLUMNS, &values)
    });
    cells.flatten().collect()
}

/// The summary of what guardrails decided.
async fn guardrail_rollups(conn: &mut PgConnection, names: &Names) -> Vec<Figure> {
    let name = |id: Uuid| names.symbolic(&id.to_string());
    let rows = sqlx::query!(
        r#"SELECT day::text AS "day!", team_id, subject_id, decision, count
             FROM guardrail_rollups"#
    )
    .fetch_all(conn)
    .await
    .unwrap();
    let figures = rows.into_iter().map(|row| {
        let (team, guardrail) = (name(row.team_id), name(row.subject_id));
        let at = [row.day.as_str(), &team, &guardrail, &row.decision];
        Figure::new(
            "F15/guardrail_rollups",
            &at,
            "count",
            &row.count.to_string(),
        )
    });
    figures.collect()
}

/// The three summaries of the log.
async fn log_rollups(conn: &mut PgConnection, names: &Names) -> Vec<Figure> {
    let mut found = request_rollups(conn, names).await;
    found.extend(tool_rollups(conn, names).await);
    found.extend(guardrail_rollups(conn, names).await);
    found
}

/// What the summaries of requests and of tool calls have to hold for `rows`.
fn log_rolled_up(rows: &[LogRow]) -> Vec<Figure> {
    let mut requests: BTreeMap<[String; 5], [Decimal; 5]> = BTreeMap::new();
    let mut calls: BTreeMap<[String; 3], [Decimal; 3]> = BTreeMap::new();
    for row in rows {
        let failed = Decimal::from(u8::from(row.outcome != "success"));
        let took = Decimal::from(row.duration_ms);
        let day = row.day.to_string();
        let team = row.team.clone().unwrap_or_default();
        let at = [
            day.clone(),
            team.clone(),
            row.key.clone().unwrap_or_default(),
            row.provider.clone().unwrap_or_default(),
            row.status.unwrap_or_default().to_string(),
        ];
        let [input, output, _, _] = row.tokens.map(Decimal::from);
        let adds = [Decimal::ONE, failed, took, input, output];
        let sum = requests.entry(at).or_default();
        sum.iter_mut().zip(adds).for_each(|(sum, add)| *sum += add);
        if let Some(tool) = &row.tool {
            let sum = calls.entry([day, team, tool.clone()]).or_default();
            let adds = [Decimal::ONE, failed, took];
            sum.iter_mut().zip(adds).for_each(|(sum, add)| *sum += add);
        }
    }
    let requests = requests
        .iter()
        .flat_map(|(at, sums)| cells("F09/request_rollups", at, &LOG_COLUMNS, sums));
    let calls = calls
        .iter()
        .flat_map(|(at, sums)| cells("F11/tool_call_rollups", at, &CALL_COLUMNS, sums));
    requests.chain(calls).collect()
}
/// Input, output, cache read and cache write of what `charge` stands for.
fn tokens_due(sheet: &Sheet, charge: &Charge) -> [u64; 4] {
    let used = |what: &str| {
        let used = charge.usage.get(what).or(charge.counted.get(what));
        used.copied().unwrap_or_default()
    };
    let passed_on = Decimal::from(used("passed_on")) * sheet.broken_off_factor;
    [
        used("input") + used("audio_in"),
        used("output") + u64::try_from(passed_on.ceil()).unwrap(),
        used("cache_read"),
        used("cache_write_5m") + used("cache_write_1h"),
    ]
}

const TOKEN_COLUMNS: [&str; 4] = [
    "input_tokens",
    "output_tokens",
    "cache_read_tokens",
    "cache_write_tokens",
];

/// The columns of a ledger row that are compared one by one.
struct LedgerDue<'a> {
    day: String,
    org: &'a str,
    team: &'a str,
    key: Option<&'a str>,
    user: Option<&'a str>,
    project: Option<&'a str>,
    provider: Option<&'a str>,
    origin: &'a str,
    metered_only: bool,
    amount: Decimal,
    tokens: [u64; 4],
}

impl LedgerDue<'_> {
    /// `part` counts the settlements of `request`.
    fn figures(&self, request: &str, part: usize) -> Vec<Figure> {
        let part = part.to_string();
        let of = |column: &str, value: &str| {
            Figure::new("F01/spend_events", &[request, &part], column, value)
        };
        let owner = [
            ("day", self.day.as_str()),
            ("org", self.org),
            ("team", self.team),
            ("key", self.key.unwrap_or_default()),
            ("user", self.user.unwrap_or_default()),
            ("project", self.project.unwrap_or_default()),
            ("provider", self.provider.unwrap_or_default()),
            ("origin", self.origin),
            ("metered_only", if self.metered_only { "yes" } else { "no" }),
        ];
        let owner = owner.iter().map(|(column, value)| of(column, value));
        let tokens = TOKEN_COLUMNS.iter().zip(self.tokens);
        let tokens = tokens.map(|(column, tokens)| of(column, &tokens.to_string()));
        let cost = of(COST, &self.amount.to_string());
        owner.chain(tokens).chain([cost]).collect()
    }
}

/// What the ledger has to hold for the traffic of the sheet: one row for each settlement, in the
/// order they are made, for the owner of the key and from the deployment that was asked.
fn due_live(sheet: &Sheet, entries: &[Live]) -> Vec<Figure> {
    let mut due = Vec::new();
    for entry in entries {
        let Some(owner) = entry.key.as_ref().map(|key| &sheet.keys[key]) else {
            continue;
        };
        let asked = entry.served_by.iter().zip(&entry.received);
        let providers: Vec<&str> = asked
            .flat_map(|(served, times)| std::iter::repeat_n(served.provider.as_str(), *times))
            .collect();
        for (request, settled) in entry.settled.iter().enumerate() {
            // The attempts of one request go from provider to provider. Several requests are
            // each answered by the first, unless the gateway kept the answer: then by none.
            let provider = |part: usize| match (request, entry.cached) {
                (0, _) => providers.get(part).copied(),
                (_, false) => providers.first().copied(),
                (_, true) => None,
            };
            for (part, charge) in settled.iter().enumerate() {
                let charge = &sheet.charges[charge];
                let of = LedgerDue {
                    day: LIVE_DAY.to_owned(),
                    org: &sheet.teams[&owner.team],
                    team: &owner.team,
                    key: entry.key.as_deref(),
                    user: Some(&owner.user),
                    project: owner.project.as_deref(),
                    provider: provider(part),
                    origin: "user",
                    metered_only: false,
                    amount: charge.amount,
                    tokens: tokens_due(sheet, charge),
                };
                due.extend(of.figures(&format!("@{}/{}", entry.id, request + 1), part));
            }
        }
    }
    due
}

/// The same for the imported records, which state an amount and no usage.
fn due_past(world: &World) -> Vec<Figure> {
    let figures = world.past.iter().map(|past| {
        let of = LedgerDue {
            day: world.day_name(utc_day(past.at)),
            org: &world.sheet.teams[&past.team],
            team: &past.team,
            key: past.key.as_deref(),
            user: past.user.as_deref(),
            project: None,
            provider: past.provider.as_deref(),
            origin: &past.origin,
            metered_only: past.metered_only,
            amount: past.amount,
            tokens: [0; 4],
        };
        of.figures(&format!("@{}", past.id), 0)
    });
    figures.flatten().collect()
}

/// The rows of the ledger, column by column, the settlements of one request numbered in order.
fn ledger_figures(world: &World, rows: &[LedgerRow]) -> Vec<Figure> {
    let mut parts: BTreeMap<&str, usize> = BTreeMap::new();
    let figures = rows.iter().map(|row| {
        let part = parts.entry(&row.request).or_default();
        let of = LedgerDue {
            day: world.day_name(row.day),
            org: &row.org,
            team: &row.team,
            key: row.key.as_deref(),
            user: row.user.as_deref(),
            project: row.project.as_deref(),
            provider: row.provider.as_deref(),
            origin: &row.origin,
            metered_only: row.metered_only,
            amount: row.amount,
            tokens: row.tokens,
        };
        let figures = of.figures(&row.request, *part);
        *part += 1;
        figures
    });
    figures.flatten().collect()
}

/// One request in the log: its day, its status, what it cost, nothing where the log has no amount,
/// and what it used.
fn logged(
    request: &str,
    day: String,
    status: u64,
    cost: Option<Decimal>,
    tokens: [u64; 4],
) -> Vec<Figure> {
    let of =
        |column: &str, value: String| Figure::new("F16/request_logs", &[request], column, &value);
    let cost = cost.map(|cost| cost.to_string()).unwrap_or_default();
    let tokens = TOKEN_COLUMNS.iter().zip(tokens);
    [
        of("day", day),
        of("status", status.to_string()),
        of(COST, cost),
    ]
    .into_iter()
    .chain(tokens.map(|(column, tokens)| of(column, tokens.to_string())))
    .collect()
}

/// What the log has to say of the traffic of the sheet: all the attempts of a request together.
fn due_log(sheet: &Sheet, entries: &[Live]) -> Vec<Figure> {
    let mut due = Vec::new();
    for entry in entries {
        for (at, status) in entry.statuses.iter().enumerate() {
            let charges = entry.settled[at]
                .iter()
                .map(|charge| &sheet.charges[charge]);
            let mut tokens = [0; 4];
            for used in charges.map(|charge| tokens_due(sheet, charge)) {
                tokens
                    .iter_mut()
                    .zip(used)
                    .for_each(|(sum, add)| *sum += add);
            }
            let request = format!("@{}/{}", entry.id, at + 1);
            let (day, status) = (LIVE_DAY.to_owned(), u64::from(*status));
            due.extend(logged(&request, day, status, entry.log_cost[at], tokens));
        }
    }
    due
}

fn log_figures(world: &World, rows: &[LogRow]) -> Vec<Figure> {
    let figures = rows.iter().map(|row| {
        let status = u64::try_from(row.status.unwrap_or_default()).unwrap();
        let day = world.day_name(row.day);
        logged(&row.request, day, status, row.cost, row.tokens)
    });
    figures.flatten().collect()
}
type Sums = BTreeMap<String, Decimal>;

/// The sums of `amounts` by name.
fn summed(amounts: impl IntoIterator<Item = (String, Decimal)>) -> Sums {
    let mut sums = Sums::new();
    for (name, amount) in amounts {
        *sums.entry(name).or_default() += amount;
    }
    sums
}

/// The billed cost of every rollup row `named` takes, summed by the name it gives.
fn rolled(rollups: &[Figure], named: impl Fn(&Rolled<'_>) -> Option<String>) -> Sums {
    let costs = rollups.iter().filter(|figure| figure.column == COST);
    summed(costs.filter_map(|figure| {
        let [scope, id, period, start, _, resource, provider] = figure.row.as_slice() else {
            panic!("not a rollup row: {figure:?}");
        };
        let row = Rolled {
            scope,
            id,
            period,
            start,
            resource,
            provider,
        };
        Some((named(&row)?, figure.value.parse().unwrap()))
    }))
}

/// Where a rollup row stands.
struct Rolled<'a> {
    scope: &'a str,
    id: &'a str,
    period: &'a str,
    start: &'a str,
    resource: &'a str,
    provider: &'a str,
}

impl Rolled<'_> {
    fn is(&self, scope: &str, period: &str) -> bool {
        self.scope == scope && self.period == period
    }
}

/// The billed cost of a settlement: what the organization pays for nothing is left out.
fn billed(row: &LedgerRow) -> Decimal {
    if row.metered_only {
        Decimal::ZERO
    } else {
        row.amount
    }
}

/// What was billed, by the name `name` gives a settlement and its day.
fn billed_by_day(ledger: &[LedgerRow], name: impl Fn(&LedgerRow) -> Option<String>) -> Sums {
    let named = ledger.iter().filter_map(|row| Some((name(row)?, row)));
    summed(named.map(|(name, row)| (format!("{name} {}", row.day), billed(row))))
}

/// The same out of the daily rollups of `scope`.
fn rolled_by_day(rollups: &[Figure], scope: &str) -> Sums {
    rolled(rollups, |row| {
        let day = format!("{} {}", row.id, row.start);
        row.is(scope, "day").then_some(day)
    })
}

/// Relations 1 and 2: the organizations, their teams and the keys hold what the ledger does, but
/// for the calls without a key.
fn assert_scopes_hold_the_ledger(sheet: &Sheet, ledger: &[LedgerRow], rollups: &[Figure]) {
    let orgs = rolled_by_day(rollups, "org");
    let of_org = |row: &LedgerRow| Some(row.org.clone());
    assert_eq!(billed_by_day(ledger, of_org), orgs, "relation 1");
    let of_team = |row: &LedgerRow| Some(row.team.clone());
    let teams = rolled_by_day(rollups, "team");
    assert_eq!(billed_by_day(ledger, of_team), teams, "relation 1");
    let of_their_teams = rolled(rollups, |row| {
        let (org, _) = row.id.split_once(':')?;
        let day = format!("{org} {}", row.start);
        row.is("org_team", "day").then_some(day)
    });
    assert_eq!(of_their_teams, orgs, "relation 1");

    let keys = rolled_by_day(rollups, "key");
    let of_key = |row: &LedgerRow| row.key.clone();
    assert_eq!(billed_by_day(ledger, of_key), keys, "relation 2");
    let all: Decimal = ledger.iter().map(billed).sum();
    let keyless = sheet.history.iter().filter(|past| past.key.is_none());
    let keyless: Decimal = keyless.map(|past| past.amount).sum();
    let keyed: Decimal = keys.values().sum();
    assert_eq!(all - keyed, keyless, "relation 2");
}

/// Every kind of scope the rollups count in.
const SCOPES: [&str; 8] = [
    "org",
    "team",
    "org_team",
    "key",
    "project",
    "membership",
    "end_user",
    "tag",
];

/// Relation 3: the days of a month make up the month, and those of a week the week.
fn assert_days_make_up_longer_spans(sheet: &Sheet, rollups: &[Figure]) {
    for scope in SCOPES {
        let by_month = |period: &str| {
            rolled(rollups, |row| {
                let month = format!("{} {}", row.id, &row.start[..7]);
                row.is(scope, period).then_some(month)
            })
        };
        assert_eq!(by_month("day"), by_month("month"), "relation 3, {scope}");
    }
    let monday = jiff::civil::date(2026, 3, 30);
    let sunday = jiff::civil::date(2026, 4, 5);
    let week = rolled(rollups, |row| {
        let inside = in_window(row.start.parse().unwrap(), monday, sunday);
        (row.is("org", "day") && inside).then(|| "week".to_owned())
    });
    assert_eq!(week["week"], sheet.totals.week_of_30_march, "relation 3");
}

/// Relation 4: it is the same money by resource and by provider.
fn assert_groupings_agree(ledger: &[LedgerRow], rollups: &[Figure]) {
    let of =
        |name: fn(&LedgerRow) -> String| summed(ledger.iter().map(|row| (name(row), billed(row))));
    let by = |name: fn(&Rolled<'_>) -> String| {
        rolled(rollups, |row| row.is("team", "day").then(|| name(row)))
    };
    let resources = by(|row| row.resource.to_owned());
    let providers = by(|row| row.provider.to_owned());
    assert_eq!(of(|row| row.resource.1.clone()), resources, "relation 4");
    let of_providers = of(|row| row.provider.clone().unwrap_or_default());
    assert_eq!(of_providers, providers, "relation 4");
    let total = |sums: &Sums| sums.values().sum::<Decimal>();
    assert_eq!(total(&resources), total(&providers), "relation 4");
}

/// Relation 9: a team spent what its `members` did, and what was spent by nobody or by a member
/// who has left, settlement by settlement.
fn assert_members_make_up_teams(
    world: &World,
    ledger: &[LedgerRow],
    rollups: &[Figure],
    members: &BTreeSet<String>,
) {
    let of_members = rolled(rollups, |row| {
        let (team, _) = row.id.split_once('/')?;
        (row.is("membership", "day") && members.contains(row.id)).then(|| team.to_owned())
    });
    let is_of_member = |row: &&LedgerRow| {
        let membership = row.membership.as_ref();
        membership.is_some_and(|membership| members.contains(membership))
    };
    let others: Vec<&LedgerRow> = ledger.iter().filter(|row| !is_of_member(row)).collect();
    let of_others = summed(others.iter().map(|row| (row.team.clone(), billed(row))));
    let teams = rolled(rollups, |row| {
        row.is("team", "day").then(|| row.id.to_owned())
    });
    for (team, total) in &teams {
        let part = |sums: &Sums| sums.get(team).copied().unwrap_or_default();
        let parts = part(&of_members) + part(&of_others);
        assert_eq!(parts, *total, "relation 9, {team}");
    }
    let of_others: BTreeSet<&str> = others.iter().map(|row| row.request.as_str()).collect();
    let due = without_member(world, members);
    assert_eq!(
        of_others,
        due.iter().map(String::as_str).collect(),
        "relation 9"
    );
}

/// The requests of the sheet that no one of `members` made.
fn without_member(world: &World, members: &BTreeSet<String>) -> BTreeSet<String> {
    let gone = |team: &str, user: &str| !members.contains(&format!("{team}/{user}"));
    let past = world.past.iter().filter(|past| {
        let user = past.user.as_ref();
        user.is_none_or(|user| gone(&past.team, user))
    });
    let mut due: BTreeSet<String> = past.map(|past| format!("@{}", past.id)).collect();
    for entry in &world.live {
        let Some(owner) = entry.key.as_ref().map(|key| &world.sheet.keys[key]) else {
            continue;
        };
        if gone(&owner.team, &owner.user) {
            let settled = entry.settled.iter().enumerate();
            let settled = settled.filter(|(_, charges)| !charges.is_empty());
            due.extend(settled.map(|(at, _)| format!("@{}/{}", entry.id, at + 1)));
        }
    }
    due
}

/// Relation 10: an account has settled what its scope was billed in its month, and only the call
/// nobody knows the outcome of still holds a reservation.
fn assert_accounts(world: &World, ledger: &[LedgerRow], accounts: &[Figure]) {
    let sheet = &world.sheet;
    let mut reserved = Sums::new();
    for account in accounts {
        let [_, scope, period, start] = account.row.as_slice() else {
            panic!("not an account: {account:?}");
        };
        assert_eq!(period, "month", "{account:?}");
        let value: Decimal = account.value.parse().unwrap();
        match account.column.as_str() {
            "settled" => {
                let of_scope = ledger.iter().filter(|row| {
                    let month = row.day.first_of_month().to_string();
                    let of = [Some(&row.org), Some(&row.team), row.key.as_ref()];
                    of.contains(&Some(scope)) && month == *start
                });
                let due: Decimal = of_scope.map(billed).sum();
                assert_eq!(value, due, "relation 10, {account:?}");
            }
            "reserved" => *reserved.entry(scope.clone()).or_default() += value,
            "adjustments" => {
                let due = sheet.adjusted.get(scope).copied().unwrap_or_default();
                assert_eq!(value, due, "{account:?}");
            }
            column => panic!("nobody works out {column}"),
        }
    }
    // A key that was refused at once has a budget and no account.
    let limited = sheet.keys.iter().filter(|(name, key)| {
        let budget = key
            .limit_policy
            .as_ref()
            .and_then(|policy| policy.get("budget"));
        budget.is_some() && ledger.iter().any(|row| row.key.as_ref() == Some(name))
    });
    let limited = limited.map(|(name, _)| name);
    let scopes = sheet.budgets.keys().chain(limited);
    let mut due: Sums = scopes.map(|name| (name.clone(), Decimal::ZERO)).collect();
    for entry in &world.live {
        let (Some(held), Some(key)) = (&entry.held, &entry.key) else {
            continue;
        };
        let team = &sheet.keys[key].team;
        for scope in [team, &sheet.teams[team]] {
            *due.get_mut(scope).unwrap() += sheet.charges[held].amount;
        }
    }
    assert_eq!(reserved, due, "relation 10");
}
/// What the ledger, its rollups, the accounts and the log hold, against the sheet and against each
/// other. What is off in the log goes into `findings`; the ledger has to be right.
async fn read_store(world: &World, names: &Names, findings: &mut Findings) {
    let mut conn = PgConnection::connect(&world.fx.db.url()).await.unwrap();
    let ledger = ledger(&mut conn, names).await;
    let mut due = due_live(&world.sheet, &world.live);
    due.extend(due_past(world));
    assert_eq!(differences(&due, &ledger_figures(world, &ledger)), []);

    let rollups = rollups(&mut conn, names).await;
    assert_eq!(differences(&rolled_up(&ledger), &rollups), []);
    assert_scopes_hold_the_ledger(&world.sheet, &ledger, &rollups);
    assert_days_make_up_longer_spans(&world.sheet, &rollups);
    assert_groupings_agree(&ledger, &rollups);
    let members = sqlx::query_scalar!("SELECT id FROM memberships")
        .fetch_all(&mut conn)
        .await
        .unwrap();
    let members = members.iter().map(|id| names.symbolic(&id.to_string()));
    assert_members_make_up_teams(world, &ledger, &rollups, &members.collect());
    assert_accounts(world, &ledger, &budgets(&mut conn, names).await);

    let log = log_rows(&mut conn, names).await;
    assert_log_costs_what_was_settled(&ledger, &log);
    let due = due_log(&world.sheet, &world.live);
    findings.insert(
        "F16".to_owned(),
        Some(differences(&due, &log_figures(world, &log))),
    );
    read_log_rollups(world, &mut conn, names, &log, findings).await;
}

/// A request costs in the log what all its settlements together do in the ledger, and it took no
/// less time than its answer did.
fn assert_log_costs_what_was_settled(ledger: &[LedgerRow], log: &[LogRow]) {
    let settled = summed(ledger.iter().map(|row| (row.request.clone(), row.amount)));
    for row in log {
        let settled = settled.get(&row.request).copied();
        let due = settled.unwrap_or_default();
        assert_eq!(row.cost.unwrap_or_default(), due, "{}", row.request);
    }
    let slow = log.iter().find(|row| row.request == "@L01/1").unwrap();
    assert!(slow.duration_ms >= SLOW_ANSWER_MS, "{slow:?}");
}

/// The stand-in takes this long to answer L01.
const SLOW_ANSWER_MS: i32 = 300;

/// The summaries of the log against its rows, once they are written.
async fn read_log_rollups(
    world: &World,
    conn: &mut PgConnection,
    names: &Names,
    log: &[LogRow],
    findings: &mut Findings,
) {
    let mut due = log_rolled_up(log);
    let decisions = world.sheet.decisions.iter();
    let today = utc_day(jiff::Timestamp::now()).to_string();
    due.extend(decisions.map(|(team, guardrail, decision, count)| {
        let at = [today.as_str(), team, guardrail, decision];
        Figure::new("F15/guardrail_rollups", &at, "count", &count.to_string())
    }));
    let until = Instant::now() + LOGGED;
    let found = loop {
        let found = log_rollups(conn, names).await;
        let requests = found.iter().filter(|figure| figure.column == "requests");
        let requests: Decimal = requests
            .map(|of| Decimal::from_str(&of.value).unwrap())
            .sum();
        if requests == Decimal::from(log.len()) || Instant::now() > until {
            break found;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    let by_day_name = |mut figure: Figure| {
        figure.row[0] = world.day_name(figure.row[0].parse().unwrap());
        figure
    };
    let due: Vec<Figure> = due.into_iter().map(by_day_name).collect();
    let found: Vec<Figure> = found.into_iter().map(by_day_name).collect();
    for name in ["F09", "F11", "F15"] {
        let of = |figures: &[Figure]| -> Vec<Figure> {
            let of = figures
                .iter()
                .filter(|figure| figure.place.starts_with(name));
            of.cloned().collect()
        };
        let differences = differences(&of(&due), &of(&found));
        findings.insert(name.to_owned(), Some(differences));
    }
}
/// One answer of the management API that is read and compared.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Read {
    figure: String,
    caller: String,
    /// What it reads, which tells it from the other reads of the figure.
    what: String,
    path: String,
    /// What is posted; nothing where the answer is only fetched.
    #[serde(default)]
    body: Option<Value>,
    /// Where in the answer the rows are; [`FILE`] when what is posted makes a file of them.
    #[serde(default = "items")]
    rows: String,
    /// The fields that tell a row from the others.
    key: Vec<String>,
    /// The fields that are compared; `/` leads into an object.
    columns: Vec<String>,
    #[serde(default = "answered")]
    status: u16,
}

fn items() -> String {
    "/items".to_owned()
}

fn answered() -> u16 {
    200
}

/// What has to come of the reads: by place, by the parts of a row, the values of its columns.
type Expected = BTreeMap<String, BTreeMap<String, Vec<String>>>;

/// What stands between the parts of a row in the fixture.
const PARTS: &str = " | ";

impl Read {
    fn place(&self) -> String {
        let caller = self.caller.trim_start_matches('@');
        format!("{}/api/{caller}/{}", self.figure, self.what)
    }

    fn figures(&self, world: &World, names: &Names, row: &Value) -> Vec<Figure> {
        let read = |field: &String| world.shown(names, row, field);
        let at: Vec<String> = self.key.iter().map(read).collect();
        let at: Vec<&str> = at.iter().map(String::as_str).collect();
        let place = self.place();
        let cells = self.columns.iter();
        cells
            .map(|column| Figure::new(&place, &at, column, &read(column)))
            .collect()
    }
}

impl World {
    /// The proof, with the days of this run in it.
    fn proof(&self) -> Proof {
        let proof = fixture_json("proof.json").to_string();
        serde_json::from_str(&dated(&proof, self.since)).unwrap()
    }

    /// What has to come of `place`: the values of `columns` in every row the fixture has for it.
    /// Rows that nothing tells apart stand behind each other under their one key.
    fn due(&self, place: &str, key: &[String], columns: &[String]) -> Vec<Figure> {
        let rows = self.sheet.expected.get(place).into_iter().flatten();
        let figures = rows.flat_map(|(row, values)| {
            let whole = !values.is_empty() && values.len().is_multiple_of(columns.len());
            assert!(whole, "{place} {row}");
            let row = dated(row, self.since);
            let row: Vec<&str> = match (key, row.as_str()) {
                ([], "") => Vec::new(),
                (_, row) => row.split(PARTS).collect(),
            };
            let cells = columns.iter().cycle().zip(values);
            let cells = cells
                .map(|(column, value)| Figure::new(place, &row, column, &self.worked_out(value)));
            cells.collect::<Vec<_>>()
        });
        figures.collect()
    }

    /// An expected value; `{this_month:<team>}` is what the team has spent since the first of the
    /// month, which depends on the day of the run, and behind a `$` as a page writes it.
    fn worked_out(&self, value: &str) -> String {
        if let Some(amount) = value.strip_prefix("${") {
            let amount: Decimal = self.worked_out(&format!("{{{amount}")).parse().unwrap();
            let cents = RoundingStrategy::MidpointAwayFromZero;
            return format!("${:.2}", amount.round_dp_with_strategy(2, cents));
        }
        let month = value.strip_prefix("{this_month:");
        let Some(team) = month.and_then(|rest| rest.strip_suffix('}')) else {
            return dated(value, self.since);
        };
        let (from, to) = Span::Month.days(noon(self.since));
        let past = self
            .past
            .iter()
            .filter(|past| past.team == team && in_window(utc_day(past.at), from, to));
        let past: Decimal = past.map(Past::billed).sum();
        (past + self.sheet.totals.live[team].cost).to_string()
    }

    /// A field of an answer as the fixtures write it.
    fn shown(&self, names: &Names, row: &Value, field: &str) -> String {
        let text = match row.pointer(&format!("/{field}")) {
            // Nothing leads into an object that is not there.
            None => {
                let outer = field.split('/').next().unwrap();
                assert!(
                    row[outer].is_null() && row.get(outer).is_some(),
                    "no {field} in {row}"
                );
                return String::new();
            }
            Some(Value::Null) => return String::new(),
            Some(Value::String(text)) => names.symbolic(text),
            Some(other) => other.to_string(),
        };
        match text.parse::<Date>() {
            Ok(day) => self.day_name(day),
            Err(_) => text,
        }
    }

    /// `text` with ids in the place of names, and the days of the run in the place of
    /// `{live_day}` and the day after it.
    fn addressed(&self, names: &Names, text: &str) -> String {
        let next = self.since.tomorrow().unwrap();
        let text = text.replace(LIVE_DAY, &self.since.to_string());
        let text = text.replace("{live_day+1}", &next.to_string());
        // The longest first: a name can begin with another one.
        let mut names: Vec<(&String, &Ulid)> = names.0.iter().collect();
        names.sort_by_key(|(name, _)| std::cmp::Reverse(name.len()));
        names.into_iter().fold(text, |text, (name, id)| {
            text.replace(name.as_str(), &id.to_string())
        })
    }

    /// The same for every text in `body`.
    fn addressed_body(&self, names: &Names, body: &Value) -> Value {
        match body {
            Value::String(text) => Value::String(self.addressed(names, text)),
            Value::Array(items) => {
                let items = items.iter().map(|item| self.addressed_body(names, item));
                Value::Array(items.collect())
            }
            Value::Object(fields) => {
                let field = |(name, value): (&String, &Value)| {
                    (name.clone(), self.addressed_body(names, value))
                };
                Value::Object(fields.iter().map(field).collect())
            }
            Value::Null | Value::Bool(_) | Value::Number(_) => body.clone(),
        }
    }

    /// The bytes behind `path`. Asked for in HTTP/1.0, they come in one piece.
    async fn download(&self, reader: &str, path: &str) -> Vec<u8> {
        let cookie = &self.readers[reader].cookie;
        let ask = format!("GET {path} HTTP/1.0\r\nHost: 127.0.0.1\r\nCookie: {cookie}\r\n\r\n");
        let to = ("127.0.0.1", self.server.port());
        let mut stream = TcpStream::connect(to).await.unwrap();
        stream.write_all(ask.as_bytes()).await.unwrap();
        let mut answer = Vec::new();
        stream.read_to_end(&mut answer).await.unwrap();
        let end = answer
            .windows(4)
            .position(|bytes| bytes == b"\r\n\r\n")
            .unwrap();
        let body = answer.split_off(end + 4);
        let head = String::from_utf8(answer).unwrap();
        assert!(head.contains(" 200 "), "{path}: {head}");
        body
    }
}

/// The rows of a read that are lines of an exported file.
const FILE: &str = "file";

/// The rows `answer` has at `at`, one or a list of them.
fn rows_at<'a>(answer: &'a Value, at: &str) -> Option<&'a [Value]> {
    Some(match answer.pointer(at)? {
        Value::Array(rows) => rows.as_slice(),
        row => std::slice::from_ref(row),
    })
}

/// All the rows of `read`, page after page of `limit` rows.
async fn read_figures(
    world: &World,
    names: &Names,
    read: &Read,
    limit: Option<u32>,
) -> Vec<Figure> {
    let place = read.place();
    let whole = world.addressed(names, &read.path);
    let more = |name: &str, value: String| {
        let first = if whole.contains('?') { '&' } else { '?' };
        format!("{first}{name}={value}")
    };
    let limit = limit.map(|limit| more("limit", limit.to_string()));
    let whole = whole.clone() + &limit.unwrap_or_default();
    let mut path = whole.clone();
    let mut found = Vec::new();
    loop {
        let (method, body) = match &read.body {
            Some(body) => ("POST", world.addressed_body(names, body)),
            None => ("GET", Value::Null),
        };
        let (status, answer) = world.call(&read.caller, method, &path, None, &body).await;
        if status != read.status {
            return vec![Figure::new(&place, &[], "status", &status.to_string())];
        }
        let answer: Value = serde_json::from_str(&answer).unwrap();
        let rows = rows_at(&answer, &read.rows);
        if status != 200 {
            assert!(rows.is_none_or(<[Value]>::is_empty), "{place}: {answer}");
            return Vec::new();
        }
        let Some(rows) = rows else {
            panic!("{place}: no {} in {answer}", read.rows);
        };
        found.extend(rows.iter().flat_map(|row| read.figures(world, names, row)));
        match answer["next_cursor"].as_str() {
            Some(next) => path = whole.clone() + &more("cursor", next.to_owned()),
            None => return found,
        }
    }
}

/// Has the file of `read` made, waits for it and reads its lines.
async fn exported(world: &World, names: &Names, read: &Read) -> Vec<Figure> {
    let body = world.addressed_body(names, read.body.as_ref().unwrap());
    let made = world
        .call(&read.caller, "POST", &read.path, None, &body)
        .await;
    let (201, made) = made else {
        panic!("{}: {made:?}", read.place());
    };
    let made: Value = serde_json::from_str(&made).unwrap();
    let path = format!("{}/{}", read.path, made["id"].as_str().unwrap());
    let until = Instant::now() + STARTUP;
    loop {
        let (_, state) = world
            .call(&read.caller, "GET", &path, None, &Value::Null)
            .await;
        let state: Value = serde_json::from_str(&state).unwrap();
        if state["state"] == "succeeded" {
            break;
        }
        assert!(Instant::now() < until, "the file is not ready: {state}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let file = world
        .download(&read.caller, &format!("{path}/download"))
        .await;
    let mut text = String::new();
    MultiGzDecoder::new(file.as_slice())
        .read_to_string(&mut text)
        .unwrap();
    let mut lines = text.lines().map(|line| line.split(','));
    let head: Vec<&str> = lines.next().unwrap().collect();
    let rows = lines.map(|line| {
        let row = head
            .iter()
            .zip(line)
            .map(|(name, value)| ((*name).to_owned(), json!(value)));
        read.figures(world, names, &Value::Object(row.collect()))
    });
    rows.flatten().collect()
}

/// Reads everything the fixture lists and adds what is off to `findings`.
async fn read_api(world: &World, names: &Names, findings: &mut Findings) {
    for read in &world.sheet.reads {
        let due = world.due(&read.place(), &read.key, &read.columns);
        let found = match read.rows.as_str() {
            FILE => exported(world, names, read).await,
            _ => read_figures(world, names, read, None).await,
        };
        let off = findings
            .entry(read.figure.clone())
            .or_insert_with(|| Some(Vec::new()));
        off.get_or_insert_default()
            .extend(differences(&due, &found));
        if read.what == "bulk" {
            // Few or many rows to a page: none comes twice and none is left out.
            for limit in [50, 200] {
                let paged = read_figures(world, names, read, Some(limit)).await;
                assert_eq!(differences(&found, &paged), [], "{limit} to a page");
            }
        }
    }
}
/// One place where the console shows figures. The browser is told how to get there, and what it
/// reads there is held against what the place has to show.
#[derive(Debug, Clone, Deserialize)]
struct View {
    figure: String,
    caller: String,
    /// What it shows, which tells it from the other places of the figure.
    what: String,
    /// The columns that tell a row from the others, as the page heads them.
    key: Vec<String>,
    /// The columns that are compared.
    columns: Vec<String>,
    /// Those that are not, and why.
    #[serde(default)]
    left_out: BTreeMap<String, String>,
    /// The page, its section and what is chosen there: `View` in `console/e2e/figures.spec.ts`.
    #[serde(flatten)]
    way: serde_json::Map<String, Value>,
}

/// One value as a page has it.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Cell {
    row: Vec<String>,
    column: String,
    value: String,
}

/// One reply that is changed on its way to a page, which has to show the change.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Tampering {
    place: String,
    /// What the place reads, and the values that tell which of its rows is changed.
    route: String,
    of: BTreeMap<String, String>,
    /// Where the place shows the amount of that row; the columns in the order of their names.
    row: Vec<String>,
    columns: Vec<String>,
    changes: Vec<Tamper>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Tamper {
    change: String,
    /// What the row costs after a change of its amount.
    cost: Option<String>,
    /// What the place has to say then.
    shows: String,
}

/// What the browser has read, as `Reading` in `console/e2e/figures.spec.ts`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Reading {
    places: BTreeMap<String, Vec<Cell>>,
    tampered: BTreeMap<String, Vec<Cell>>,
    routes: BTreeMap<String, Vec<String>>,
}

impl View {
    /// What is wrong with the lists of columns once `cells` were read: a column the page has and
    /// neither list names, or one that is left out and not there.
    fn unaccounted(&self, cells: &[Cell]) -> Vec<String> {
        let place = self.place();
        let read: BTreeSet<&String> = cells.iter().map(|cell| &cell.column).collect();
        let named = |column: &String| {
            [&self.key, &self.columns]
                .iter()
                .any(|list| list.contains(column))
                || self.left_out.contains_key(column)
        };
        let shown = read.iter().filter(|column| !named(column));
        let shown = shown.map(|column| format!("{place} shows {column}"));
        let gone = self.left_out.keys().filter(|column| !read.contains(column));
        let gone = gone.map(|column| format!("{place} has no {column}"));
        shown.chain(gone).collect()
    }

    fn place(&self) -> String {
        let caller = self.caller.trim_start_matches('@');
        format!("{}/page/{caller}/{}", self.figure, self.what)
    }

    /// What the browser gets of it.
    fn directions(&self, world: &World, names: &Names) -> Value {
        let mut way = self.way.clone();
        way.insert("place".to_owned(), json!(self.place()));
        way.insert(
            "caller".to_owned(),
            json!(self.caller.trim_start_matches('@')),
        );
        way.insert("key".to_owned(), json!(self.key));
        world.addressed_body(names, &Value::Object(way))
    }
}

impl World {
    /// A text of a page as the fixtures write it.
    fn read_off(&self, names: &Names, column: &str, text: &str) -> String {
        let unknown = format!("{}…", self.unknown_key.split_at(11).0);
        let text = names.symbolic(text).replace(&unknown, "{unknown key}");
        // How long ago it was changes with every run.
        if column == "Last used" && (text == "now" || text.ends_with(" ago")) {
            return "{used}".to_owned();
        }
        match text.parse::<Date>() {
            Ok(day) => self.day_name(day),
            Err(_) => text,
        }
    }
}

/// Has a browser read every place the fixture lists; what it has read stays in `dir`.
async fn read_browser(world: &World, names: &Names, dir: &Path) -> Reading {
    build_console();
    let out = dir.join("pages.json");
    let views = world.sheet.views.iter();
    let views: Vec<Value> = views.map(|view| view.directions(world, names)).collect();
    let mut seed = world.seed.clone();
    let tampers = tampers(world, names).await;
    let now = after_the_traffic(world).await;
    seed["figures"] = json!({"out": out, "now": now, "views": views, "tampers": tampers});
    let seed = seed.to_string();
    let run = move || run_playwright("figures.spec.ts", &[("LITELLM_CONSOLE_SEED", &seed)]);
    let report = tokio::task::spawn_blocking(run).await.unwrap().unwrap();
    assert_eq!(
        (report.failed, report.skipped),
        (0, 0),
        "{:#?}",
        report.failures
    );
    serde_json::from_slice(&std::fs::read(&out).unwrap()).unwrap()
}

/// A second after the last of the live traffic, which is the present of the pages.
async fn after_the_traffic(world: &World) -> String {
    let mut conn = PgConnection::connect(&world.fx.db.url()).await.unwrap();
    let after = sqlx::query_scalar!(
        r#"SELECT to_char((max(ended_at) + interval '1 second') AT TIME ZONE 'UTC',
                  'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"') AS "after!"
             FROM request_logs"#
    );
    after.fetch_one(&mut conn).await.unwrap()
}

/// The changes of the reply as the browser takes them.
async fn tampers(world: &World, names: &Names) -> Vec<Value> {
    let tampering = &world.sheet.tampering;
    let view = world.view(&tampering.place);
    let route = world.addressed(names, &tampering.route);
    let (_, reply) = world
        .call(&view.caller, "GET", &route, None, &Value::Null)
        .await;
    let reply: Value = serde_json::from_str(&reply).unwrap();
    let is_it = |row: &Value| {
        tampering
            .of
            .iter()
            .all(|(field, value)| row[field] == **value)
    };
    let row = reply["items"]
        .as_array()
        .unwrap()
        .iter()
        .position(is_it)
        .unwrap();
    let changes = tampering.changes.iter().map(|tamper| {
        let (place, change, cost) = (&tampering.place, &tamper.change, &tamper.cost);
        json!({"place": place, "route": route, "row": row, "change": change, "cost": cost})
    });
    changes.collect()
}

impl World {
    fn view(&self, place: &str) -> &View {
        self.sheet
            .views
            .iter()
            .find(|view| view.place() == place)
            .unwrap()
    }

    /// What `cells` say of the columns that are compared in `view`.
    fn figures_in(&self, names: &Names, view: &View, cells: &[Cell]) -> Vec<Figure> {
        let cells = cells
            .iter()
            .filter(|cell| view.columns.contains(&cell.column));
        let figures = cells.map(|cell| {
            let row = cell.row.iter().map(|part| self.read_off(names, "", part));
            let row: Vec<String> = row.collect();
            let row: Vec<&str> = row.iter().map(String::as_str).collect();
            let value = self.read_off(names, &cell.column, &cell.value);
            Figure::new(&view.place(), &row, &cell.column, &value)
        });
        figures.collect()
    }
}

/// Reads the pages and adds what is off to `findings`; gives back the columns nobody accounts for.
async fn read_pages(
    world: &World,
    names: &Names,
    dir: &Path,
    findings: &mut Findings,
) -> Vec<String> {
    let read = read_browser(world, names, dir).await;
    let mut unaccounted = Vec::new();
    for view in &world.sheet.views {
        let place = view.place();
        let due = world.due(&place, &view.key, &view.columns);
        let cells = &read.places[&place];
        unaccounted.extend(view.unaccounted(cells));
        let found = world.figures_in(names, view, cells);
        let off = findings
            .entry(view.figure.clone())
            .or_insert_with(|| Some(Vec::new()));
        off.get_or_insert_default()
            .extend(differences(&due, &found));
    }
    let log = read_log(world, names).await;
    assert_times(world, names, &log, &read.places);
    let off = left_behind(world, &log);
    findings
        .entry("F16".to_owned())
        .or_default()
        .get_or_insert_default()
        .extend(off);
    assert_tampered(world, names, &read.tampered);
    assert_routes(dir, &read.routes);
    unaccounted
}

/// The requests in the log that nobody sent but the pages that were opened, by what they were answered
/// with. The chat of a member asks the gateway for its models, which is a request like any other.
fn left_behind(world: &World, log: &Times) -> Vec<Difference> {
    let place = "F16/page/admin/opening every page";
    let [status, column] = ["HTTP status", "Requests left in the log"].map(str::to_owned);
    let mut unsent: BTreeMap<String, u32> = BTreeMap::new();
    for (_, logged) in log.iter().filter(|(request, _)| !request.contains('@')) {
        *unsent.entry(logged.status.to_string()).or_default() += 1;
    }
    let found = unsent
        .iter()
        .map(|(status, count)| Figure::new(place, &[status], &column, &count.to_string()));
    let found: Vec<Figure> = found.collect();
    differences(&world.due(place, &[status], &[column]), &found)
}

/// Every change of the reply is seen on the page, and nothing else is.
fn assert_tampered(world: &World, names: &Names, read: &BTreeMap<String, Vec<Cell>>) {
    let tampering = &world.sheet.tampering;
    let view = world.view(&tampering.place);
    let due = world.due(&tampering.place, &view.key, &view.columns);
    for tamper in &tampering.changes {
        let found = world.figures_in(names, view, &read[&tamper.change]);
        let changed = tampering.columns.iter().map(|column| {
            let mut row = due.iter().filter(|figure| figure.row == tampering.row);
            let expected = row.find(|figure| figure.column == *column).unwrap().clone();
            Difference::Changed {
                expected,
                actual: tamper.shows.clone(),
            }
        });
        let changed: Vec<Difference> = changed.collect();
        assert_eq!(differences(&due, &found), changed, "{}", tamper.change);
    }
}

/// No page asks for what neither `pages.json` nor the proof lists. What a page asks for and only
/// another one declares is written down beside the findings.
fn assert_routes(dir: &Path, asked: &BTreeMap<String, Vec<String>>) {
    let (_, pages) = declared();
    assert!(
        asked.keys().eq(pages.keys()),
        "every page is opened: {asked:?}"
    );
    let proof = proof();
    let known = proof.routes.keys().chain(proof.undeclared.keys());
    let known: Vec<String> = known.cloned().collect();
    let (nowhere, elsewhere) = strays(&known, &pages, asked);
    let elsewhere = serde_json::to_string_pretty(&elsewhere).unwrap();
    std::fs::write(dir.join("routes.json"), elsewhere).unwrap();
    assert_eq!(nowhere, BTreeMap::new(), "nobody declares these");
}

/// Lists of routes, of paths or of pages, by a name.
type Lists = BTreeMap<String, Vec<String>>;

/// The paths that are none of the `known` routes, each with the pages that asked for it, and those that
/// a page asked for and another one declares.
fn strays(known: &[String], pages: &Lists, asked: &Lists) -> (Lists, Lists) {
    let (mut nowhere, mut elsewhere) = (Lists::new(), Lists::new());
    for (page, paths) in asked {
        for path in paths {
            let among = |routes: &[String]| routes.iter().any(|route| fits(route, path));
            let list = match (among(known), among(&pages[page])) {
                (true, true) => continue,
                (true, false) => &mut elsewhere,
                (false, true | false) => &mut nowhere,
            };
            list.entry(path.clone()).or_default().push(page.clone());
        }
    }
    (nowhere, elsewhere)
}

/// Whether `path` is one of `route`, whose parts in braces stand for ids.
fn fits(route: &str, path: &str) -> bool {
    let (route, path): (Vec<&str>, Vec<&str>) =
        (route.split('/').collect(), path.split('/').collect());
    let fit = |(part, of): (&&str, &&str)| match part.starts_with('{') {
        true => Ulid::from_string(of).is_ok(),
        false => part == of,
    };
    route.len() == path.len() && route.iter().zip(&path).all(fit)
}

/// When a request came, how many milliseconds it took and what it was answered with.
struct Logged {
    clock: String,
    millis: i64,
    status: i64,
}

/// Every request of the day, as the log has it.
type Times = BTreeMap<String, Logged>;

async fn read_log(world: &World, names: &Names) -> Times {
    let day = "from={live_day}T00:00:00Z&to={live_day+1}T00:00:00Z";
    let path = world.addressed(names, &format!("/admin/v1/request-logs?{day}&limit=100"));
    let (_, log) = world.call("@admin", "GET", &path, None, &Value::Null).await;
    let log: Value = serde_json::from_str(&log).unwrap();
    let rows = log["items"].as_array().unwrap().iter().map(|row| {
        let started: jiff::Timestamp = row["started_at"].as_str().unwrap().parse().unwrap();
        let clock = started
            .to_zoned(TimeZone::UTC)
            .strftime("%H:%M:%S")
            .to_string();
        let request = names.symbolic(row["request_id"].as_str().unwrap());
        let logged = Logged {
            clock,
            millis: row["duration_ms"].as_i64().unwrap(),
            status: row["http_status"].as_i64().unwrap(),
        };
        (request, logged)
    });
    rows.collect()
}

/// The pages of the log say of each request what `log` has.
fn assert_times(world: &World, names: &Names, log: &Times, read: &BTreeMap<String, Vec<Cell>>) {
    let mut told = 0;
    let views = world.sheet.views.iter().filter(|view| view.figure == "F16");
    let cells = views.flat_map(|view| read[&view.place()].iter().map(move |cell| (view, cell)));
    for (view, cell) in cells {
        // A request that was opened is named by none of its lines.
        let opened = view.way.get("row").and_then(Value::as_str);
        let request = cell.row.first().map(String::as_str).or(opened);
        let request = request.map(|request| names.symbolic(request).replace("req_@", "@"));
        let Some(Logged { clock, millis, .. }) = request.and_then(|request| log.get(&request))
        else {
            continue;
        };
        match cell.column.as_str() {
            "Time" => assert_eq!(cell.value, *clock, "{cell:?}"),
            "Took" => assert!(says(&cell.value, *millis), "{cell:?} of {millis}"),
            "Duration ms" => assert_eq!(cell.value, millis.to_string(), "{cell:?}"),
            _ => continue,
        }
        told += 1;
    }
    // The time and the duration of every request, once more those of the member, the ten last, the
    // six that were opened, and what is folded away in one of them.
    let sent = log.keys().filter(|request| request.contains('@')).count();
    assert_eq!(told, 2 * (sent + 24) + 10 + 6 + 1);
}

/// Whether `text` is `millis` as a page writes it: whole up to a second, then to a tenth of one.
fn says(text: &str, millis: i64) -> bool {
    match text.split_once(' ') {
        Some((whole, "ms")) => whole == millis.to_string(),
        Some((seconds, "sec")) => {
            let seconds: Decimal = seconds.parse().unwrap();
            let apart = seconds * Decimal::from(1000) - Decimal::from(millis);
            millis >= 1000 && apart.abs() <= Decimal::from(50)
        }
        Some(_) | None => false,
    }
}
/// The stores behind the reports, on the database of the world.
async fn pools_of(world: &World) -> PgPools {
    PgPools::connect(&PoolsConfig {
        url: SecretValue::new(world.fx.db.url()),
        read_replica_url: None,
        sizes: test_pool_sizes(),
        acquire_timeout: Duration::from_secs(5),
        analytics_statement_timeout: Duration::from_secs(30),
        admission_statement_timeout: Duration::from_secs(30),
        application_name: "litellm-test-figures".to_owned(),
        close_timeout: Duration::from_secs(30),
    })
    .await
    .unwrap()
}

/// Records of a router and of a shadow evaluation (F19), written by the stores of the gateway:
/// a real router would need a model that judges. The turns are of a month without live traffic.
async fn write_reports(world: &World, names: &mut Names) {
    let pools = pools_of(world).await;
    let pool = world.fx.db.pool().await.unwrap();
    let (profile, router, evaluation) = (Ulid::new(), Ulid::new(), Ulid::new());
    names.0.insert("@router-profile".to_owned(), profile);
    names.0.insert("@router".to_owned(), router);
    names.0.insert("@evaluation".to_owned(), evaluation);
    sqlx::query!(
        "INSERT INTO router_profiles (id, owner_org, name, kind, config)
         VALUES ($1, NULL, 'fig-router', 'adaptive', $2)",
        to_uuid(profile),
        json!({"available_models": ["o3-mini", "claude-haiku-4-5"]}),
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query!(
        "INSERT INTO model_groups (id, owner_org, name, kind, router_profile_id)
         VALUES ($1, NULL, 'fig-router', 'smart_router', $2)",
        to_uuid(router),
        to_uuid(profile),
    )
    .execute(&pool)
    .await
    .unwrap();
    for turn in &world.sheet.routed {
        write_turn(&pools, &pool, names, turn).await;
    }
    write_evaluation(&pools, &pool, names, &world.sheet.judged).await;
    pool.close().await;
    pools.close().await.unwrap();
}

/// The router chose the model by what it had learnt.
fn decided_by(router: Ulid) -> RoutingDecision {
    RoutingDecision {
        router_group_id: ModelGroupId::new(router),
        router_type: RouterKind::Adaptive,
        profile_version: 1,
        cause: Cause::Bandit,
        tier: None,
        classifier_model: None,
        classifier_cost: None,
        savings_baseline_model: None,
        savings_baseline_deployment_id: None,
        classifier_failure: None,
    }
}

async fn write_turn(pools: &PgPools, pool: &sqlx::PgPool, names: &Names, turn: &Routed) {
    let event = EventId::new(Ulid::new());
    sqlx::query!(
        "INSERT INTO spend_events
           (event_at, event_id, operation_id, request_id, attempt_index, part_index, slot, role,
            origin, org_id, team_id, resource_kind, resource_id, charge_policy, status,
            catalog_version_id, overrides_revision, cost, price_missing, detail, cost_breakdown,
            routing_decision, baseline_cost, saved_spend)
         VALUES ($1::text::timestamptz, $2, gen_random_uuid(), gen_random_uuid(), 0, 0, 0,
                 'primary', 'user', $3, $4, 'model_group', $5, 'billable', 'settled',
                 gen_random_uuid(), 0, $6, false, '{}'::jsonb, '{}'::jsonb, $7, $8, $9)",
        turn.at.to_string(),
        to_uuid(event.ulid()),
        to_uuid(names.id("@org-a")),
        to_uuid(names.id("@a1")),
        to_uuid(names.id("@o3-mini")),
        turn.cost,
        serde_json::to_value(decided_by(names.id("@router"))).unwrap(),
        turn.baseline,
        turn.baseline - turn.cost,
    )
    .execute(pool)
    .await
    .unwrap();
    let turn = RollupTurn {
        event_id: event,
        event_at: turn.at,
        org: OrgId::new(names.id("@org-a")),
        key: Some(ApiKeyId::new(names.id("@k1"))),
        user: Some(UserId::new(names.id("@member"))),
        session: Some("fig-session".to_owned()),
        served_group: ModelGroupId::new(names.id("@o3-mini")),
        cache: cache_facts(true, 0, 0, 0, 0),
        total_tokens: turn.tokens,
        cost: turn.cost,
    };
    let written = PgSmartRollupStore::new(pools).apply_turn(&turn).await;
    assert_eq!(written.unwrap(), TurnOutcome::Applied);
}

async fn write_evaluation(pools: &PgPools, pool: &sqlx::PgPool, names: &Names, judged: &[Judged]) {
    let leg = names.id("@evaluation");
    sqlx::query!(
        "INSERT INTO shadow_eval_jobs
           (id, group_id, target_type, target_id, router_group_ids, direction, judge_model,
            shadow_percentage, max_turns, max_budget, ends_at)
         VALUES ($1, $1, 'team', $2, ARRAY[$3]::uuid[], 'forward', 'o3-mini', 50, 100, 10,
                 now() + interval '1 day')",
        to_uuid(leg),
        to_uuid(names.id("@a1")),
        to_uuid(names.id("@router")),
    )
    .execute(pool)
    .await
    .unwrap();
    let repo = PgShadowEvalRunRepo::new(pools);
    for judged in judged {
        let attempt = NewAttempt {
            leg: ShadowEvalJobId::new(leg),
            request: Ulid::new(),
            router: ModelGroupId::new(names.id("@router")),
            outcome: match judged.outcome.as_str() {
                "real" => AttemptOutcome::Real,
                "shadow" => AttemptOutcome::Shadow,
                "tie" => AttemptOutcome::Tie,
                other => panic!("no outcome is called {other}"),
            },
            tier: None,
            real_model: Some("o3-mini".to_owned()),
            shadow_model: Some("claude-haiku-4-5".to_owned()),
            confidence: Some(1.0),
            judge_cost: judged.judge_cost,
            shadow_cost: judged.shadow_cost,
            real_cost: Some(judged.real_cost),
            real_classifier_cost: judged.real_classifier_cost,
            shadow_classifier_cost: judged.shadow_classifier_cost,
            real_cache_hit: false,
            error: None,
        };
        assert!(repo.record_attempt(&attempt).await.unwrap());
    }
}
/// The status of every request and how often each stand-in was asked, by entry.
fn answers(world: &World, sent: &[Sent]) -> BTreeMap<String, (Vec<u16>, Vec<usize>)> {
    let asked = |id: &str| {
        let stand_ins = world.upstreams.get(id).into_iter().flatten();
        stand_ins.map(Upstream::requests).collect()
    };
    sent.iter()
        .map(|sent| (sent.id.clone(), (sent.statuses.clone(), asked(&sent.id))))
        .collect()
}

fn answers_due(live: &[Live]) -> BTreeMap<String, (Vec<u16>, Vec<usize>)> {
    live.iter()
        .map(|entry| {
            let due = (entry.statuses.clone(), entry.received.clone());
            (entry.id.clone(), due)
        })
        .collect()
}

/// A stream can end without its closing event in two ways, and neither is a success: what was
/// passed on is charged, and the log calls the request failed although its status is 200.
#[tokio::test(flavor = "multi_thread")]
async fn stream_endings_are_settled_as_registered() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    let endings = sheet().endings;
    let charges = sheet().charges;
    let live: Vec<Live> = endings.iter().map(|ending| ending.live.clone()).collect();
    let world = open_world(&litellm_test_suite::test_id!(), live.clone()).await;
    let ids: Vec<&str> = live.iter().map(|entry| entry.id.as_str()).collect();
    let sent = send_live(&world, &ids).await;
    assert_eq!(answers(&world, &sent), answers_due(&live));

    let names = world.names.with_requests(&sent);
    wait_for_logs(&world, &sent).await.unwrap();
    let mut conn = PgConnection::connect(&world.fx.db.url()).await.unwrap();
    let ledger = ledger(&mut conn, &names).await;
    let log = log_rows(&mut conn, &names).await;
    for ending in &endings {
        assert!(
            !ending.source.is_empty(),
            "{} has no source",
            ending.live.id
        );
        let request = format!("@{}/1", ending.live.id);
        let amount = charges[&ending.live.settled[0][0]].amount;
        let settled: Vec<_> = ledger
            .iter()
            .filter(|row| row.request == request)
            .map(|row| (row.basis.as_deref(), row.amount))
            .collect();
        assert_eq!(
            settled,
            [(Some(ending.basis.as_str()), amount)],
            "{request}"
        );
        let logged: Vec<_> = log
            .iter()
            .filter(|row| row.request == request)
            .map(|row| (row.outcome.as_str(), row.status, row.cost))
            .collect();
        let due = (ending.outcome.as_str(), Some(200), Some(amount));
        assert_eq!(logged, [due], "{request}");
    }
}

/// The traffic that is sent before the history is imported: it opens the accounts of both
/// organizations, which an import adds to and does not open.
const FIRST: [&str; 2] = ["L01", "L07"];

/// The proof itself: priced traffic and imported history, read back in every layer.
#[tokio::test(flavor = "multi_thread")]
async fn every_figure_matches_or_is_registered() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    let test = litellm_test_suite::test_id!();
    let mut world = open_world(&test, sheet().live).await;
    let mut sent = send_live(&world, &FIRST).await;
    import_history(&mut world, &test).await;
    let ids = world.live.iter().map(|entry| entry.id.as_str());
    let rest: Vec<&str> = ids.filter(|id| !FIRST.contains(id)).collect();
    sent.extend(send_live(&world, &rest).await);
    world.let_go("@a2", "@leaver").await;
    world.adjust_budgets().await;
    assert_eq!(answers(&world, &sent), answers_due(&world.live));
    wait_for_logs(&world, &sent).await.unwrap();

    let mut findings = Findings::new();
    let mut names = world.names_after(&sent).await;
    read_store(&world, &names, &mut findings).await;
    write_reports(&world, &mut names).await;
    read_api(&world, &names, &mut findings).await;
    // Making the directory empties it: once for all that is written there.
    let dir = dist_dir(&test).unwrap();
    let mut wrong = Vec::new();
    match ensure_browser_ready(&test).unwrap() {
        true => wrong = read_pages(&world, &names, &dir, &mut findings).await,
        false => findings.values_mut().for_each(|found| *found = None),
    }
    let file = dir.join("findings.json");
    std::fs::write(&file, serde_json::to_string_pretty(&findings).unwrap()).unwrap();
    let proof = world.proof();
    println!("{}", standing(&proof).join("\n"));
    wrong.extend(verdicts(&proof, &findings));
    assert_eq!(wrong, Vec::<String>::new(), "{}", file.display());
}
/// A request nobody sent has no row, and the wait says which one it is.
#[tokio::test(flavor = "multi_thread")]
async fn a_missing_log_is_named() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    let live: Vec<Live> = sheet()
        .live
        .into_iter()
        .filter(|entry| entry.id == "L01")
        .collect();
    let world = open_world(&litellm_test_suite::test_id!(), live).await;
    let mut sent = send_live(&world, &["L01"]).await;
    assert_eq!(wait_for_logs(&world, &sent).await, Ok(()));
    sent[0].request_ids.push(Ulid::new());
    assert_eq!(
        wait_for_logs(&world, &sent).await,
        Err(vec!["@L01/2".to_owned()])
    );
}

/// The comparison is worth something only when it sees each way a rollup can be wrong, and says
/// no more than that.
#[tokio::test(flavor = "multi_thread")]
async fn broken_rollups_are_found() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    let live: Vec<Live> = sheet()
        .live
        .into_iter()
        .filter(|entry| entry.id == "L01")
        .collect();
    let world = open_world(&litellm_test_suite::test_id!(), live).await;
    let sent = send_live(&world, &["L01"]).await;
    let names = world.names_after(&sent).await;
    let mut conn = PgConnection::connect(&world.fx.db.url()).await.unwrap();
    let whole = rollups(&mut conn, &names).await;
    assert_eq!(
        differences(&rolled_up(&ledger(&mut conn, &names).await), &whole),
        []
    );

    let of_team: Vec<Figure> = whole
        .iter()
        .filter(|figure| figure.row[..3] == ["team", "@a1", "day"])
        .cloned()
        .collect();
    assert_eq!(
        of_team.len(),
        ROLLUP_COLUMNS.len(),
        "one row of the team and the day"
    );
    let team = world.names.id("@a1").to_string();
    for (how, mut due) in every_break(&world, &of_team) {
        let mut tx = conn.begin().await.unwrap();
        assert_eq!(how.apply(&mut tx, &team).await, 1, "{how:?}");
        due.sort();
        assert_eq!(
            differences(&whole, &rollups(&mut tx, &names).await),
            due,
            "{how:?}"
        );
        tx.rollback().await.unwrap();
    }
}

/// Each way to break the row `of_team`, with exactly what is off afterwards.
fn every_break(world: &World, of_team: &[Figure]) -> Vec<(Break, Vec<Difference>)> {
    let moved = |at: usize, to: &str| {
        let mut row = of_team.to_vec();
        row.iter_mut()
            .for_each(|figure| to.clone_into(&mut figure.row[at]));
        row
    };
    let today: Date = of_team[0].row[3].parse().unwrap();
    let tomorrow = today.tomorrow().unwrap().to_string();
    let missing = || of_team.iter().cloned().map(Difference::Missing);
    let extra = |row: Vec<Figure>| row.into_iter().map(Difference::Extra);
    let cost = of_team.iter().find(|figure| figure.column == COST).unwrap();
    let raised = Decimal::from_str(&cost.value).unwrap() + SMALLEST;
    let changed = Difference::Changed {
        expected: cost.clone(),
        actual: raised.to_string(),
    };
    let unused = "@org-b";
    vec![
        (Break::Drop, missing().collect::<Vec<_>>()),
        (
            Break::Add(world.names.id(unused)),
            extra(moved(5, unused)).collect(),
        ),
        (Break::Raise, vec![changed]),
        (
            Break::NextDay,
            missing().chain(extra(moved(3, &tomorrow))).collect(),
        ),
        (
            Break::Team(world.names.id("@a2")),
            missing().chain(extra(moved(1, "@a2"))).collect(),
        ),
    ]
}

/// The last digit an amount is kept with.
const SMALLEST: Decimal = Decimal::from_parts(1, 0, 0, false, 10);

/// The ways the row of a team and a day is broken.
#[derive(Debug)]
enum Break {
    Drop,
    /// The same row once more, for another resource.
    Add(Ulid),
    /// The amount is one of its last digit higher.
    Raise,
    NextDay,
    /// The row counts for this team.
    Team(Ulid),
}

impl Break {
    /// Breaks the row and gives how many rows that touched.
    async fn apply(&self, conn: &mut PgConnection, team: &str) -> u64 {
        let done = match self {
            Break::Drop => {
                sqlx::query!("DELETE FROM spend_rollups WHERE scope_type = 'team' AND scope_id = $1 AND period_type = 'day'", team)
                    .execute(conn)
                    .await
            }
            Break::Add(resource) => {
                sqlx::query!(
                    "INSERT INTO spend_rollups (scope_type, scope_id, period_type, period_start, resource_kind, resource_id, provider,
                                                cost, metered_only_cost, input_tokens, output_tokens, cache_read_tokens, cache_write_tokens, requests)
                     SELECT scope_type, scope_id, period_type, period_start, resource_kind, $2, provider,
                            cost, metered_only_cost, input_tokens, output_tokens, cache_read_tokens, cache_write_tokens, requests
                       FROM spend_rollups WHERE scope_type = 'team' AND scope_id = $1 AND period_type = 'day'",
                    team,
                    Uuid::from(*resource)
                )
                .execute(conn)
                .await
            }
            Break::Raise => {
                sqlx::query!("UPDATE spend_rollups SET cost = cost + $2 WHERE scope_type = 'team' AND scope_id = $1 AND period_type = 'day'", team, SMALLEST)
                    .execute(conn)
                    .await
            }
            Break::NextDay => {
                sqlx::query!("UPDATE spend_rollups SET period_start = period_start + 1 WHERE scope_type = 'team' AND scope_id = $1 AND period_type = 'day'", team)
                    .execute(conn)
                    .await
            }
            Break::Team(to) => {
                sqlx::query!("UPDATE spend_rollups SET scope_id = $2 WHERE scope_type = 'team' AND scope_id = $1 AND period_type = 'day'", team, to.to_string())
                    .execute(conn)
                    .await
            }
        };
        done.unwrap().rows_affected()
    }
}
/// A database without a gateway: a ledger to import into and the writer of the log.
struct Store {
    ledger: Ledger,
    writer: Writer,
}

impl Store {
    async fn open(case: &str) -> Store {
        let ledger = Ledger::open(case, 2).await;
        let writer = start_writer(&ledger.pool, Arc::new(Mask), 64, fast());
        Store { ledger, writer }
    }

    /// The record of a call of the ledger's team at `at`, by `user`.
    fn call(&self, at: &str, user: Ulid) -> RequestLogRecord {
        let started_at: jiff::Timestamp = at.parse().unwrap();
        RequestLogRecord {
            started_at,
            ended_at: started_at + jiff::SignedDuration::from_secs(1),
            org_id: Some(OrgId::new(self.ledger.tenant.org)),
            team_id: Some(TeamId::new(self.ledger.tenant.team)),
            user_id: Some(UserId::new(user)),
            served_group_id: Some(self.ledger.group),
            ..record(Outcome::Success, 200)
        }
    }

    /// Writes `records` and everything that is counted of them; the analytics over the database.
    async fn log(self, records: Vec<RequestLogRecord>) -> (Ledger, PgAnalytics) {
        for record in records {
            self.writer.sink.try_record(record, None);
        }
        self.writer.stop.cancel();
        self.writer.task.await.unwrap();
        let analytics = PgAnalytics::new(&self.ledger.pools, Duration::from_secs(5));
        (self.ledger, analytics)
    }
}

/// The days from `first` up to `last`, which belongs to them.
fn days(first: &str, last: &str) -> DayWindow {
    let last: Date = last.parse().unwrap();
    DayWindow {
        from: first.parse().unwrap(),
        to: last.tomorrow().unwrap(),
    }
}

/// What the proof says is wrong with the figure `name` in a database without a gateway.
fn registered_in_store(name: &str) -> Vec<Difference> {
    let known = proof().figures[name].defect.clone();
    let in_store = known.into_iter();
    in_store
        .filter(|difference| layer_of(difference.place()) == STORE)
        .collect()
}

/// The first and the last instant of a day and of a month each belong to it alone.
#[tokio::test]
async fn log_rollups_put_each_record_on_its_own_day() {
    let store = Store::open("figures_log_days").await;
    let user = store.ledger.tenant.user;
    let records = [
        "2026-04-01T23:59:59.999999Z",
        "2026-04-02T00:00:00Z",
        "2026-04-30T23:59:59.999999Z",
        "2026-05-01T00:00:00Z",
    ];
    let records = records.map(|at| store.call(at, user)).to_vec();
    let (ledger, analytics) = store.log(records).await;
    let requests = async |first: &str, last: &str| -> Vec<(String, i64)> {
        let scope = VisibleScope::Platform;
        let window = days(first, last);
        let counts = analytics.requests(&scope, window, RequestGrouping::None);
        let counts = counts.await.unwrap().into_iter();
        counts.map(|count| (count.day, count.requests)).collect()
    };
    let once = |days: &[&str]| -> Vec<(String, i64)> {
        days.iter().map(|day| ((*day).to_owned(), 1)).collect()
    };
    assert_eq!(
        requests("2026-04-01", "2026-04-30").await,
        once(&["2026-04-01", "2026-04-02", "2026-04-30"])
    );
    assert_eq!(
        requests("2026-05-01", "2026-05-31").await,
        once(&["2026-05-01"])
    );
    ledger.close().await;
}

/// A record that stands for ten counts ten times in what is read from the records themselves.
#[tokio::test]
async fn sampled_details_are_weighted_back() {
    let store = Store::open("figures_log_weight").await;
    let sampled = RequestLogRecord {
        sample_weight: 10,
        usage_summary: Some(Usage {
            cache_read: 100,
            ..Usage::default()
        }),
        ..store.call("2026-04-10T12:00:00Z", store.ledger.tenant.user)
    };
    let again = RequestLogRecord {
        request_id: RequestId::from_ulid(Ulid::new()),
        ..sampled.clone()
    };
    let (ledger, analytics) = store.log(vec![sampled, again]).await;
    let window = days("2026-04-10", "2026-04-10");
    let found = analytics.prompt_caching(&VisibleScope::Platform, window);
    let found = found.await.unwrap();
    let read: Vec<(&str, i64, i64)> = found
        .iter()
        .map(|day| (day.day.as_str(), day.requests, day.cache_read_tokens))
        .collect();
    assert_eq!(read, [("2026-04-10", 20, 2000)]);
    ledger.close().await;
}

/// The models on the first two days of April, by the day or by the week.
async fn insights(analytics: &PgAnalytics, weekly: bool) -> Vec<Figure> {
    let window = days("2026-04-01", "2026-04-02");
    let rows = analytics.model_insights(&VisibleScope::Platform, window, weekly);
    let rows = rows.await.unwrap();
    let figures = rows.iter().flat_map(|row| {
        let of =
            |column: &str, value: String| Figure::new("F06/store", &[&row.period], column, &value);
        [
            of("requests", row.requests.to_string()),
            of("spend", row.spend.to_string()),
        ]
    });
    figures.collect()
}

/// A call that arrives before midnight and is let through after it is one call of one day, the one it
/// is charged on.
#[tokio::test]
async fn a_request_across_midnight_is_on_one_day() {
    let store = Store::open("figures_midnight").await;
    make_months(&store.ledger.pool).await;
    let tenant = store.ledger.tenant;
    let of = (
        OrgId::new(tenant.org),
        TeamId::new(tenant.team),
        store.ledger.group,
    );
    let at = "2026-04-02T00:00:00.1Z".parse().unwrap();
    let (amount, provider) = (Decimal::new(5, 2), Some("openai".to_owned()));
    let settled = settlement(of, store.ledger.price, at, amount, &provider);
    let (importer, repo) = (audit(), &store.ledger.repo);
    let done = repo.import_operation(&importer, &settled).await.unwrap();
    assert_eq!(done, ImportOutcome::Imported);
    let logged = RequestLogRecord {
        billed_at: Some(at),
        ..store.call("2026-04-01T23:59:59.9Z", tenant.user)
    };
    let (ledger, analytics) = store.log(vec![logged]).await;

    let of = |day: &str, column: &str, value: &str| Figure::new("F06/store", &[day], column, value);
    let due = [
        of("2026-04-02", "requests", "1"),
        of("2026-04-02", "spend", "0.05"),
    ];
    let found = insights(&analytics, false).await;
    assert_eq!(differences(&due, &found), registered_in_store("F06"));
    // Both days are of one week, which has the request and what it cost in one row.
    let due = [
        of("2026-03-30", "requests", "1"),
        of("2026-03-30", "spend", "0.05"),
    ];
    assert_eq!(differences(&due, &insights(&analytics, true).await), []);
    ledger.close().await;
}

/// Who called in the last thirty days is a user of the month, whatever window the page is on.
#[tokio::test]
async fn monthly_users_are_counted_over_thirty_days() {
    let store = Store::open("figures_monthly_users").await;
    let (today, before) = (Ulid::new(), Ulid::new());
    let records = vec![
        store.call("2026-04-30T12:00:00Z", today),
        store.call("2026-04-10T12:00:00Z", before),
    ];
    let (ledger, analytics) = store.log(records).await;
    let week = days("2026-04-24", "2026-04-30");
    let (clients, _) = analytics
        .user_agents(&VisibleScope::Platform, week)
        .await
        .unwrap();
    let of = |kind: &str, users: i64| Figure::new("F12/store", &[kind], "mau", &users.to_string());
    let due = [of("claude_code", 2)];
    let found = clients
        .iter()
        .map(|client| of(&client.client_kind, client.mau));
    let found: Vec<Figure> = found.collect();
    assert_eq!(differences(&due, &found), registered_in_store("F12"));
    ledger.close().await;
}
impl Sheet {
    /// The sum of `column` over the rows that are due at `place`.
    fn due_in(&self, place: &str, column: &str) -> Decimal {
        let read = self.reads.iter().find(|read| read.place() == place);
        let read = read.unwrap_or_else(|| panic!("nothing reads {place}"));
        let at = read.columns.iter().position(|name| name == column);
        let rows = self.expected[place].values();
        rows.map(|row| row[at.unwrap()].parse::<Decimal>().unwrap())
            .sum()
    }
}

/// What the answers are due to be is written down row by row, and the totals once more by hand:
/// both have to say the same.
#[test]
fn the_answers_due_make_up_the_totals() {
    let sheet = sheet();
    // One of the relative records is of today.
    let mut today = sheet.totals.live.clone();
    today.insert("@b1".to_owned(), with_recent(&sheet, 1, &today["@b1"]));
    for (span, totals) in [("today", &today), ("april", &sheet.totals.april)] {
        let places = [
            ("F01/api/admin/org org-a", "@org-a"),
            ("F01/api/org_admin/org org-a", "@org-a"),
            ("F01/api/team_admin/team a1", "@a1"),
            ("F01/api/dual/team b1", "@b1"),
            ("F02/api/member/user member", "@member"),
            ("F02/api/team_admin/user member", "@member"),
        ];
        for (place, of) in places {
            let place = format!("{place} {span}");
            let due = &totals[of];
            assert_eq!(sheet.due_in(&place, "cost"), due.cost, "{place}");
            let requests = sheet.due_in(&place, "requests");
            assert_eq!(requests, Decimal::from(due.requests), "{place}");
        }
        for org in ["org-a", "org-b"] {
            let place = format!("F01/api/admin/org {org} {span}");
            for column in ["cost", "requests", "input_tokens", "output_tokens"] {
                let by_provider = sheet.due_in(&format!("{place} by provider"), column);
                assert_eq!(
                    sheet.due_in(&place, column),
                    by_provider,
                    "{place} {column}"
                );
            }
        }
    }
    let file = sheet.due_in("F05/api/org_admin/april", "cost");
    assert_eq!(file, sheet.totals.april["@org-a"].cost);
}

/// The log counts what clients sent, whoever looks.
#[test]
fn the_requests_due_are_the_ones_sent() {
    let sheet = sheet();
    let sent = |of: &str| Decimal::from(sheet.totals.live_sent[of]);
    let seen = [
        ("admin", sent("*")),
        ("org_admin", sent("@org-a")),
        ("team_admin", sent("@a1")),
        ("dual", sent("@org-a") + sent("@b1")),
    ];
    for (caller, sent) in seen {
        for place in [
            format!("F09/api/{caller}/today"),
            format!("F06/api/{caller}/today"),
        ] {
            assert_eq!(sheet.due_in(&place, "requests"), sent, "{place}");
        }
    }
}

/// A part is never more than its whole, and a request either succeeds or fails.
#[test]
fn the_answers_due_agree_with_themselves() {
    let sheet = sheet();
    let mut looked = 0;
    for read in &sheet.reads {
        let place = read.place();
        for (row, values) in sheet.expected.get(&place).into_iter().flatten() {
            let of = |column: &str| {
                let at = read.columns.iter().position(|name| name == column)?;
                values[at].parse::<Decimal>().ok()
            };
            for part in ["errors", "cache_hits", "failed_requests"] {
                if let (Some(part), Some(whole)) = (of(part), of("requests")) {
                    assert!(part <= whole, "{place} {row}");
                    looked += 1;
                }
            }
            if let (Some(done), Some(failed)) = (of("successful_requests"), of("failed_requests")) {
                assert_eq!(Some(done + failed), of("requests"), "{place} {row}");
            }
        }
    }
    assert!(looked > 0, "no row was looked at");
}
/// A part in braces stands for an id and nothing else: another route that has a word in its place is
/// not declared with it. What the proof does not list is named even when the page declares it.
#[test]
fn a_route_nobody_declares_is_named() {
    let of = |routes: &[&str]| {
        routes
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<String>>()
    };
    let agent = format!("/admin/v1/agents/{}", Ulid::from_parts(1, 2));
    let known = of(&[
        "/admin/v1/agents",
        "/admin/v1/agents/{id}",
        "/admin/v1/keys",
    ]);
    let pages = BTreeMap::from([
        (
            "agents".to_owned(),
            of(&["/admin/v1/agents", "/admin/v1/agents/{id}", "/admin/v1/a2a"]),
        ),
        ("api-keys".to_owned(), of(&["/admin/v1/keys"])),
    ]);
    let unlisted = ["/admin/v1/a2a", "/admin/v1/agents/identity-providers"];
    let asked = [
        "/admin/v1/agents",
        &agent,
        unlisted[0],
        unlisted[1],
        "/admin/v1/keys",
    ];
    let asked = BTreeMap::from([("agents".to_owned(), of(&asked))]);
    let by = |routes: &[&str]| -> Lists {
        routes
            .iter()
            .map(|route| (route.to_string(), of(&["agents"])))
            .collect()
    };
    let (nowhere, elsewhere) = strays(&known, &pages, &asked);
    assert_eq!(nowhere, by(&unlisted));
    assert_eq!(elsewhere, by(&["/admin/v1/keys"]));
}

/// A page that shows what a changed reply says is held to it to the letter.
#[test]
fn the_tampered_amounts_are_the_ones_due() {
    let sheet = sheet();
    let tampering = &sheet.tampering;
    let of = sheet.history.iter().find(|row| row.id == "H05").unwrap();
    let cents = |amount: Decimal| {
        let half_up = RoundingStrategy::MidpointAwayFromZero;
        amount.round_dp_with_strategy(2, half_up)
    };
    let shown = |text: &str| text.replace(['$', ','], "").parse::<Decimal>().unwrap();
    for change in &tampering.changes {
        let due = match change.change.as_str() {
            "drop_row" => Decimal::ZERO,
            "repeat_row" => of.amount + of.amount,
            "change_cost" => change.cost.as_ref().unwrap().parse().unwrap(),
            other => panic!("{other} is no change"),
        };
        assert_eq!(shown(&change.shows), cents(due), "{}", change.change);
        assert_ne!(
            cents(due),
            cents(of.amount),
            "{} would not show",
            change.change
        );
    }
}

/// What is not proven is named, so that nobody takes the number of the proven for all there is.
#[test]
fn the_unproven_are_named() {
    let proof = claimed("unproven", "not run yet", &[]);
    let said = standing(&proof);
    assert_eq!(
        said,
        [
            "functions: 0 proven, 0 defective, 0 unproven",
            "figures: 0 proven, 0 defective, 1 unproven: F01"
        ]
    );
}
