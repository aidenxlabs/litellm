//! Every figure the console shows, held against what it should be: priced traffic through a real
//! gateway and imported history, with amounts worked out by hand (`fixtures/console/figures.json`),
//! compared row by row in the ledger, its rollups, the management API and the browser. What is
//! proven and what is known to be wrong is listed in `fixtures/console/proof.json`.

use std::collections::{BTreeMap, BTreeSet};
use std::str::FromStr;
use std::time::{Duration, Instant};

use jiff::ToSpan;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use litellm_infra_postgres::ids::from_uuid;
use litellm_infra_postgres::revision::read_all;
use litellm_ports::config::RevisionVector;
use litellm_test_suite::console::console_dir;
use litellm_test_suite::mcp_client::{McpTestClient, PROTOCOL_VERSION_HEADER, rpc_body};
use litellm_test_suite::mcp_fixture::{FakeMcpConfig, FakeMcpUpstream};
use litellm_test_suite::recording_server::{RecordingServer, Reply};
use litellm_test_suite::server::{ServerProcess, free_port};
use litellm_test_suite::stalled_sse_peer::StalledSsePeer;
use litellm_util::secret::SecretValue;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{Connection, PgConnection};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use ulid::Ulid;
use uuid::Uuid;

use super::fixture_json;
use super::gateway_seed::{FigureSeed, seed_figures};
use crate::server::p3_wiring::{post_request, send, test_key};
use crate::server::p6_wiring::{http, with_master_key};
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

fn utc_day(at: jiff::Timestamp) -> Date {
    at.to_zoned(TimeZone::UTC).date()
}

/// Whether `day` lies in the window, whose first and last day both belong to it.
fn in_window(day: Date, from: Date, to: Date) -> bool {
    from <= day && day <= to
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    Proven,
    Defective,
    Unproven,
}

/// What is known of one function or one figure.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Claim {
    status: Status,
    /// The cases that prove it.
    tests: Vec<String>,
    /// What the proof does not cover, and why something is unproven.
    limits: String,
    /// What is wrong, to the last value.
    defect: Vec<Difference>,
}

impl Claim {
    /// What a claim of this status has to say and does not.
    fn lacks(&self) -> Option<&'static str> {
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
struct Proof {
    /// By `<page>/<function>`.
    functions: BTreeMap<String, Claim>,
    /// By `F01` to `F20`.
    figures: BTreeMap<String, Claim>,
    /// The figures of every route `pages.json` declares; empty for a route without one.
    routes: BTreeMap<String, Vec<String>>,
    /// The same of the routes the console reads and `pages.json` does not declare.
    undeclared: BTreeMap<String, Vec<String>>,
}

fn proof() -> Proof {
    serde_json::from_value(fixture_json("proof.json")).unwrap()
}

/// What the run found of each figure; `None` for one it did not read on a page.
type Findings = BTreeMap<String, Option<Vec<Difference>>>;

/// Where the claims of `proof` and what the run found part; empty when they agree.
fn verdicts(proof: &Proof, findings: &Findings) -> Vec<String> {
    let claims = proof.functions.iter().chain(&proof.figures);
    let mut said: Vec<String> = claims
        .filter_map(|(name, claim)| claim.lacks().map(|what| format!("{name} {what}")))
        .collect();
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

/// How much of what one settled call used, by what it is priced as.
type Used = BTreeMap<String, u64>;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Charge {
    /// Whose prices apply; an object priced by the call has its price in `units`.
    of: String,
    usage: Used,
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
}

#[derive(Debug, Clone, Deserialize)]
struct Past {
    at: jiff::Timestamp,
    team: String,
    user: Option<String>,
    origin: String,
    amount: Decimal,
}

/// A record on each of many days, the amount growing by `step` a day.
#[derive(Debug, Clone, Deserialize)]
struct Bulk {
    from: Date,
    days: u32,
    step: Decimal,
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
    requests: BTreeMap<String, Ask>,
    replies: BTreeMap<String, Answer>,
    live: Vec<Live>,
    history: Vec<Past>,
    bulk: Bulk,
    relative: Vec<Relative>,
    /// An account that is paid by the month.
    subscription: Value,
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
            count_for(&mut totals, &names, past.amount, requests);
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
    let mut function = silent.figures["F01"].clone();
    function.status = Status::Unproven;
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
fn declared() -> (BTreeSet<String>, BTreeSet<String>) {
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
    let mut routes = BTreeSet::new();
    for page in pages["pages"].as_array().unwrap() {
        let id = page["id"].as_str().unwrap();
        for function in texts(&page["functions"]) {
            functions.insert(format!("{id}/{function}"));
        }
        routes.extend(texts(&page["api"]));
    }
    (functions, routes)
}

#[test]
fn the_proof_lists_every_function_figure_and_route() {
    let proof = proof();
    let (functions, routes) = declared();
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
    server: ServerProcess,
    /// Everyone who reads the console, signed in; `@admin` runs the platform.
    readers: BTreeMap<String, Session>,
    sheet: Sheet,
    live: Vec<Live>,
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

impl Sent {}

impl Names {}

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
fn configured(fx: &Fixture) -> toml::Table {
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

async fn open_world(test: &str, live: Vec<Live>) -> World {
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
        server,
        readers,
        sheet,
        live,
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

    /// Waits until the gateway goes by everything that has been changed so far. It is not asked
    /// for its models: that would be one more request in its log each time.
    async fn wait_until_applied(&self) {
        let mut conn = PgConnection::connect(&self.fx.db.url()).await.unwrap();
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

    /// Sends one request of `entry` and gives the status and the id it was answered with.
    async fn ask(&self, entry: &Live, ask: &Ask) -> (u16, String) {
        let unknown = test_key();
        let key = match &entry.key {
            Some(key) => self.secrets[key].expose(),
            None => unknown.as_str(),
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

/// The proof itself: priced traffic through a real gateway.
#[tokio::test(flavor = "multi_thread")]
async fn every_figure_matches_or_is_registered() {
    let _heavy = litellm_test_suite::pg::heavy_slot();
    let test = litellm_test_suite::test_id!();
    let world = open_world(&test, sheet().live).await;
    let ids: Vec<&str> = world.live.iter().map(|entry| entry.id.as_str()).collect();
    let sent = send_live(&world, &ids).await;
    assert_eq!(answers(&world, &sent), answers_due(&world.live));
}
