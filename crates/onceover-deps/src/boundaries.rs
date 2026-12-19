//! Boundary mass: values piled at the edge of a numeric column's
//! observed support, and unusual interior mass points in
//! zero-inflated columns. A pile at the maximum whose count dwarfs
//! the counts of the values just below it is the shape a recording
//! cap leaves (top-coded income is the canonical case); a pile at
//! the minimum isolated from the bulk by a wide gap is the shape a
//! floor or a failed sensor leaves. The finding states the pile-up
//! as observed — count, share, the local baseline it is compared
//! against, and the shape of the rest of the column — and names
//! censoring only as one possible cause in the interpretation,
//! never as the claim: a genuine bound of the measured quantity
//! (a percentage that saturates at 100) produces the same shape,
//! and the profile cannot tell the two apart.
//!
//! The discrimination rule is local. A candidate value must occur
//! at least MIN_PILE times and at least DOMINANCE times the median
//! count of its nearest distinct neighbours on the support. There
//! is no upper bound on the pile's share: a cap holding a third of
//! the rows is still a cap, and the dominance rule, the distinct
//! floor, the canonical scales and a trend check (the pile must
//! also dominate the count its two nearest values extrapolate to,
//! so the first value of a declining count distribution is not a
//! pile) already tell a pile from a mode (issue #487; a share
//! ceiling of 25% silenced a 26% cap while a 25% one fired) — so a
//! smooth
//! distribution reaching its bound (neighbouring values carry
//! comparable counts, as in graded 0-100 scores) stays quiet, as do
//! count columns (narrow support, below MIN_DISTINCT), constant
//! columns, and ordinary zero inflation: zero itself is only a
//! candidate when the pile is also isolated from the next value
//! by at least the bulk's interquartile range, and a column whose
//! support is exactly a canonical bounded scale (0-1, 0-100, 1-5,
//! ...) never reports its own scale bounds. Interior mass points
//! are evaluated only in zero-inflated columns (at least half the
//! evaluated rows are zero), against the nonzero values' local
//! counts and with a higher count floor than boundary piles —
//! the context in which a repeated exact amount is a recording
//! fingerprint rather than a mode. An interior value must
//! dominate the median count on each side of it separately: a
//! one-sided comparison fires all along a monotone decline, and
//! an ordinary zero-inflated count column (contacts before a
//! campaign: 2772, 2106, 1142, ... on successive values) is a
//! declining distribution, not a row of mass points.

use onceover_report::{EvidenceBasis, Finding, Method, Pattern};
use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};
use serde_json::json;
use std::collections::BTreeMap;

use onceover_core::{TypedCol, TypedTable};

/// Minimum evaluated (non-null) rows before any comparison is
/// meaningful, and the minimum pile size.
const MIN_EVALUATED: usize = 100;
const MIN_PILE: usize = 10;
/// Interior mass points carry a higher count floor than boundary
/// piles: without a support edge the claim is weaker, and the
/// floor keeps rounding piles at the edge of the nonzero support
/// (measured: 14 rows at 4.7x on a 2dp-rounded zero-inflated
/// control) below the bar while every measured genuine mass
/// point clears it several times over.
const MIN_INTERIOR_PILE: usize = 20;
/// Minimum other rows before the bulk comparison is meaningful.
const MIN_BULK: usize = 40;
/// The pile must occur at least this many times the median count
/// of its nearest distinct neighbours.
const DOMINANCE: f64 = 4.0;
/// Neighbours consulted for a boundary candidate's baseline (the
/// distinct values just inside the support) and, per side, for an
/// interior candidate's baseline.
const NEIGHBOURS: usize = 10;
/// The trend check applies to a boundary pile whose gap to the
/// nearest value is at most this many times the gap between the two
/// nearest values.
const TREND_GAP: f64 = 1.5;
const TREND_MIN_COUNT: usize = 30;
/// Minimum distinct values on the evaluated support (and, for
/// interior candidates, on the nonzero support).
const MIN_DISTINCT: usize = 20;
/// Interior candidates are evaluated only when at least this
/// share of the evaluated rows is zero.
const ZERO_INFLATION_SHARE: f64 = 0.5;
/// A zero pile must additionally sit at least this many bulk
/// interquartile ranges from the next distinct value.
const ZERO_GAP_IQR: f64 = 1.0;
/// Findings per column are capped (boundary piles first, then
/// interior mass points by count).
const MAX_PER_COLUMN: usize = 4;
/// Canonical bounded scales: a column whose observed support is
/// exactly one of these (min, max) pairs never reports a pile at
/// either bound — the mass there is the scale working as designed.
const CANONICAL_SCALES: [(f64, f64); 7] = [
    (0.0, 1.0),
    (0.0, 5.0),
    (0.0, 10.0),
    (0.0, 100.0),
    (1.0, 5.0),
    (1.0, 7.0),
    (1.0, 10.0),
];

pub fn boundary_mass(table: &TypedTable) -> Vec<Finding> {
    let per_column: Vec<Vec<Finding>> = table
        .cols
        .par_iter()
        .enumerate()
        .map(|(i, col)| {
            let mut found = boundary_mass_column(table, i, col);
            // The bunching reading (issue #507): a spike below an
            // interior threshold next to a hole above it.
            if col.is_numeric() && found.len() < MAX_PER_COLUMN {
                let values: Vec<f64> = (0..table.n).filter_map(|r| col.numeric_at(r)).collect();
                found.extend(crate::bunching::bunching(&table.names[i], &values, table.n));
            }
            found
        })
        .collect();
    per_column.into_iter().flatten().collect()
}

/// Zero-allocation O(n) pre-screen: a column can only emit a boundary pile if
/// its minimum or maximum repeats at least `MIN_PILE` times, or an interior
/// mass point if zeros reach `ZERO_INFLATION_SHARE`. Continuous columns fail
/// immediately without allocating `entries`, hash maps, or sorted buffers.
fn could_have_boundary_or_interior_mass(col: &TypedCol) -> bool {
    let mut n = 0usize;
    let mut min_v = f64::INFINITY;
    let mut min_c = 0usize;
    let mut max_v = f64::NEG_INFINITY;
    let mut max_c = 0usize;
    let mut zeros = 0usize;

    let mut observe = |v: f64| {
        n += 1;
        if v == 0.0 {
            zeros += 1;
        }
        if v < min_v {
            min_v = v;
            min_c = 1;
        } else if v == min_v {
            min_c += 1;
        }
        if v > max_v {
            max_v = v;
            max_c = 1;
        } else if v == max_v {
            max_c += 1;
        }
    };

    match col {
        TypedCol::F64 { vals } => {
            for v in vals.iter().flatten() {
                if v.is_finite() {
                    observe(*v);
                }
            }
        }
        TypedCol::I64 { vals } => {
            for v in vals.iter().flatten() {
                observe(*v as f64);
            }
        }
        TypedCol::U64 { vals } => {
            for v in vals.iter().flatten() {
                observe(*v as f64);
            }
        }
        TypedCol::Decimal { vals, scale } => {
            let denom = 10f64.powi(*scale as i32);
            for v in vals.iter().flatten() {
                observe(*v as f64 / denom);
            }
        }
        _ => return false,
    }

    if n < MIN_EVALUATED {
        return false;
    }
    min_c >= MIN_PILE || max_c >= MIN_PILE || (zeros as f64) >= ZERO_INFLATION_SHARE * (n as f64)
}

fn boundary_mass_column(table: &TypedTable, i: usize, col: &TypedCol) -> Vec<Finding> {
    if !could_have_boundary_or_interior_mass(col) {
        return Vec::new();
    }
    // (row, exact key, value) over the non-null entries, exactly as
    // the sentinel scan reads a column.
    let entries: Vec<(usize, i128, f64)> = match col {
        TypedCol::F64 { vals } => vals
            .iter()
            .enumerate()
            .filter_map(|(r, v)| {
                v.filter(|x| x.is_finite())
                    .map(|x| (r, x.to_bits() as i128, *x))
            })
            .collect(),
        TypedCol::I64 { vals } => vals
            .iter()
            .enumerate()
            .filter_map(|(r, v)| v.map(|x| (r, *x as u64 as i128, *x as f64)))
            .collect(),
        TypedCol::U64 { vals } => vals
            .iter()
            .enumerate()
            .filter_map(|(r, v)| v.map(|x| (r, *x as i128, *x as f64)))
            .collect(),
        TypedCol::Decimal { vals, .. } => vals
            .iter()
            .enumerate()
            .filter_map(|(r, v)| v.map(|x| (r, x, col.numeric_at(r).unwrap())))
            .collect(),
        _ => return Vec::new(),
    };
    let n = entries.len();
    if n < MIN_EVALUATED {
        return Vec::new();
    }
    let mut counts: FxHashMap<i128, usize> = FxHashMap::default();
    for &(_, key, _) in &entries {
        *counts.entry(key).or_default() += 1;
    }
    if counts.len() < MIN_DISTINCT {
        return Vec::new();
    }
    // Distinct values ascending, with counts.
    let mut support: Vec<(f64, usize, i128)> = counts
        .iter()
        .map(|(&key, &c)| {
            let v = match col {
                TypedCol::I64 { .. } => (key as i64) as f64,
                TypedCol::U64 { .. } => key as f64,
                TypedCol::Decimal { scale, .. } => key as f64 / 10f64.powi(*scale as i32),
                _ => f64::from_bits(key as u64),
            };
            (v, c, key)
        })
        .collect();
    support.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.2.cmp(&b.2)));
    let support_keys: Vec<i128> = support.iter().map(|x| x.2).collect();
    let support: Vec<(f64, usize)> = support.into_iter().map(|(v, c, _)| (v, c)).collect();
    let distinct = support.len();
    let (col_min, _) = support[0];
    let (col_max, _) = support[distinct - 1];
    let zero_key = 0i128;
    let zero_count = counts.get(&zero_key).copied().unwrap_or(0);
    let zero_share = zero_count as f64 / n as f64;
    let canonical = CANONICAL_SCALES
        .iter()
        .any(|&(lo, hi)| col_min == lo && col_max == hi);
    // Example rows for candidate values only (count >= MIN_PILE):
    // first few and last row index, so the implicated scope is
    // retrievable from the report.
    let candidate_keys: FxHashSet<i128> = counts
        .iter()
        .filter(|(_, &c)| c >= MIN_PILE)
        .map(|(&k, _)| k)
        .collect();
    // No value repeats enough to pile, which is every continuous column.
    if candidate_keys.is_empty() {
        return Vec::new();
    }
    // All evaluated values, sorted once: bulk quartiles for any
    // candidate are read off this array with the pile's own run
    // skipped, instead of re-sorting the bulk per candidate.
    let mut sorted_vals: Vec<f64> = entries.iter().map(|&(_, _, x)| x).collect();
    sorted_vals.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let mut rows_of: FxHashMap<i128, (Vec<usize>, usize)> = FxHashMap::default();
    for &(r, key, _) in &entries {
        if candidate_keys.contains(&key) {
            let e = rows_of.entry(key).or_default();
            if e.0.len() < 10 {
                e.0.push(r);
            }
            e.1 = r;
        }
    }

    let mut emitted: Vec<Finding> = Vec::new();
    // The caller computes the local baseline (median count of the
    // nearest distinct values, over the same window the selection
    // test used) so the evidence reports exactly the comparison
    // that fired.
    let emit = |kind: &str,
                idx: usize,
                baseline: f64,
                window_len: usize,
                below_med: f64,
                above_med: f64|
     -> Option<Finding> {
        let (v, c) = support[idx];
        let key = support_keys[idx];
        let (examples, last_row) = rows_of.get(&key).cloned().unwrap_or_default();
        // Bulk: every value except the pile's own.
        let (bmed, biqr) = bulk_quartiles(&sorted_vals, v, c);
        // Nearest distinct value inside the support.
        let (neighbour_value, neighbour_count) = match kind {
            "minimum" => (support[idx + 1].0, support[idx + 1].1),
            _ => (support[idx - 1].0, support[idx - 1].1),
        };
        let ratio = c as f64 / baseline.max(1.0);
        let share = c as f64 / n as f64;
        let gap = match kind {
            "maximum" => v - support[idx - 1].0,
            "minimum" => support[idx + 1].0 - v,
            _ => 0.0,
        };
        let first_row = examples.first().copied().unwrap_or(0);
        let (claim, interpretation) = match kind {
            "maximum" => (
                format!(
                    "column {} piles {} values ({:.1}% of {} evaluated rows) at its maximum, {}: the nearest lower value, {}, occurs {} times, and the median count among the {} nearest lower values is {} — the pile is {:.1}x that local baseline; the rest of the column spans {} to {} over {} distinct values and is 0 on {:.1}% of evaluated rows",
                    table.names[i], c, 100.0 * share, n, fmt_num(v),
                    fmt_num(neighbour_value), neighbour_count,
                    window_len, fmt_num(baseline), ratio,
                    fmt_num(col_min), fmt_num(support[idx - 1].0), distinct - 1,
                    100.0 * zero_share,
                ),
                format!(
                    "the pile-up is the observation; a recording cap at {} (top-coding) produces this shape, and so does a genuine upper bound of the measured quantity — the profile cannot distinguish them. Check the source before treating {} as an exact value; if it is a cap, the recorded value is a lower bound on the true values",
                    fmt_num(v), fmt_num(v),
                ),
            ),
            "minimum" => (
                format!(
                    "column {} piles {} values ({:.1}% of {} evaluated rows) at its minimum, {}: the nearest higher value, {}, occurs {} times, and the median count among the {} nearest higher values is {} — the pile is {:.1}x that local baseline; the rest of the column spans {} to {} over {} distinct values and is 0 on {:.1}% of evaluated rows",
                    table.names[i], c, 100.0 * share, n, fmt_num(v),
                    fmt_num(neighbour_value), neighbour_count,
                    window_len, fmt_num(baseline), ratio,
                    fmt_num(support[idx + 1].0), fmt_num(col_max), distinct - 1,
                    100.0 * zero_share,
                ),
                format!(
                    "the pile-up is the observation; a recording floor at {} (a sensor floor, a detection limit, or left-censoring) produces this shape, and so does a genuine lower bound of the measured quantity — the profile cannot distinguish them. Check the source before treating {} as an exact value; whether this value can occur for the measured quantity depends on its units and domain, which the profile does not know",
                    fmt_num(v), fmt_num(v),
                ),
            ),
            _ => (
                format!(
                    "column {} piles {} values ({:.1}% of {} evaluated rows) at the interior value {}: the column is 0 on {:.1}% of evaluated rows, and among its {} nonzero values the median counts of the nearest distinct values are {} on the low side and {} on the high side — the pile is {:.1}x the larger local baseline",
                    table.names[i], c, 100.0 * share, n, fmt_num(v),
                    100.0 * zero_share, n - zero_count,
                    fmt_num(below_med), fmt_num(above_med), ratio,
                ),
                "a repeated exact amount far above the local mass of a zero-inflated column: consistent with a coded, default, or capped amount written by the recording process. The pile-up is the observation; it is not, by itself, evidence of any particular cause".to_string(),
            ),
        };
        let score = (0.5 + 0.08 * ratio.ln()).clamp(0.5, 0.9);
        let mut metrics = BTreeMap::from([
                ("boundary".into(), json!(kind)),
                ("value".into(), json!(v)),
                ("count".into(), json!(c)),
                ("share".into(), json!(share)),
                ("n".into(), json!(n)),
                ("population_rows".into(), json!(table.n)),
                ("null_rows".into(), json!(table.n - n)),
                ("distinct_values".into(), json!(distinct)),
                ("bulk_distinct_values".into(), json!(distinct - 1)),
                (
                    "bulk_min".into(),
                    json!(if kind == "minimum" { support[1].0 } else { col_min }),
                ),
                (
                    "bulk_max".into(),
                    json!(if kind == "maximum" {
                        support[distinct - 2].0
                    } else {
                        col_max
                    }),
                ),
                ("bulk_median".into(), json!(bmed)),
                ("bulk_iqr".into(), json!(biqr)),
                ("neighbour_value".into(), json!(neighbour_value)),
                ("neighbour_count".into(), json!(neighbour_count)),
                ("neighbour_baseline".into(), json!(baseline)),
                ("neighbour_window".into(), json!(window_len)),
                ("dominance_ratio".into(), json!(ratio)),
                ("gap_to_neighbour".into(), json!(gap)),
                ("zero_count".into(), json!(zero_count)),
                ("zero_share".into(), json!(zero_share)),
                ("example_rows".into(), json!(examples)),
                ("first_row".into(), json!(first_row)),
                ("last_row".into(), json!(last_row)),
                ("row_sampled".into(), json!(false)),
                (
                    "method".into(),
                    json!("exact value-count scan: a boundary value occurring >= 10 times (an interior mass point in a zero-inflated column: >= 20 times) and >= 4x both the median count of its nearest distinct neighbours and the count its two nearest values extrapolate to (an interior value must dominate the median count on each side of it separately); a zero pile must also be isolated from the next value by >= 1 bulk IQR; piles at the bounds of a canonical bounded scale (0-1, 0-100, 1-5, ...) are not reported"),
                ),
        ]);
        if kind == "interior" {
            metrics.insert("below_baseline".into(), json!(below_med));
            metrics.insert("above_baseline".into(), json!(above_med));
        }
        Some(Finding::new(
            Pattern::BoundaryMass,
            BTreeMap::from([("column".into(), json!(table.names[i]))]),
            claim,
            EvidenceBasis::Measured,
            score,
            metrics,
            Some(interpretation),
            Method::new(
                "boundary_mass",
                "boundary_mass_scan",
                "exact value-count scan with a local-median dominance rule (onceover v0.1)",
            ),
        ))
    };

    // Boundary candidates: maximum (last index), then minimum.
    for (kind, idx) in [("maximum", distinct - 1), ("minimum", 0)] {
        if emitted.len() >= MAX_PER_COLUMN {
            break;
        }
        let (v, c) = support[idx];
        if c < MIN_PILE || n - c < MIN_BULK {
            continue;
        }
        if canonical {
            continue; // the pile sits at the scale's own bound
        }
        // Local baseline for the dominance test.
        let window: Vec<usize> = if kind == "maximum" {
            let lo = idx.saturating_sub(NEIGHBOURS);
            support[lo..idx].iter().map(|&(_, c)| c).collect()
        } else {
            let hi = (idx + 1 + NEIGHBOURS).min(distinct);
            support[idx + 1..hi].iter().map(|&(_, c)| c).collect()
        };
        let baseline = median_usize(&window);
        if (c as f64) < DOMINANCE * baseline.max(1.0) {
            continue;
        }
        // Trend check: a count distribution that rises toward the
        // boundary (1 contact: 17544 rows, 2: 12505, 3: 5521) beats
        // the median of its thin far neighbours without breaking its
        // own trend. The pile must also dominate the count the two
        // nearest values extrapolate to at the boundary. A pile set
        // apart from them by a wider gap than the one between them
        // (a -999 code below 0..100) does not continue their trend,
        // so the check applies only to a pile on their grid.
        let ((v1, n1), (v2, n2)) = if kind == "maximum" {
            (support[idx - 1], support[idx - 2])
        } else {
            (support[idx + 1], support[idx + 2])
        };
        let on_grid = (v - v1).abs() <= TREND_GAP * (v1 - v2).abs();
        // The ratio of two small counts is noise (hours per week: 98
        // on 14 rows, 97 on 3), so the slope is used only when the
        // second value is counted TREND_MIN_COUNT times; otherwise the
        // pile is compared with its nearest value alone.
        let slope = if n2 >= TREND_MIN_COUNT {
            (n1 as f64 / n2 as f64).max(1.0)
        } else {
            1.0
        };
        let trend = n1 as f64 * slope;
        if on_grid && (c as f64) < DOMINANCE * trend {
            continue;
        }
        if v == 0.0 {
            // A zero pile is ordinary zero inflation unless it is
            // also isolated from the rest of the support.
            let (_, biqr) = bulk_quartiles(&sorted_vals, 0.0, c);
            let gap = if kind == "maximum" {
                v - support[idx - 1].0
            } else {
                support[idx + 1].0 - v
            };
            if gap < ZERO_GAP_IQR * biqr && !(biqr == 0.0 && gap > 0.0) {
                continue;
            }
        }
        if let Some(f) = emit(kind, idx, baseline, window.len(), 0.0, 0.0) {
            emitted.push(f);
        }
    }

    // Interior mass points, only under zero inflation: a repeated
    // exact nonzero amount far above the local mass of the nonzero
    // sub-distribution.
    if zero_share >= ZERO_INFLATION_SHARE && emitted.len() < MAX_PER_COLUMN {
        let nonzero: Vec<(usize, f64, usize)> = support
            .iter()
            .enumerate()
            .filter(|&(_, &(v, _))| v != 0.0)
            .map(|(idx, &(v, c))| (idx, v, c))
            .collect();
        if nonzero.len() >= MIN_DISTINCT {
            let mut spikes: Vec<(usize, f64, usize, f64, f64)> = Vec::new();
            for w in 0..nonzero.len() {
                let (idx, _v, c) = nonzero[w];
                if idx == 0 || idx == distinct - 1 {
                    continue; // the support boundary: handled above
                }
                if w == 0 || w == nonzero.len() - 1 {
                    continue; // the nonzero support's own edges are
                              // boundary questions, not interior ones
                }
                if c < MIN_INTERIOR_PILE {
                    continue;
                }
                let lo = w.saturating_sub(NEIGHBOURS);
                let hi = (w + 1 + NEIGHBOURS).min(nonzero.len());
                let below: Vec<usize> = nonzero[lo..w].iter().map(|&(_, _, c)| c).collect();
                let above: Vec<usize> = nonzero[w + 1..hi].iter().map(|&(_, _, c)| c).collect();
                let below_med = median_usize(&below);
                let above_med = median_usize(&above);
                // Two-sided gate: the pile must dominate the local
                // mass on EACH side separately. A one-sided window
                // median also fires all along a monotone decline —
                // an ordinary count distribution (a zero-inflated
                // contacts column declines 2772, 2106, 1142, ...:
                // every low value beats the median of its thinner
                // upper neighbours) — while a genuine mass point
                // stands out from both directions.
                let baseline = below_med.max(above_med);
                if (c as f64) >= DOMINANCE * baseline.max(1.0) {
                    spikes.push((
                        idx,
                        baseline,
                        below.len() + above.len(),
                        below_med,
                        above_med,
                    ));
                }
            }
            // Largest first, deterministic on ties by value.
            spikes.sort_by(|&a, &b| {
                support[b.0]
                    .1
                    .cmp(&support[a.0].1)
                    .then(support[a.0].0.partial_cmp(&support[b.0].0).unwrap())
            });
            for (idx, baseline, window_len, below_med, above_med) in spikes {
                if emitted.len() >= MAX_PER_COLUMN {
                    break;
                }
                if let Some(f) = emit("interior", idx, baseline, window_len, below_med, above_med) {
                    emitted.push(f);
                }
            }
        }
    }
    emitted
}

fn median_usize(counts: &[usize]) -> f64 {
    if counts.is_empty() {
        return 0.0;
    }
    let mut sorted = counts.to_vec();
    sorted.sort_unstable();
    let m = sorted.len() / 2;
    if sorted.len() % 2 == 1 {
        sorted[m] as f64
    } else {
        (sorted[m - 1] + sorted[m]) as f64 / 2.0
    }
}

/// (median, IQR) of the bulk — every value in `sorted` except
/// the pile's own `pile_count` copies of `pile` — with quartiles
/// by linear interpolation (type-7), as the sentinel fence
/// computes. The pile's copies form one contiguous run in the
/// sorted array, so the bulk's order statistics are the array's
/// own, shifted past the run.
fn bulk_quartiles(sorted: &[f64], pile: f64, pile_count: usize) -> (f64, f64) {
    let start = sorted.partition_point(|&x| x < pile);
    let m = sorted.len() - pile_count;
    if m == 0 {
        return (f64::NAN, f64::NAN);
    }
    let at = |k: usize| -> f64 {
        if k < start {
            sorted[k]
        } else {
            sorted[k + pile_count]
        }
    };
    let q = |p: f64| -> f64 {
        let idx = p * (m - 1) as f64;
        let lo = idx.floor() as usize;
        let hi = (lo + 1).min(m - 1);
        at(lo) + (at(hi) - at(lo)) * (idx - lo as f64)
    };
    let (q1, med, q3) = (q(0.25), q(0.5), q(0.75));
    (med, q3 - q1)
}

pub(crate) fn fmt_num(v: f64) -> String {
    if v == v.trunc() && v.abs() < 1e15 {
        format!("{}", v as i64)
    } else {
        let s = format!("{:.4}", v);
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use onceover_core::extract;
    use polars::prelude::*;

    fn scan(col: Vec<Option<f64>>) -> Vec<Finding> {
        let df = df! { "x" => col }.unwrap();
        let table = extract(&df);
        boundary_mass(&table)
    }

    #[test]
    fn top_coded_maximum_fires_with_exact_count() {
        // 2,000 bulk values spread thin, 100 piled at the cap.
        let mut vals: Vec<Option<f64>> = (0..2000)
            .map(|k| Some(100.0 + (k % 500) as f64 * 0.37))
            .collect();
        vals.extend((0..100).map(|_| Some(99999.0)));
        let findings = scan(vals);
        assert_eq!(findings.len(), 1);
        let f = &findings[0];
        assert!(f.claim.contains("piles 100 values"), "{}", f.claim);
        assert!(f.claim.contains("at its maximum, 99999"), "{}", f.claim);
        let m = &f.evidence[0].metrics;
        assert_eq!(m["count"], json!(100));
        assert_eq!(m["value"], json!(99999.0));
    }

    #[test]
    fn smooth_scores_reaching_100_stay_quiet() {
        // Integer scores 0..=100 with a smooth mound: neighbouring
        // values carry comparable counts.
        let mut vals: Vec<Option<f64>> = Vec::new();
        for score in 0..=100i32 {
            let count = (200 - (score - 70).abs().max(0)) as usize;
            vals.extend((0..count).map(|_| Some(score as f64)));
        }
        let findings = scan(vals);
        assert!(
            findings.is_empty(),
            "{:?}",
            findings.iter().map(|f| &f.claim).collect::<Vec<_>>()
        );
    }

    #[test]
    fn ordinary_zero_inflation_stays_quiet() {
        // 60% zeros, the rest continuous positives approaching 0.
        let mut vals: Vec<Option<f64>> = (0..1200).map(|_| Some(0.0)).collect();
        vals.extend((0..800).map(|k| Some(0.01 + (k % 400) as f64 * 0.613)));
        let findings = scan(vals);
        assert!(findings.is_empty());
    }

    #[test]
    fn constant_and_narrow_columns_stay_quiet() {
        let findings = scan((0..500).map(|_| Some(7.0)).collect());
        assert!(findings.is_empty());
        let findings = scan((0..500).map(|k| Some((k % 6) as f64)).collect());
        assert!(findings.is_empty());
    }
}
