//! Every figure the console shows, held against what it should be: priced traffic through a real
//! gateway and imported history, with amounts worked out by hand (`fixtures/console/figures.json`),
//! compared row by row in the ledger, its rollups, the management API and the browser. What is
//! proven and what is known to be wrong is listed in `fixtures/console/proof.json`.

use std::collections::{BTreeMap, BTreeSet};
use std::str::FromStr;

use jiff::ToSpan;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use ulid::Ulid;
use uuid::Uuid;

use super::fixture_json;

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
    live: Vec<Live>,
    history: Vec<Past>,
    bulk: Bulk,
    relative: Vec<Relative>,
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
