//! Incomplete follow-up of a delayed binary outcome (issue #509).
//!
//! A binary outcome that arrives some time after the row's own time
//! (a conversion after a click, a readmission after a discharge) is
//! often extracted before the most recent rows have had the time to
//! show it. Their observed rate then falls toward the extract date
//! for no reason in the subject matter, and any rate or contrast
//! that compares recent rows with earlier ones states that artefact.
//!
//! The signature has three parts, all read from the table:
//!
//! - the target is a two-valued flag;
//! - an event-time column of the same kind as the time axis is
//!   present exactly on the rows where the target is true (at least
//!   99% agreement), and on at least 99% of those rows it is not
//!   earlier than the row's time on the axis, so `event - axis` is a
//!   delay;
//! - the latest event time (the extract) falls inside the delay
//!   window of the latest rows: rows whose axis value is later than
//!   `extract - window`, where the window is the 99th percentile of
//!   the delays, have not been followed for the full window.
//!
//! The rows followed for the full window (mature rows) give the
//! outcome rate and the delay distribution. For each recent row the
//! share of outcomes the delay distribution says should already be
//! visible is `F(extract - axis)`, so the recent rows' expected
//! count under the mature rate is `rate * sum F`. The statement is
//! made only when recent rows' observed count is below the mature
//! rate by at least 4 binomial standard errors, and the delay
//! distribution predicts a shortfall of at least 10% for them; it
//! says whether the observed count matches the follow-up
//! prediction (within 3 standard errors) or not. Both thresholds
//! are deliberately strict: an event-time column that is present
//! only on positive rows is common, and the statement is a caveat
//! on other statements, so it should be stated only when the
//! recent rows are measurably short.

use std::collections::BTreeMap;

use onceover_core::{dateutil, two_valued_flag_states, TypedCol, TypedTable};
use onceover_report::{EvidenceBasis, Finding, Method, Pattern};
use serde_json::{json, Value};

use crate::missingness::group_int;

/// Agreement between "event time present" and "target true".
const MIN_AGREEMENT: f64 = 0.99;
/// Share of delays that must be non-negative.
const MIN_FORWARD: f64 = 0.99;
/// Quantile of the delays taken as the follow-up window.
const WINDOW_QUANTILE: f64 = 0.99;
/// Fewest outcomes among the mature rows.
const MIN_MATURE_EVENTS: usize = 30;
/// Fewest recent rows.
const MIN_RECENT_ROWS: usize = 30;
/// Smallest predicted shortfall in the recent rows.
const MIN_SHORTFALL: f64 = 0.10;
/// Smallest drop below the mature rate, in binomial standard errors.
const MIN_DROP_Z: f64 = 4.0;
/// A follow-up prediction within this many standard errors matches.
const MATCH_Z: f64 = 3.0;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Numeric,
    Temporal,
}

fn kind(col: &TypedCol) -> Option<Kind> {
    if col.is_numeric() {
        return Some(Kind::Numeric);
    }
    match col {
        TypedCol::Date { .. } | TypedCol::Datetime { .. } => Some(Kind::Temporal),
        _ => None,
    }
}

/// A row's position on a numeric or temporal column; temporal
/// columns read as fractional days since the epoch.
fn instant(col: &TypedCol, r: usize) -> Option<f64> {
    match col {
        TypedCol::Date { vals } => vals[r].map(f64::from),
        TypedCol::Datetime { .. } => col.datetime_micros(r).map(|us| us as f64 / 86_400e6),
        _ => col.numeric_at(r).filter(|v| v.is_finite()),
    }
}

/// Three significant digits, at least the units, trailing zeros cut.
fn short(v: f64) -> String {
    if v == 0.0 || !v.is_finite() {
        return crate::fmt_float(v);
    }
    let decimals = (2 - v.abs().log10().floor() as i32).max(0) as usize;
    let s = format!("{v:.decimals$}");
    if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        s
    }
}

fn show(kind: Kind, v: f64) -> String {
    match kind {
        Kind::Numeric => short(v),
        Kind::Temporal => dateutil::iso_date(v.floor() as i64),
    }
}

fn show_span(kind: Kind, v: f64) -> String {
    match kind {
        Kind::Numeric => short(v),
        Kind::Temporal => format!("{} days", short(v)),
    }
}

fn pct(p: f64) -> String {
    format!("{:.1}%", 100.0 * p)
}

fn quantile(sorted: &[f64], q: f64) -> f64 {
    let pos = q * (sorted.len() - 1) as f64;
    let (lo, hi) = (pos.floor() as usize, pos.ceil() as usize);
    sorted[lo] + (sorted[hi] - sorted[lo]) * (pos - lo as f64)
}

/// Share of `sorted` at or below `x`.
fn cdf(sorted: &[f64], x: f64) -> f64 {
    sorted.partition_point(|&d| d <= x) as f64 / sorted.len() as f64
}

/// The check for one target and one time axis. Returns the finding,
/// if any, and a coverage clause.
pub fn incomplete_followup(
    table: &TypedTable,
    target: &str,
    axis: &str,
) -> (Option<Finding>, String) {
    let n = table.n;
    let (Some(ti), Some(ai)) = (
        table.names.iter().position(|x| x == target),
        table.names.iter().position(|x| x == axis),
    ) else {
        return (None, "incomplete follow-up: no target or time axis".into());
    };
    let Some(flag) = two_valued_flag_states(table, ti) else {
        return (
            None,
            "incomplete follow-up: the target is not a two-valued flag".into(),
        );
    };
    let Some(axis_kind) = kind(&table.cols[ai]) else {
        return (
            None,
            "incomplete follow-up: the time axis is neither numeric nor a date".into(),
        );
    };
    let axis_at: Vec<Option<f64>> = (0..n).map(|r| instant(&table.cols[ai], r)).collect();

    // The event-time column: same kind as the axis, present exactly
    // where the target is true, and not before the axis value.
    let mut best: Option<(usize, f64)> = None;
    for (c, col) in table.cols.iter().enumerate() {
        if c == ti || c == ai || kind(col) != Some(axis_kind) {
            continue;
        }
        let (mut agree, mut known, mut forward, mut present) = (0usize, 0usize, 0usize, 0usize);
        for (r, (&y, &t)) in flag.iter().zip(&axis_at).enumerate() {
            let (Some(y), Some(t)) = (y, t) else {
                continue;
            };
            known += 1;
            let e = instant(col, r);
            if e.is_some() == y {
                agree += 1;
            }
            if let Some(e) = e {
                present += 1;
                if e >= t {
                    forward += 1;
                }
            }
        }
        if known == 0 || present < MIN_MATURE_EVENTS {
            continue;
        }
        let agreement = agree as f64 / known as f64;
        if agreement < MIN_AGREEMENT || (forward as f64) < MIN_FORWARD * present as f64 {
            continue;
        }
        if best.is_none_or(|(_, a)| agreement > a) {
            best = Some((c, agreement));
        }
    }
    let Some((ei, agreement)) = best else {
        return (
            None,
            "incomplete follow-up: no event-time column present only on rows where the target is true".into(),
        );
    };

    // Rows with a known target and axis; delays on the positive rows.
    let rows: Vec<(f64, bool, Option<f64>)> = (0..n)
        .filter_map(|r| {
            let (y, t) = (flag[r]?, axis_at[r]?);
            Some((t, y, instant(&table.cols[ei], r)))
        })
        .collect();
    let mut delays: Vec<f64> = rows
        .iter()
        .filter_map(|&(t, y, e)| {
            if y {
                e.map(|e| e - t).filter(|d| *d >= 0.0)
            } else {
                None
            }
        })
        .collect();
    delays.sort_by(f64::total_cmp);
    let extract = rows
        .iter()
        .filter_map(|&(_, _, e)| e)
        .fold(f64::NEG_INFINITY, f64::max);
    let window = quantile(&delays, WINDOW_QUANTILE);
    let cutoff = extract - window;
    let (ename, tname, aname) = (&table.names[ei], &table.names[ti], &table.names[ai]);
    let mut mature_delays: Vec<f64> = rows
        .iter()
        .filter(|&&(t, y, _)| y && t <= cutoff)
        .filter_map(|&(t, _, e)| e.map(|e| e - t).filter(|d| *d >= 0.0))
        .collect();
    mature_delays.sort_by(f64::total_cmp);
    let mature_n = rows.iter().filter(|&&(t, _, _)| t <= cutoff).count();
    let recent: Vec<&(f64, bool, Option<f64>)> =
        rows.iter().filter(|&&(t, _, _)| t > cutoff).collect();
    if window <= 0.0 || mature_delays.len() < MIN_MATURE_EVENTS || recent.len() < MIN_RECENT_ROWS {
        return (
            None,
            format!(
                "incomplete follow-up: {ename} is present only where {tname} is true, but too few rows on one side of the follow-up window ({} mature outcomes, {} recent rows)",
                mature_delays.len(),
                recent.len()
            ),
        );
    }
    let rate = mature_delays.len() as f64 / mature_n as f64;
    let observed = recent.iter().filter(|&&&(_, y, _)| y).count() as f64;
    let full = rate * recent.len() as f64;
    let (mut expected, mut var_expected) = (0.0, 0.0);
    for &&(t, _, _) in &recent {
        let p = rate * cdf(&mature_delays, extract - t);
        expected += p;
        var_expected += p * (1.0 - p);
    }
    let shortfall = 1.0 - expected / full;
    let drop_z = (full - observed) / (full * (1.0 - rate)).sqrt();
    let fit_z = if var_expected > 0.0 {
        (observed - expected) / var_expected.sqrt()
    } else {
        0.0
    };
    let clause = format!(
        "incomplete follow-up: {ename} is the event time of {tname} (delay window {} at the 99th percentile, extract {}); {} rows after {} predicted short by {}, observed {} standard errors below the mature rate",
        show_span(axis_kind, window),
        show(axis_kind, extract),
        recent.len(),
        show(axis_kind, cutoff),
        pct(shortfall),
        short(drop_z),
    );
    if shortfall < MIN_SHORTFALL || drop_z < MIN_DROP_Z {
        return (None, clause);
    }
    let recent_rate = observed / recent.len() as f64;
    let expected_rate = expected / recent.len() as f64;
    let verdict = if fit_z.abs() <= MATCH_Z {
        format!(
            "the delays of the earlier rows predict {} from incomplete follow-up alone",
            pct(expected_rate)
        )
    } else if fit_z < 0.0 {
        format!(
            "incomplete follow-up alone predicts {}, so part of the drop is not explained by it",
            pct(expected_rate)
        )
    } else {
        format!(
            "incomplete follow-up alone predicts {}, lower than observed",
            pct(expected_rate)
        )
    };
    let claim = format!(
        "{tname} is not yet fully observed for the latest {aname} values: {ename} trails {aname} by up to {} (99th percentile of {} delays) and ends at {}, so the {} rows with {aname} after {} have not had the full follow-up. Their observed rate is {} against {} on earlier rows; {verdict}. Rates or contrasts of {tname} that include these rows are not comparable with earlier ones without a delay adjustment, or a restriction to {aname} up to {}",
        show_span(axis_kind, window),
        group_int(delays.len()),
        show(axis_kind, extract),
        group_int(recent.len()),
        show(axis_kind, cutoff),
        pct(recent_rate),
        pct(rate),
        show(axis_kind, cutoff),
    );
    let metrics: BTreeMap<String, Value> = BTreeMap::from([
        ("target".into(), json!(tname)),
        ("axis_column".into(), json!(aname)),
        ("event_column".into(), json!(ename)),
        ("presence_agreement".into(), json!(agreement)),
        ("delay_window".into(), json!(window)),
        ("window_quantile".into(), json!(WINDOW_QUANTILE)),
        ("extract".into(), json!(extract)),
        ("cutoff".into(), json!(cutoff)),
        ("mature_rows".into(), json!(mature_n)),
        ("mature_events".into(), json!(mature_delays.len())),
        ("mature_rate".into(), json!(rate)),
        ("recent_rows".into(), json!(recent.len())),
        ("recent_events".into(), json!(observed)),
        ("recent_rate".into(), json!(recent_rate)),
        ("expected_recent_rate".into(), json!(expected_rate)),
        ("predicted_shortfall".into(), json!(shortfall)),
        ("drop_z".into(), json!(drop_z)),
        ("fit_z".into(), json!(fit_z)),
    ]);
    let finding = Finding::new(
        Pattern::IncompleteFollowup,
        BTreeMap::from([("columns".into(), json!([tname, aname, ename]))]),
        claim,
        EvidenceBasis::Measured,
        0.85,
        metrics,
        Some(format!(
            "{ename} is present exactly where {tname} is true and never precedes {aname}, so it reads as the time the outcome was recorded; the latest {ename} marks the extract. Rows with {aname} after the cutoff were extracted before the delay window closed, and their outcomes are partly still to come. The mature rate and the delay distribution come from rows at or before the cutoff"
        )),
        Method::new(
            "missingness",
            "followup_scan",
            "event-time column found by presence agreement with the target; delay window at the 99th percentile; recent-row count against the mature rate and against the delay-distribution prediction (onceover v0.1)",
        ),
    );
    (Some(finding), clause)
}
