//! Subset-conditional surprise: individual values that are extreme
//! relative to the bulk of their column, or relative to the bulk of a
//! subset defined by one categorical column (issue #31).
//!
//! The corpus motivation: profilers find structures (dependencies,
//! rules) but do not isolate the surprising cases inside them — a
//! 455-year-old patient in a screening table where 99.97% of values
//! are <= 94, or a 75-year-old among pregnant patients whose other
//! ages are <= 42. GritBot's published method is the reference shape:
//! report the value, the subset, the contrasting bulk, and how
//! isolated the value is.
//!
//! Method (v1, numeric targets): a value on one side of a
//! distribution is surprising when it lies beyond the ordinary
//! Tukey fence (Q3 + 1.5 * IQR) of the remaining values and it is
//! isolated — the gap between it and the bulk's edge is at least
//! `gap_ratio` times the central spread (p90 - p10) of the
//! remaining values.
//! A small cluster of adjacent extremes masks itself under a
//! nearest-neighbour gap, so cluster sizes up to `max_per_side` are
//! tested against the bulk as a unit. The same test runs
//! globally per column and within each level of each eligible
//! categorical column; a subset extreme already reported globally
//! (same row) is not reported twice.
//!
//! The categorical analogue (issue #68) mirrors the shape for
//! categorical targets: within a context — a conjunction of up to
//! three condition levels — one level of the target holds at
//! least `min_dominant_share` of the rows, and the few rows that
//! break the pattern are isolated. Contexts are searched
//! levelwise: single levels for every eligible condition column,
//! then pairs and triples over the columns whose single levels
//! come closest to the bar for that target. Candidates are
//! ranked by a binomial significance (the dominant level's
//! global rate against the context's count), capped per target,
//! and a row already isolated for a target is not reported twice.
//!
//! A default run adds one requirement (issue #317, phase 3): every
//! level a statement's breaker rows carry must be rare in the
//! target column overall — at or below `MAX_RARE_SHARE` of the
//! column's values, the share the content pass uses for a rare
//! label. A level that is common overall is ordinary, however
//! thin the context that isolates it. The pipeline sets
//! `require_rare_breakers` for default runs; naming the outliers
//! detector explicitly states the statements as before, and the
//! coverage detail counts the statements the requirement withheld.

use onceover_core::{TypedCol, TypedTable};
use onceover_report::{EvidenceBasis, Finding, Method, Pattern};
use rayon::prelude::*;
use serde_json::json;
use std::collections::BTreeMap;

#[derive(Clone, Debug)]
pub struct SurpriseConfig {
    /// Minimum non-null values for a column to be scanned globally.
    pub min_rows: usize,
    /// Minimum values of the target inside a subset level.
    pub min_subset_rows: usize,
    /// Maximum distinct levels for a conditioning column.
    pub max_condition_levels: usize,
    /// Maximum conditioning columns tried per target.
    pub max_conditions: usize,
    /// Tukey fence multiplier (sanity gate).
    pub fence_iqr_mult: f64,
    /// Isolation gap, as a multiple of the remainder's p90-p10 spread.
    pub gap_ratio: f64,
    /// Extremes peeled per side per (target, subset).
    pub max_per_side: usize,
    /// Findings cap for the pass.
    pub max_findings: usize,
    /// Categorical: minimum dominant-level share inside a context.
    pub min_dominant_share: f64,
    /// Categorical: maximum pattern-breaking rows per finding.
    pub max_breakers: usize,
    /// Categorical: maximum conditions in a context.
    pub max_context_conditions: usize,
    /// Categorical: condition columns carried into pair/triple
    /// contexts, ranked by their best single-level share.
    pub max_deep_conditions: usize,
    /// Categorical: pair contexts kept for triple extension.
    pub context_beam: usize,
    /// Categorical: minimum share for a pair context to be
    /// extended to a triple.
    pub deep_share_floor: f64,
    /// Categorical: require every level a statement's breaker
    /// rows carry to be rare in the target column overall (share
    /// at most `MAX_RARE_SHARE`). The pipeline sets this for
    /// default runs; explicit selection of the outliers detector
    /// leaves it off.
    pub require_rare_breakers: bool,
    /// Work budget for the categorical search, in approximate
    /// row visits and bitset words (row codes are built once per
    /// column, then each context costs its bitset words). The
    /// search stops at the next context boundary when the budget
    /// is exhausted and reports capped coverage; it never turns a
    /// truncated search into a clean negative (issue #437).
    pub work_budget: u64,
    /// Cooperative deadline (issue #117, stage 2), polled before
    /// each numeric target and at categorical context boundaries:
    /// a numeric target is either scanned whole or not started,
    /// and the coverage detail states how much of each scan was
    /// completed.
    pub deadline: crate::deadline::Deadline,
}

impl Default for SurpriseConfig {
    fn default() -> Self {
        Self {
            min_rows: 50,
            min_subset_rows: 30,
            max_condition_levels: 32,
            max_conditions: 8,
            fence_iqr_mult: 1.5,
            gap_ratio: 1.0,
            max_per_side: 3,
            max_findings: 20,
            min_dominant_share: 0.99,
            max_breakers: 3,
            max_context_conditions: 3,
            max_deep_conditions: 12,
            context_beam: 128,
            deep_share_floor: 0.95,
            require_rare_breakers: false,
            // Same order as the slices, model-failure and views
            // searches: enough for ordinary tables, bounded on
            // the wide categorical frames that used to take
            // minutes in this pass (#437).
            work_budget: 300_000_000,
            deadline: crate::deadline::Deadline::none(),
        }
    }
}

#[derive(Clone, Debug)]
struct Extreme {
    row: usize,
    value: f64,
    /// Nearest remaining value on the same side (the bulk's edge).
    bulk_edge: f64,
    gap: f64,
    spread: f64,
    /// Share of all values in the scope that lie on the bulk side.
    bulk_share: f64,
}

/// Test the top-`k` values of `sorted` (ascending) as an extreme
/// cluster against the remaining bulk; `high` selects the side.
/// Returns the cluster when every member lies beyond the bulk's
/// Tukey fence and the cluster's inner edge is isolated from the
/// bulk by at least `gap_ratio` times the bulk's central spread.
fn test_cluster(
    sorted: &[(f64, usize)],
    k: usize,
    high: bool,
    cfg: &SurpriseConfig,
) -> Option<Vec<Extreme>> {
    let n = sorted.len();
    if k == 0 || k >= n {
        return None;
    }
    let (cluster, bulk) = if high {
        (&sorted[n - k..], &sorted[..n - k])
    } else {
        (&sorted[..k], &sorted[k..])
    };
    let q1 = crate::dep::quantile_sorted_pairs(bulk, 0.25);
    let q3 = crate::dep::quantile_sorted_pairs(bulk, 0.75);
    let iqr = q3 - q1;
    let spread = crate::dep::quantile_sorted_pairs(bulk, 0.90)
        - crate::dep::quantile_sorted_pairs(bulk, 0.10);
    if spread <= 0.0 {
        return None;
    }
    let inner = if high {
        cluster[0].0
    } else {
        cluster[cluster.len() - 1].0
    };
    let bulk_edge = if high {
        bulk[bulk.len() - 1].0
    } else {
        bulk[0].0
    };
    let (beyond_fence, gap) = if high {
        (inner > q3 + cfg.fence_iqr_mult * iqr, inner - bulk_edge)
    } else {
        (inner < q1 - cfg.fence_iqr_mult * iqr, bulk_edge - inner)
    };
    if !beyond_fence || gap < cfg.gap_ratio * spread {
        return None;
    }
    let bulk_share = bulk.len() as f64 / n as f64;
    let mut members: Vec<Extreme> = cluster
        .iter()
        .map(|&(value, row)| Extreme {
            row,
            value,
            bulk_edge,
            gap,
            spread,
            bulk_share,
        })
        .collect();
    if high {
        members.reverse(); // most extreme first
    }
    Some(members)
}

/// Find surprising extremes on one side of `vals` (value, row).
/// Cluster sizes from `max_per_side` down to 1 are tried in order:
/// adjacent extremes mask each other under a nearest-neighbour gap,
/// so the cluster is tested against the bulk as a unit.
#[cfg(test)]
fn peel_side(
    vals: &[(f64, usize)],
    high: bool,
    min_n: usize,
    cfg: &SurpriseConfig,
) -> Vec<Extreme> {
    let mut sorted = vals.to_vec();
    sorted.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    peel_presorted(&sorted, high, min_n, cfg)
}

/// Reuse one value order for the IQR, both tails and every subset.
fn peel_presorted(
    sorted: &[(f64, usize)],
    high: bool,
    min_n: usize,
    cfg: &SurpriseConfig,
) -> Vec<Extreme> {
    if sorted.len() < min_n.max(10) {
        return Vec::new();
    }
    let raw = peel_sorted(sorted, high, min_n, cfg, cfg.gap_ratio);
    if raw.is_empty() || !sorted.iter().all(|(v, _)| *v > 0.0) {
        return raw;
    }
    // Dual-scale guard: skewed positive columns (assays, money)
    // produce raw-scale isolation gaps in their ordinary tail. The
    // extreme must also be isolated on the log scale, at half the
    // gap bar, before it is reported.
    let logged: Vec<(f64, usize)> = sorted.iter().map(|(v, r)| (v.ln(), *r)).collect();
    let log_hits = peel_sorted(&logged, high, min_n, cfg, cfg.gap_ratio * 0.5);
    let top_row = raw[0].row;
    if log_hits.iter().any(|e| e.row == top_row) {
        raw
    } else {
        Vec::new()
    }
}

fn peel_sorted(
    sorted: &[(f64, usize)],
    high: bool,
    min_n: usize,
    cfg: &SurpriseConfig,
    gap_ratio: f64,
) -> Vec<Extreme> {
    let max_k = cfg
        .max_per_side
        .min(sorted.len().saturating_sub(min_n.max(10)) + 1)
        .max(1);
    let mut local = cfg.clone();
    local.gap_ratio = gap_ratio;
    for k in (1..=max_k).rev() {
        if let Some(m) = test_cluster(sorted, k, high, &local) {
            return m;
        }
    }
    Vec::new()
}

fn column_values(table: &TypedTable, col: usize) -> Vec<(f64, usize)> {
    let mut out = Vec::new();
    match &table.cols[col] {
        TypedCol::I64 { vals } => {
            for r in 0..table.n {
                if let Some(Some(v)) = vals.get(r) {
                    out.push((v as f64, r));
                }
            }
        }
        TypedCol::U64 { vals } => {
            for r in 0..table.n {
                if let Some(Some(v)) = vals.get(r) {
                    out.push((v as f64, r));
                }
            }
        }
        TypedCol::F64 { vals } => {
            for r in 0..table.n {
                if let Some(Some(v)) = vals.get(r) {
                    if v.is_finite() {
                        out.push((v, r));
                    }
                }
            }
        }
        _ => {}
    }
    out
}

/// The chance of at least `cluster` values at or beyond a cluster's
/// innermost extreme when the fitted tail expects `expected` there: a
/// Poisson tail, P(N >= m) = P(m, expected) for the regularised lower
/// incomplete gamma.
fn cluster_probability(cluster: usize, expected: f64) -> f64 {
    if cluster == 0 {
        return 1.0;
    }
    crate::dep::gamma_p(cluster as f64, expected)
}

/// A sharp lower bound: the column's minimum, when the values pile up
/// against it. Over the bottom decile's range, the lowest tenth holds
/// at least 5% of the decile's values (a floor with its density at
/// the minimum holds about 10%; a lognormal's thinning lower tail
/// holds far less).
fn lower_bound(values: &[f64]) -> Option<f64> {
    let mut v: Vec<f64> = values.iter().copied().filter(|x| x.is_finite()).collect();
    if v.len() < 200 {
        return None;
    }
    v.sort_by(f64::total_cmp);
    let lo = v[0];
    let q10 = v[v.len() / 10];
    if q10 <= lo {
        // A tenth of the values or more sit at the minimum itself.
        return Some(lo);
    }
    let cut = lo + (q10 - lo) / 10.0;
    let near = v.partition_point(|x| *x <= cut);
    let decile = v.partition_point(|x| *x <= q10);
    (near as f64 >= 0.05 * decile as f64).then_some(lo)
}

/// The column's power-law upper tail, stated in place of a high-side
/// whole-column extreme statement, when the Hill fit is heavy and
/// stable and the fitted tail makes the statement's cluster (its
/// count at or beyond its innermost extreme) a plausible draw.
fn tail_restatement(table: &TypedTable, f: &Finding) -> Option<Finding> {
    let ev = f.evidence.first()?;
    if ev.metrics.get("side").and_then(|v| v.as_str()) != Some("high")
        || ev.metrics.contains_key("condition_column")
        || f.subject.columns.len() != 1
    {
        return None;
    }
    let name = f.subject.columns[0].clone();
    let ci = table.names.iter().position(|n| *n == name)?;
    // The tail is fitted without the statement's own rows, so a
    // planted or mistyped cluster cannot make the tail look heavy
    // enough to explain itself.
    let flagged: std::collections::BTreeSet<u64> = ev
        .metrics
        .get("extreme_rows")?
        .as_array()?
        .iter()
        .filter_map(|v| v.as_u64())
        .collect();
    let values: Vec<f64> = column_values(table, ci)
        .into_iter()
        .filter(|(_, r)| !flagged.contains(&(*r as u64)))
        .map(|(v, _)| v)
        .collect();
    let fit = crate::tail_index::upper_tail(&values)?;
    if !fit.heavy() {
        return None;
    }
    let extremes: Vec<f64> = ev
        .metrics
        .get("extreme_values")?
        .as_array()?
        .iter()
        .filter_map(|v| v.as_f64())
        .collect();
    let edge = extremes.iter().copied().fold(f64::INFINITY, f64::min);
    let top = extremes.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let expected = fit.expected_at_least(edge);
    if !edge.is_finite() {
        return None;
    }
    // The chance, under the fitted tail, of at least as many values
    // at or beyond the edge as the statement found (a Poisson count
    // with the fitted expectation). One value against an expectation
    // of 0.1 is unremarkable; three against the same expectation are
    // not draws from that tail.
    let cluster = extremes.len();
    let p_cluster = cluster_probability(cluster, expected);
    if cluster == 0 || p_cluster < 0.05 {
        return None;
    }
    let all: Vec<f64> = column_values(table, ci)
        .into_iter()
        .map(|(v, _)| v)
        .collect();
    let floor = lower_bound(&all);
    let floor_text = floor
        .map(|v| {
            format!(
                ", and its values start sharply at {}, a lower bound",
                crate::fmt_float(v)
            )
        })
        .unwrap_or_default();
    let claim = format!(
        "{name} has an upper tail as heavy as a power law: {}{floor_text}; its largest values, from {} to {}, are expected draws from such a tail rather than a separate cluster",
        fit.describe(),
        crate::fmt_float(edge),
        crate::fmt_float(top),
    );
    let mut metrics = ev.metrics.clone();
    metrics.insert("kind".into(), json!("power_law_tail"));
    metrics.insert("tail_index".into(), json!(fit.alpha));
    metrics.insert("tail_index_by_share".into(), json!(fit.alphas));
    metrics.insert("tail_points".into(), json!(fit.points));
    metrics.insert("tail_threshold".into(), json!(fit.threshold));
    metrics.insert("expected_at_or_beyond".into(), json!(expected));
    metrics.insert("cluster_size".into(), json!(cluster));
    metrics.insert("cluster_probability".into(), json!(p_cluster));
    if let Some(v) = floor {
        metrics.insert("lower_bound".into(), json!(v));
    }
    Some(Finding::new(
        Pattern::ValueConcentration,
        BTreeMap::from([
            ("columns".into(), json!([name])),
            ("column".into(), json!(name)),
        ]),
        claim,
        EvidenceBasis::Estimated,
        0.7,
        metrics,
        Some(
            "estimate high quantiles from the tail (a fitted power law over a threshold), and do not trim these values as errors"
                .into(),
        ),
        Method::new(
            "outliers",
            "hill_tail_index",
            "Hill estimator over the top 1%, 2.5% and 5% of positive values; stated when the 2.5% estimate is at most 2.5, the three agree within a ratio of 1.3, and a Poisson count with the fitted tail's expectation at or beyond the outlier scan's innermost extreme reaches the scan's number of extremes with probability at least 0.05; a lower bound is stated when the lowest tenth of the bottom decile's range holds at least 5% of the decile's values (onceover v0.1)",
        ),
    ))
}

/// Level labels per row for a conditioning column, if eligible.
fn condition_levels(
    table: &TypedTable,
    col: usize,
    cfg: &SurpriseConfig,
) -> Option<Vec<Option<String>>> {
    let distinct_ok = |n: usize| (2..=cfg.max_condition_levels).contains(&n);
    match &table.cols[col] {
        TypedCol::Str { vals } => {
            let mut set = std::collections::BTreeSet::new();
            for s in vals.iter().flatten() {
                set.insert(*s);
                if set.len() > cfg.max_condition_levels {
                    return None;
                }
            }
            if !distinct_ok(set.len()) {
                return None;
            }
            Some(vals.iter().map(|v| v.map(|s| s.to_string())).collect())
        }
        TypedCol::StrOwned { vals } => {
            let mut set = std::collections::BTreeSet::new();
            for s in vals.iter().flatten() {
                set.insert(s.as_str());
                if set.len() > cfg.max_condition_levels {
                    return None;
                }
            }
            if !distinct_ok(set.len()) {
                return None;
            }
            Some(vals.iter().map(|v| v.as_ref().cloned()).collect())
        }
        TypedCol::Bool { vals } => Some(
            vals.iter()
                .map(|v| v.map(|b| if b { "true".into() } else { "false".into() }))
                .collect(),
        ),
        TypedCol::I64 { vals } => {
            let mut set = std::collections::BTreeSet::new();
            for r in 0..table.n {
                if let Some(Some(v)) = vals.get(r) {
                    set.insert(v);
                    if set.len() > cfg.max_condition_levels {
                        return None;
                    }
                }
            }
            if !distinct_ok(set.len()) {
                return None;
            }
            Some(
                (0..table.n)
                    .map(|r| match vals.get(r) {
                        Some(Some(v)) => Some(v.to_string()),
                        _ => None,
                    })
                    .collect(),
            )
        }
        TypedCol::U64 { vals } => {
            let mut set = std::collections::BTreeSet::new();
            for r in 0..table.n {
                if let Some(Some(v)) = vals.get(r) {
                    set.insert(v);
                    if set.len() > cfg.max_condition_levels {
                        return None;
                    }
                }
            }
            if !distinct_ok(set.len()) {
                return None;
            }
            Some(
                (0..table.n)
                    .map(|r| match vals.get(r) {
                        Some(Some(v)) => Some(v.to_string()),
                        _ => None,
                    })
                    .collect(),
            )
        }
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn make_finding(
    target: &str,
    condition: Option<(&str, &str)>,
    scope_rows: usize,
    extremes: &[Extreme],
    high: bool,
    cfg: &SurpriseConfig,
) -> Finding {
    let ex = &extremes[0];
    let n_extreme = extremes.len();
    let rows_list: Vec<usize> = extremes.iter().map(|e| e.row).collect();
    let values_list: Vec<f64> = extremes.iter().map(|e| e.value).collect();
    let pct = ex.bulk_share * 100.0;
    let (cluster_min, cluster_max) = extremes
        .iter()
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(min, max), e| {
            (min.min(e.value), max.max(e.value))
        });
    let cluster_edge = if high { cluster_min } else { cluster_max };
    let claim = match (condition, n_extreme) {
        (None, 1) => format!(
            "{} reaches {} — isolated from the rest of the column: {:.2}% of values are {} {}, and the gap of {} is {:.1}x the central spread (p90-p10 = {}) of the remainder",
            target,
            crate::fmt_float(ex.value),
            pct,
            if high { "<=" } else { ">=" },
            crate::fmt_float(ex.bulk_edge),
            crate::fmt_float(ex.gap),
            ex.gap / ex.spread,
            crate::fmt_float(ex.spread),
        ),
        (None, _) => format!(
            "{} has an isolated {} cluster of {} values from {} to {}; its inner edge at {} is separated from the column remainder edge at {} by {} ({:.1}x the remainder's central spread, p90-p10 = {}); {:.2}% of values are {} {}",
            target,
            if high { "high" } else { "low" },
            n_extreme,
            crate::fmt_float(cluster_min),
            crate::fmt_float(cluster_max),
            crate::fmt_float(cluster_edge),
            crate::fmt_float(ex.bulk_edge),
            crate::fmt_float(ex.gap),
            ex.gap / ex.spread,
            crate::fmt_float(ex.spread),
            pct,
            if high { "<=" } else { ">=" },
            crate::fmt_float(ex.bulk_edge),
        ),
        (Some((cname, cval)), 1) => format!(
            "within {} = {} ({} rows), {} reaches {} — isolated from the rest of the subset: all other values are {} {}, a gap of {} ({:.1}x the subset's central spread, p90-p10 = {})",
            cname,
            cval,
            scope_rows,
            target,
            crate::fmt_float(ex.value),
            if high { "<=" } else { ">=" },
            crate::fmt_float(ex.bulk_edge),
            crate::fmt_float(ex.gap),
            ex.gap / ex.spread,
            crate::fmt_float(ex.spread),
        ),
        (Some((cname, cval)), _) => format!(
            "within {} = {} ({} rows), {} has an isolated {} cluster of {} values from {} to {}; its inner edge at {} is separated from the subset remainder edge at {} by {} ({:.1}x the remainder's central spread, p90-p10 = {}); all remaining values are {} {}",
            cname,
            cval,
            scope_rows,
            target,
            if high { "high" } else { "low" },
            n_extreme,
            crate::fmt_float(cluster_min),
            crate::fmt_float(cluster_max),
            crate::fmt_float(cluster_edge),
            crate::fmt_float(ex.bulk_edge),
            crate::fmt_float(ex.gap),
            ex.gap / ex.spread,
            crate::fmt_float(ex.spread),
            if high { "<=" } else { ">=" },
            crate::fmt_float(ex.bulk_edge),
        ),
    };
    let mut params: BTreeMap<String, serde_json::Value> = BTreeMap::new();
    let mut cols = vec![target.to_string()];
    if let Some((cname, _)) = condition {
        cols.push(cname.to_string());
    }
    params.insert("columns".into(), json!(cols));
    params.insert("column".into(), json!(target));
    if let Some((cname, cval)) = condition {
        params.insert("condition_column".into(), json!(cname));
        params.insert("condition_value".into(), json!(cval));
    }
    let mut metrics: BTreeMap<String, serde_json::Value> = BTreeMap::new();
    metrics.insert("n".into(), json!(scope_rows));
    metrics.insert("extreme_count".into(), json!(n_extreme));
    metrics.insert("extreme_rows".into(), json!(rows_list));
    metrics.insert("extreme_values".into(), json!(values_list));
    metrics.insert("bulk_edge".into(), json!(ex.bulk_edge));
    metrics.insert("gap".into(), json!(ex.gap));
    metrics.insert("central_spread_p90_p10".into(), json!(ex.spread));
    metrics.insert("gap_ratio".into(), json!(ex.gap / ex.spread));
    metrics.insert("side".into(), json!(if high { "high" } else { "low" }));
    let score = (0.55 + 0.1 * (ex.gap / ex.spread).min(3.0)).min(0.9);
    let _ = cfg;
    Finding::new(
        Pattern::ExtremeValue,
        params,
        claim,
        EvidenceBasis::Measured,
        score,
        metrics,
        Some(
            "verify the flagged rows at the source; an isolated value is often a unit, entry, or coding error"
                .into(),
        ),
        Method::new(
            "outliers",
            "robust isolation gap vs the subset bulk",
            "onceover subset-conditional surprise v1 (issue #31)",
        ),
    )
}

// ---------------------------------------------------------------------
// Categorical surprises (issue #68): a value contradicting its
// context's near-universal pattern.
// ---------------------------------------------------------------------

/// A level counts as rare in its column overall at or below this
/// share of the column's values — the bar the content pass uses
/// for a rare label (MAX_RARE_SHARE in onceover-deps' content.rs).
const MAX_RARE_SHARE: f64 = 0.01;

/// Per-row level codes and labels for one eligible column
/// (2..=max_condition_levels distinct non-null levels).
pub(crate) struct Coded {
    pub(crate) codes: Vec<Option<u32>>,
    pub(crate) labels: Vec<String>,
}

pub(crate) fn code_column(table: &TypedTable, col: usize, cfg: &SurpriseConfig) -> Option<Coded> {
    let raw = condition_levels(table, col, cfg)?;
    let mut labels: Vec<String> = Vec::new();
    let mut index: BTreeMap<String, u32> = BTreeMap::new();
    for v in raw.iter().flatten() {
        if !index.contains_key(v) {
            index.insert(v.clone(), labels.len() as u32);
            labels.push(v.clone());
        }
    }
    if !(2..=cfg.max_condition_levels).contains(&labels.len()) {
        return None;
    }
    let codes = raw.iter().map(|v| v.as_ref().map(|s| index[s])).collect();
    Some(Coded { codes, labels })
}

/// Build every level's bitset in one row pass. The old
/// per-(column, level) scan rebuilt the same bitsets for every
/// target; they are target-independent and are now cached for the
/// whole categorical search (issue #437).
fn bitsets_for_column(codes: &[Option<u32>], levels: usize, words: usize) -> Vec<Vec<u64>> {
    let mut bits = vec![vec![0u64; words]; levels];
    for (r, code) in codes.iter().enumerate() {
        if let Some(level) = *code {
            bits[level as usize][r / 64] |= 1u64 << (r % 64);
        }
    }
    bits
}

/// Deterministic work meter for the categorical search. Charges
/// happen at row-code construction and context boundaries, so a
/// stop always leaves a prefix of the enumeration examined.
#[derive(Clone, Debug)]
struct SurpriseWork {
    budget: u64,
    spent: u64,
    stopped: bool,
    deadline_stopped: bool,
}

impl SurpriseWork {
    fn new(budget: u64) -> Self {
        Self {
            budget,
            spent: 0,
            stopped: false,
            deadline_stopped: false,
        }
    }

    /// Charge one work quantum. Returns false once the search
    /// must stop, before doing the charged work.
    fn charge(&mut self, cost: u64, deadline: &crate::deadline::Deadline) -> bool {
        if self.stopped {
            return false;
        }
        if deadline.exceeded() {
            self.stopped = true;
            self.deadline_stopped = true;
            return false;
        }
        if cost > self.budget.saturating_sub(self.spent) {
            self.stopped = true;
            return false;
        }
        self.spent = self.spent.saturating_add(cost);
        true
    }
}

struct CategoricalOutcome {
    findings: Vec<Finding>,
    targets_total: usize,
    targets_completed: usize,
    targets_partial: usize,
    not_started: usize,
    contexts: usize,
    withheld: usize,
    not_significant: usize,
    work: SurpriseWork,
}

impl CategoricalOutcome {
    fn empty(budget: u64) -> Self {
        Self {
            findings: Vec::new(),
            targets_total: 0,
            targets_completed: 0,
            targets_partial: 0,
            not_started: 0,
            contexts: 0,
            withheld: 0,
            not_significant: 0,
            work: SurpriseWork::new(budget),
        }
    }
}

/// Lanczos log-gamma (ranking-grade accuracy).
fn lgamma(x: f64) -> f64 {
    onceover_core::stats::ln_gamma(x)
}

/// log10 of the binomial survival P(X >= k) for X ~ Bin(n, p):
/// how surprising the dominant count is under the level's
/// global rate.
/// Family-wise error rate of the categorical context search: a
/// context is stated only when its dominant share's binomial tail,
/// against the level's rate in the whole column, is below this rate
/// divided by the number of contexts evaluated.
const CONTEXT_ALPHA: f64 = 0.05;

fn log10_binomial_tail(n: usize, k: usize, p: f64) -> f64 {
    if k == 0 || p <= 0.0 {
        return 0.0;
    }
    if p >= 1.0 {
        return f64::NEG_INFINITY;
    }
    let lg = |x: f64| lgamma(x);
    let log_term = |x: usize| {
        lg((n + 1) as f64) - lg((x + 1) as f64) - lg((n - x + 1) as f64)
            + x as f64 * p.ln()
            + (n - x) as f64 * (1.0 - p).ln()
    };
    let mut max_lt = f64::NEG_INFINITY;
    let mut terms = Vec::with_capacity(n - k + 1);
    for x in k..=n {
        let lt = log_term(x);
        terms.push(lt);
        if lt > max_lt {
            max_lt = lt;
        }
    }
    let s: f64 = terms.iter().map(|lt| (lt - max_lt).exp()).sum();
    (max_lt + s.ln()) / std::f64::consts::LN_10
}

struct CatCandidate {
    target: usize,
    items: Vec<(usize, u32)>,
    dom: u32,
    share: f64,
    subset: usize,
    breakers: Vec<usize>,
    logtail: f64,
}

/// Evaluate one context (bitset of rows) for one target: counts
/// of the target's levels over the context rows where the target
/// is present. Returns (subset, dom code, dominant count,
/// breaker rows) when the context has at least two levels.
fn eval_context(
    ctx: &[u64],
    tcodes: &[Option<u32>],
    nlevels: usize,
) -> Option<(usize, u32, usize, Vec<usize>)> {
    let mut counts = vec![0usize; nlevels];
    let mut present = 0usize;
    for (w, &word) in ctx.iter().enumerate() {
        let mut bits = word;
        while bits != 0 {
            let r = w * 64 + bits.trailing_zeros() as usize;
            bits &= bits - 1;
            if let Some(c) = tcodes.get(r).copied().flatten() {
                counts[c as usize] += 1;
                present += 1;
            }
        }
    }
    if present == 0 || counts.iter().filter(|&&c| c > 0).count() < 2 {
        return None;
    }
    let (dom, &dom_count) = counts.iter().enumerate().max_by_key(|&(_, c)| c).unwrap();
    let mut breakers: Vec<usize> = Vec::new();
    for (w, &word) in ctx.iter().enumerate() {
        let mut bits = word;
        while bits != 0 {
            let r = w * 64 + bits.trailing_zeros() as usize;
            bits &= bits - 1;
            if let Some(c) = tcodes.get(r).copied().flatten() {
                if c as usize != dom {
                    breakers.push(r);
                }
            }
        }
    }
    Some((present, dom as u32, dom_count, breakers))
}

#[allow(clippy::too_many_arguments)]
fn make_categorical_finding(
    table: &TypedTable,
    target: usize,
    tcoded: &Coded,
    ctx_cols: &[(usize, &Coded, u32)],
    cand: &CatCandidate,
) -> Finding {
    let tname = table.names[target].as_str();
    let dom_label = &tcoded.labels[cand.dom as usize];
    let ctx_desc: Vec<String> = ctx_cols
        .iter()
        .map(|(c, coded, lvl)| format!("{} = {}", table.names[*c], coded.labels[*lvl as usize]))
        .collect();
    let breaker_desc: Vec<String> = cand
        .breakers
        .iter()
        .map(|&r| {
            format!(
                "row {} ({} = {})",
                r,
                tname,
                tcoded.labels[tcoded.codes[r].unwrap() as usize]
            )
        })
        .collect();
    let claim = format!(
        "within {} ({} rows), {} is {} in {:.1}% of rows — {} {} {} the pattern: {}",
        ctx_desc.join(" and "),
        cand.subset,
        tname,
        dom_label,
        cand.share * 100.0,
        cand.breakers.len(),
        if cand.breakers.len() == 1 {
            "row"
        } else {
            "rows"
        },
        if cand.breakers.len() == 1 {
            "breaks"
        } else {
            "break"
        },
        breaker_desc.join(", "),
    );
    let mut params: BTreeMap<String, serde_json::Value> = BTreeMap::new();
    let mut cols = vec![tname.to_string()];
    let mut conditions = Vec::new();
    for (c, coded, lvl) in ctx_cols {
        cols.push(table.names[*c].clone());
        conditions.push(json!({
            "column": table.names[*c],
            "value": coded.labels[*lvl as usize],
        }));
    }
    params.insert("columns".into(), json!(cols));
    params.insert("column".into(), json!(tname));
    params.insert("conditions".into(), json!(conditions));
    let mut metrics: BTreeMap<String, serde_json::Value> = BTreeMap::new();
    metrics.insert("n".into(), json!(cand.subset));
    metrics.insert("target".into(), json!(tname));
    metrics.insert(
        "context".into(),
        json!(ctx_cols
            .iter()
            .map(|(c, coded, lvl)| json!({
                "column": table.names[*c],
                "value": coded.labels[*lvl as usize],
            }))
            .collect::<Vec<_>>()),
    );
    metrics.insert("dominant_level".into(), json!(dom_label));
    metrics.insert("dominant_share".into(), json!(cand.share));
    metrics.insert("outlier_count".into(), json!(cand.breakers.len()));
    metrics.insert("outlier_rows".into(), json!(cand.breakers));
    metrics.insert(
        "outlier_values".into(),
        json!(cand
            .breakers
            .iter()
            .map(|&r| tcoded.labels[tcoded.codes[r].unwrap() as usize].clone())
            .collect::<Vec<_>>()),
    );
    metrics.insert("log10_significance".into(), json!(cand.logtail));
    let score = 0.60 + 0.30 * (-cand.logtail / 60.0).min(1.0);
    Finding::new(
        Pattern::CategoricalOutlier,
        params,
        claim,
        EvidenceBasis::Measured,
        score.clamp(0.0, 0.9),
        metrics,
        Some(
            "verify the flagged rows at the source; a value contradicting a near-universal pattern is often a coding or entry error"
                .into(),
        ),
        Method::new(
            "outliers",
            "near-degenerate conditional distribution",
            "onceover subset-conditional surprise v1 (issues #31, #68)",
        ),
    )
}

/// One beam entry in the triple extension: the condition levels
/// chosen so far, their row bitset, the dominant share, and the
/// number of rows covered.
type BeamState = (Vec<(usize, u32)>, Vec<u64>, f64, usize);

fn profile_categorical_surprises(
    table: &TypedTable,
    cfg: &SurpriseConfig,
    finding_budget: usize,
    coded: &[Option<Coded>],
) -> CategoricalOutcome {
    let words = table.n.div_ceil(64);
    let mut work = SurpriseWork::new(cfg.work_budget);
    // Item bitsets depend only on a column's codes, not on the
    // target. Build each column's levels once and share them
    // across every target (issue #437).
    let mut item_bits: Vec<Option<Vec<Vec<u64>>>> = vec![None; table.cols.len()];
    for (col, column) in coded.iter().enumerate() {
        let Some(cc) = column else { continue };
        let build_cost =
            (table.n as u64).saturating_add((cc.labels.len() as u64).saturating_mul(words as u64));
        if !work.charge(build_cost, &cfg.deadline) {
            break;
        }
        item_bits[col] = Some(bitsets_for_column(&cc.codes, cc.labels.len(), words));
    }
    let is_text_target = |i: usize| {
        matches!(
            table.cols[i],
            TypedCol::Str { .. } | TypedCol::StrOwned { .. } | TypedCol::Bool { .. }
        )
    };
    let targets: Vec<usize> = (0..table.cols.len())
        .filter(|&i| coded[i].is_some() && is_text_target(i))
        .collect();
    // A work-cap stop during construction leaves only a prefix
    // of the columns with cached bitsets; that prefix is still a
    // deterministic part of the condition enumeration.
    let conditions: Vec<usize> = (0..table.cols.len())
        .filter(|&i| item_bits[i].is_some())
        .collect();
    let mut candidates: Vec<CatCandidate> = Vec::new();
    let mut contexts_evaluated = 0usize;
    let mut targets_completed = 0usize;
    let mut targets_partial = 0usize;
    let mut not_started = 0usize;
    // Per-target global level counts, kept for the rare-overall
    // requirement at selection time.
    let mut global_counts: Vec<Option<(Vec<usize>, usize)>> = vec![None; table.cols.len()];
    // Intersecting two bitsets and evaluating the result each cost
    // one pass over the bitset words.
    let context_cost = (words as u64).saturating_mul(2);

    'targets: for (at, &t) in targets.iter().enumerate() {
        // Targets run in column order. Stops only happen at row,
        // context or target boundaries, so the examined work is a
        // prefix of that order.
        if !work.charge(0, &cfg.deadline) {
            not_started = targets.len() - at;
            break;
        }
        let tcoded = coded[t].as_ref().unwrap();
        let tlevels = tcoded.labels.len();
        // Global rate of each target level (for significance).
        let mut gcounts = vec![0usize; tlevels];
        let mut gtotal = 0usize;
        for c in tcoded.codes.iter().flatten() {
            gcounts[*c as usize] += 1;
            gtotal += 1;
        }
        if gtotal < cfg.min_subset_rows {
            targets_completed += 1;
            continue;
        }
        global_counts[t] = Some((gcounts.clone(), gtotal));
        let conds: Vec<usize> = conditions.iter().copied().filter(|&c| c != t).collect();
        let consider = |items: Vec<(usize, u32)>, ctx: &[u64], cands: &mut Vec<CatCandidate>| {
            if let Some((subset, dom, dom_count, breakers)) =
                eval_context(ctx, &tcoded.codes, tlevels)
            {
                if subset < cfg.min_subset_rows {
                    return;
                }
                let share = dom_count as f64 / subset as f64;
                if share >= cfg.min_dominant_share
                    && !breakers.is_empty()
                    && breakers.len() <= cfg.max_breakers
                {
                    let p0 = gcounts[dom as usize] as f64 / gtotal as f64;
                    let logtail = log10_binomial_tail(subset, dom_count, p0);
                    cands.push(CatCandidate {
                        target: t,
                        items,
                        dom,
                        share,
                        subset,
                        breakers,
                        logtail,
                    });
                }
            }
        };
        // Level 1: every condition level; record each column's
        // best share for the deep-column ranking.
        let mut best_share = vec![0.0f64; conds.len()];
        for (ci, &c) in conds.iter().enumerate() {
            let cc = coded[c].as_ref().unwrap();
            for lvl in 0..cc.labels.len() as u32 {
                if !work.charge(words as u64, &cfg.deadline) {
                    targets_partial = 1;
                    break 'targets;
                }
                contexts_evaluated += 1;
                let ctx = &item_bits[c].as_ref().unwrap()[lvl as usize];
                if let Some((subset, dom, dom_count, breakers)) =
                    eval_context(ctx, &tcoded.codes, tlevels)
                {
                    if subset < cfg.min_subset_rows {
                        continue;
                    }
                    let share = dom_count as f64 / subset as f64;
                    if share > best_share[ci] {
                        best_share[ci] = share;
                    }
                    if share >= cfg.min_dominant_share
                        && !breakers.is_empty()
                        && breakers.len() <= cfg.max_breakers
                    {
                        let p0 = gcounts[dom as usize] as f64 / gtotal as f64;
                        candidates.push(CatCandidate {
                            target: t,
                            items: vec![(c, lvl)],
                            dom,
                            share,
                            subset,
                            breakers,
                            logtail: log10_binomial_tail(subset, dom_count, p0),
                        });
                    }
                }
            }
        }
        if cfg.max_context_conditions >= 2 {
            // Deep columns: top max_deep_conditions by best share.
            let mut order: Vec<usize> = (0..conds.len()).collect();
            order.sort_by(|&a, &b| {
                best_share[b]
                    .partial_cmp(&best_share[a])
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then(a.cmp(&b))
            });
            order.truncate(cfg.max_deep_conditions);
            order.sort();
            let deep_items: Vec<(usize, u32)> = order
                .iter()
                .flat_map(|&ci| {
                    (0..coded[conds[ci]].as_ref().unwrap().labels.len() as u32)
                        .map(move |lvl| (ci, lvl))
                })
                .collect();
            // Level 2: pairs of items from distinct deep columns.
            let mut beam: Vec<BeamState> = Vec::new();
            let mut scratch = vec![0u64; words];
            for i in 0..deep_items.len() {
                for j in i + 1..deep_items.len() {
                    let (ci, li) = deep_items[i];
                    let (cj, lj) = deep_items[j];
                    if ci == cj {
                        continue;
                    }
                    if !work.charge(context_cost, &cfg.deadline) {
                        targets_partial = 1;
                        break 'targets;
                    }
                    contexts_evaluated += 1;
                    let a = &item_bits[conds[ci]].as_ref().unwrap()[li as usize];
                    let b = &item_bits[conds[cj]].as_ref().unwrap()[lj as usize];
                    for w in 0..words {
                        scratch[w] = a[w] & b[w];
                    }
                    let items = vec![(conds[ci], li), (conds[cj], lj)];
                    if let Some((subset, _, dom_count, brk)) =
                        eval_context(&scratch, &tcoded.codes, tlevels)
                    {
                        if subset >= cfg.min_subset_rows {
                            let share = dom_count as f64 / subset as f64;
                            if share >= cfg.deep_share_floor
                                && !brk.is_empty()
                                && brk.len() <= cfg.max_breakers * 4
                            {
                                beam.push((items.clone(), scratch.clone(), share, subset));
                            }
                        }
                    }
                    consider(items, &scratch, &mut candidates);
                }
            }
            // Level 3: extend the beam with one more deep item.
            if cfg.max_context_conditions >= 3 {
                beam.sort_by(|a, b| {
                    b.2.partial_cmp(&a.2)
                        .unwrap_or(std::cmp::Ordering::Equal)
                        .then(b.3.cmp(&a.3))
                });
                beam.truncate(cfg.context_beam);
                for (items, bits, _, _) in &beam {
                    let used: Vec<usize> = items.iter().map(|(c, _)| *c).collect();
                    for &(ci, lvl) in &deep_items {
                        if used.contains(&conds[ci]) {
                            continue;
                        }
                        if !work.charge(context_cost, &cfg.deadline) {
                            targets_partial = 1;
                            break 'targets;
                        }
                        contexts_evaluated += 1;
                        let extra = &item_bits[conds[ci]].as_ref().unwrap()[lvl as usize];
                        for w in 0..words {
                            scratch[w] = bits[w] & extra[w];
                        }
                        let mut items3 = items.clone();
                        items3.push((conds[ci], lvl));
                        consider(items3, &scratch, &mut candidates);
                    }
                }
            }
        }
        targets_completed += 1;
    }

    // Significance bar: the context must raise the dominant level's
    // share above the column's overall rate beyond what chance gives
    // any of the contexts searched (Bonferroni over every context
    // evaluated, family alpha CONTEXT_ALPHA). A context where the
    // level dominates no more than it does in the whole column
    // isolates nothing: its breaker rows are ordinary.
    let bar = (CONTEXT_ALPHA / contexts_evaluated.max(1) as f64).log10();
    let before = candidates.len();
    candidates.retain(|c| c.logtail <= bar);
    let not_significant = before - candidates.len();

    // Selection: significance order, brevity as tie-break, at
    // most 3 findings per target, and a context must add a breaker
    // row no earlier statement about the target has named.
    candidates.sort_by(|a, b| {
        a.logtail
            .partial_cmp(&b.logtail)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.items.len().cmp(&b.items.len()))
            .then(b.subset.cmp(&a.subset))
    });
    let mut findings: Vec<Finding> = Vec::new();
    let mut reported: BTreeMap<usize, std::collections::BTreeSet<usize>> = BTreeMap::new();
    let mut per_target: BTreeMap<usize, usize> = BTreeMap::new();
    let mut withheld = 0usize;
    // A shadow of this selection with the rarity requirement off.
    // The coverage count is the statements the shadow selection
    // states and the requirement withholds — never more than the
    // pass could have stated — while a withheld statement leaves
    // its real selection slot free, so a later statement whose
    // breaker levels are all rare can still be stated.
    let mut shadow_reported: BTreeMap<usize, std::collections::BTreeSet<usize>> = BTreeMap::new();
    let mut shadow_per_target: BTreeMap<usize, usize> = BTreeMap::new();
    let mut shadow_emitted = 0usize;
    for cand in &candidates {
        if findings.len() >= finding_budget {
            break;
        }
        let shadow_seen = shadow_reported.entry(cand.target).or_default();
        let shadow_selected = shadow_emitted < finding_budget
            && shadow_per_target.get(&cand.target).copied().unwrap_or(0) < 3
            && !cand.breakers.iter().all(|r| shadow_seen.contains(r));
        if shadow_selected {
            shadow_seen.extend(cand.breakers.iter().copied());
            *shadow_per_target.entry(cand.target).or_insert(0) += 1;
            shadow_emitted += 1;
        }
        if per_target.get(&cand.target).copied().unwrap_or(0) >= 3 {
            continue;
        }
        // A context earns a statement only by adding rows, and then it
        // lists every row breaking its pattern: its dominant share counts
        // them all, including rows an earlier statement already named.
        let seen = reported.entry(cand.target).or_default();
        if cand.breakers.iter().all(|r| seen.contains(r)) {
            continue;
        }
        if cfg.require_rare_breakers {
            // The statement spotlights its breaker rows as the
            // anomaly. When any level they carry is common in the
            // column overall, the level is ordinary and only the
            // thin context makes it look deviant: withhold the
            // statement, and count it for the coverage detail when
            // the shadow selection would have stated it.
            let tcoded = coded[cand.target].as_ref().unwrap();
            if let Some((gcounts, gtotal)) = &global_counts[cand.target] {
                let any_common = cand.breakers.iter().any(|&r| {
                    let lvl = tcoded.codes[r].unwrap() as usize;
                    gcounts[lvl] as f64 / *gtotal as f64 > MAX_RARE_SHARE
                });
                if any_common {
                    if shadow_selected {
                        withheld += 1;
                    }
                    continue;
                }
            }
        }
        seen.extend(cand.breakers.iter().copied());
        *per_target.entry(cand.target).or_insert(0) += 1;
        let tcoded = coded[cand.target].as_ref().unwrap();
        let ctx_cols: Vec<(usize, &Coded, u32)> = cand
            .items
            .iter()
            .map(|&(c, lvl)| (c, coded[c].as_ref().unwrap(), lvl))
            .collect();
        let mut cand = CatCandidate {
            target: cand.target,
            items: cand.items.clone(),
            dom: cand.dom,
            share: cand.share,
            subset: cand.subset,
            breakers: cand.breakers.clone(),
            logtail: cand.logtail,
        };
        cand.breakers.sort_unstable();
        findings.push(make_categorical_finding(
            table,
            cand.target,
            tcoded,
            &ctx_cols,
            &cand,
        ));
    }
    CategoricalOutcome {
        findings,
        targets_total: targets.len(),
        targets_completed,
        targets_partial,
        not_started,
        contexts: contexts_evaluated,
        withheld,
        not_significant,
        work,
    }
}

struct TargetScan {
    global: Vec<Finding>,
    /// Candidate subset findings paired with their binomial log10
    /// significance (testing whether the subset's bulk compression
    /// is surprising against the column's global distribution).
    subset: Vec<(Finding, f64)>,
    subsets_tested: usize,
}

/// Whole-column and subset extremes of one numeric column, or None when the
/// column is too short or near-constant.
fn scan_target(
    table: &TypedTable,
    t: usize,
    conditions: &[(usize, &Coded)],
    cfg: &SurpriseConfig,
) -> Option<TargetScan> {
    let mut vals = column_values(table, t);
    if vals.len() < cfg.min_rows {
        return None;
    }
    // Near-constant columns are the concentration pass's story.
    vals.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    if crate::dep::quantile_sorted_pairs(&vals, 0.75)
        - crate::dep::quantile_sorted_pairs(&vals, 0.25)
        <= 0.0
    {
        return None;
    }
    let tname = table.names[t].as_str();
    // A subset statement means an ordinary value is extreme for its
    // subset. Beyond the column's own fence, the value is the column's
    // tail, and which subset holds it says nothing.
    let (q1, q3) = (
        crate::dep::quantile_sorted_pairs(&vals, 0.25),
        crate::dep::quantile_sorted_pairs(&vals, 0.75),
    );
    let global_lo = q1 - cfg.fence_iqr_mult * (q3 - q1);
    let global_hi = q3 + cfg.fence_iqr_mult * (q3 - q1);
    let mut reported_rows: std::collections::BTreeSet<usize> = Default::default();
    let mut global = Vec::new();
    for high in [true, false] {
        let ex = peel_presorted(&vals, high, cfg.min_rows, cfg);
        if !ex.is_empty() {
            for e in &ex {
                reported_rows.insert(e.row);
            }
            global.push(make_finding(tname, None, vals.len(), &ex, high, cfg));
        }
    }
    // Subset pass: one categorical condition at a time.
    let mut subset = Vec::new();
    let mut subsets_tested = 0usize;
    let mut tried = 0usize;
    for &(c, coded) in conditions {
        if c == t || tried >= cfg.max_conditions {
            continue;
        }
        tried += 1;
        let mut by_level = vec![Vec::new(); coded.labels.len()];
        for &(value, row) in &vals {
            if let Some(code) = coded.codes[row] {
                by_level[code as usize].push((value, row));
            }
        }
        // Filtering an already sorted target preserves each subset's
        // order. Match the original lexical context traversal exactly.
        let mut level_order: Vec<usize> = (0..coded.labels.len()).collect();
        level_order.sort_by_key(|&i| &coded.labels[i]);
        for level in level_order {
            let lvl = &coded.labels[level];
            let lvals = &by_level[level];
            if lvals.len() < cfg.min_subset_rows {
                continue;
            }
            subsets_tested += 2;
            for high in [true, false] {
                let ex = peel_presorted(lvals, high, cfg.min_subset_rows, cfg);
                // The statement describes the subset's whole isolated
                // cluster, because its edge and gap are measured against
                // all of it. It needs a row not yet reported, and every
                // member must be ordinary for the column as a whole.
                let adds_a_row = ex.iter().any(|e| !reported_rows.contains(&e.row));
                let all_ordinary = ex
                    .iter()
                    .all(|e| e.value >= global_lo && e.value <= global_hi);
                if adds_a_row && all_ordinary {
                    // Calibration against the global column: how likely is
                    // a random draw of `lvals.len()` rows from the column
                    // to place at least `n_bulk` values on the bulk side of
                    // `bulk_edge`? An ordinary value in a small random slice
                    // fails this check; a genuine conditional surprise (e.g.
                    // an age-75 pregnant patient where globally half of
                    // patients are > 42) clears it by orders of magnitude.
                    let bulk_edge = ex[0].bulk_edge;
                    let global_bulk = if high {
                        vals.partition_point(|&(v, _)| v <= bulk_edge)
                    } else {
                        vals.len() - vals.partition_point(|&(v, _)| v < bulk_edge)
                    };
                    let p_bulk = global_bulk as f64 / vals.len() as f64;
                    let n_bulk = lvals.len().saturating_sub(ex.len());
                    let log10_p = log10_binomial_tail(lvals.len(), n_bulk, p_bulk);
                    subset.push((
                        make_finding(
                            tname,
                            Some((table.names[c].as_str(), lvl.as_str())),
                            lvals.len(),
                            &ex,
                            high,
                            cfg,
                        ),
                        log10_p,
                    ));
                }
            }
        }
    }
    Some(TargetScan {
        global,
        subset,
        subsets_tested,
    })
}

/// Findings, coverage detail and the two reasons a pass can be
/// partial. A work-cap stop does not consume the profile deadline:
/// later passes still run, but this pass's coverage entry is
/// `capped` and says so (#437).
pub struct SurpriseOutcome {
    pub findings: Vec<Finding>,
    pub coverage: String,
    pub deadline_stopped: bool,
    pub work_capped: bool,
}

/// The surprises pass: numeric and categorical scans together.
pub fn profile_surprises(
    table: &TypedTable,
    excluded: &[usize],
    cfg: &SurpriseConfig,
) -> SurpriseOutcome {
    // Targets and conditions are taken in column-name order, so the
    // budget below and the per-target condition cap do not depend on
    // where a column sits in the table.
    let mut numeric: Vec<usize> = (0..table.cols.len())
        .filter(|&i| table.cols[i].is_numeric() && !excluded.contains(&i))
        .collect();
    numeric.sort_by(|&a, &b| table.names[a].cmp(&table.names[b]).then(a.cmp(&b)));
    // Compact per-row codes are target-independent. Build each
    // column once and share both the codes and the item bitsets
    // derived from them with every scan.
    let coded: Vec<Option<Coded>> = (0..table.cols.len())
        .map(|i| {
            if excluded.contains(&i) {
                None
            } else {
                code_column(table, i, cfg)
            }
        })
        .collect();
    let mut conditions: Vec<(usize, &Coded)> = coded
        .iter()
        .enumerate()
        .filter_map(|(i, c)| c.as_ref().map(|coded| (i, coded)))
        .collect();
    conditions.sort_by(|a, b| table.names[a.0].cmp(&table.names[b.0]).then(a.0.cmp(&b.0)));
    // Every column gets its whole-column scan. Those statements take the
    // budget first, strongest first, so early columns' subset statements
    // can't use up the report before later columns are reached; subset
    // scans then share what remains. Columns are scanned in parallel and
    // the budget is applied afterwards in column-name order, so the report
    // does not depend on the thread count.
    // Each target polls the deadline before its scan; a target that
    // starts is scanned whole. Targets run in parallel, so which
    // targets a stop leaves unscanned depends on scheduling; the
    // coverage detail states how many.
    let scans: Vec<Option<Option<TargetScan>>> = numeric
        .par_iter()
        .map(|&t| (!cfg.deadline.exceeded()).then(|| scan_target(table, t, &conditions, cfg)))
        .collect();
    let numeric_not_started = scans.iter().filter(|s| s.is_none()).count();
    let total_subsets_tested: usize = scans
        .iter()
        .filter_map(|s| s.as_ref().and_then(|o| o.as_ref()))
        .map(|s| s.subsets_tested)
        .sum();
    let subset_bar = (CONTEXT_ALPHA / total_subsets_tested.max(1) as f64).log10();
    let mut global_findings: Vec<Finding> = Vec::new();
    let mut subset_findings: Vec<Finding> = Vec::new();
    let mut scanned = 0usize;
    for (at, scan) in scans.into_iter().enumerate() {
        let Some(Some(scan)) = scan else { continue };
        scanned += 1;
        let spent = global_findings.len() + subset_findings.len();
        let remaining = cfg.max_findings.saturating_sub(spent);
        let share = (remaining / (numeric.len() - at)).max(2);
        global_findings.extend(scan.global);
        if spent < cfg.max_findings {
            let mut seen_rows: std::collections::BTreeSet<u64> = Default::default();
            let mut kept = 0usize;
            for (f, log10_p) in scan.subset {
                if kept >= share {
                    break;
                }
                if log10_p > subset_bar {
                    continue;
                }
                let rows: Vec<u64> = f.evidence[0]
                    .metrics
                    .get("extreme_rows")
                    .and_then(|v| v.as_array())
                    .map(|arr| arr.iter().filter_map(|v| v.as_u64()).collect())
                    .unwrap_or_default();
                if !rows.is_empty() && rows.iter().all(|r| seen_rows.contains(r)) {
                    continue;
                }
                seen_rows.extend(rows);
                subset_findings.push(f);
                kept += 1;
            }
        }
    }
    // A high cluster that a power-law tail expects is the tail, not
    // contamination (issue #544).
    for f in global_findings.iter_mut() {
        if let Some(tail) = tail_restatement(table, f) {
            *f = tail;
        }
    }
    global_findings.sort_by(|a, b| b.interestingness.total_cmp(&a.interestingness));
    let mut findings = global_findings;
    findings.append(&mut subset_findings);
    findings.truncate(cfg.max_findings);
    let numeric_findings = findings.len();
    let cat = if findings.len() < cfg.max_findings {
        profile_categorical_surprises(table, cfg, cfg.max_findings - findings.len(), &coded)
    } else {
        CategoricalOutcome::empty(cfg.work_budget)
    };
    let CategoricalOutcome {
        findings: mut cat_findings,
        targets_total: cat_total,
        targets_completed: cat_completed,
        targets_partial: cat_partial,
        not_started: cat_not_started,
        contexts: cat_contexts,
        withheld: cat_withheld,
        not_significant: cat_chance,
        work: cat_work,
    } = cat;
    let cat_count = cat_findings.len();
    findings.append(&mut cat_findings);
    let mut detail = format!(
        "{} numeric columns scanned against {} conditioning columns; {} surprise findings; {} categorical columns scanned in {} contexts up to {} conditions; {} categorical surprise findings",
        scanned,
        conditions.len(),
        numeric_findings,
        cat_completed,
        cat_contexts,
        cfg.max_context_conditions,
        cat_count
    );
    if cat_chance > 0 {
        detail.push_str(&format!(
            "; {cat_chance} categorical contexts not stated: the dominant level's share in the context is within what chance gives against its rate in the whole column (binomial tail above {CONTEXT_ALPHA} / {cat_contexts} contexts)"
        ));
    }
    if cat_withheld > 0 {
        detail.push_str(&format!(
            "; {cat_withheld} categorical outlier statements not stated: a deviating level is common in its column overall (a default run requires every deviating level at or below 1% of the column's values); name the outliers detector explicitly to state them"
        ));
    }
    let deadline_stopped = numeric_not_started > 0 || cat_work.deadline_stopped;
    if deadline_stopped {
        detail.push_str(&format!(
            "; deadline reached mid-pass: {} of {} numeric targets and {} of {} categorical targets scanned",
            numeric.len() - numeric_not_started,
            numeric.len(),
            cat_completed,
            cat_total,
        ));
    }
    let work_capped = cat_work.stopped && !cat_work.deadline_stopped;
    if work_capped {
        detail.push_str(&format!(
            "; work budget bound: {} of {} work units spent, {} contexts evaluated, {} of {} categorical targets fully screened, {} stopped mid-scan, {} not started; the examined contexts are a prefix of the deterministic enumeration, so the negative is partial",
            cat_work.spent,
            cat_work.budget,
            cat_contexts,
            cat_completed,
            cat_total,
            cat_partial,
            cat_not_started,
        ));
    }
    SurpriseOutcome {
        findings,
        coverage: detail,
        deadline_stopped,
        work_capped,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lgamma_matches_known_values() {
        // The last Lanczos coefficient is small; a 100x typo still
        // leaves small arguments approximately right and biases the
        // tail ranking at the values this pass actually scores.
        for (x, expected) in [
            (1.0, 0.0),
            (2.0, 0.0),
            (5.0, 24.0_f64.ln()),
            (10.0, 362_880.0_f64.ln()),
            (0.5, std::f64::consts::PI.sqrt().ln()),
        ] {
            assert!((lgamma(x) - expected).abs() < 1e-10, "lgamma({x})");
        }
    }

    #[test]
    fn past_deadline_scans_no_target_and_says_so() {
        use polars::prelude::NamedFrom;
        let n = 200;
        let df = polars::prelude::DataFrame::new_infer_height(vec![
            polars::prelude::Series::new("x".into(), (0..n).map(|i| i as f64).collect::<Vec<_>>())
                .into(),
            polars::prelude::Series::new(
                "g".into(),
                (0..n)
                    .map(|i| if i % 2 == 0 { "a" } else { "b" })
                    .collect::<Vec<_>>(),
            )
            .into(),
        ])
        .unwrap();
        let table = onceover_core::extract(&df);
        let cfg = SurpriseConfig {
            deadline: crate::deadline::Deadline::at(
                std::time::Instant::now() - std::time::Duration::from_secs(1),
            ),
            ..SurpriseConfig::default()
        };
        let out = profile_surprises(&table, &[], &cfg);
        assert!(out.deadline_stopped);
        assert!(!out.work_capped);
        assert!(out.findings.is_empty());
        assert!(
            out.coverage.contains("deadline reached mid-pass: 0 of 1 numeric targets and 0 of 1 categorical targets scanned"),
            "{}",
            out.coverage
        );
        let plain = profile_surprises(&table, &[], &SurpriseConfig::default());
        assert!(!plain.deadline_stopped);
        assert!(!plain.work_capped);
        assert!(!plain.coverage.contains("deadline"), "{}", plain.coverage);
    }

    #[test]
    fn cluster_claims_cover_both_tails_and_scopes() {
        fn make_extremes(values: &[f64], bulk_edge: f64) -> Vec<Extreme> {
            values
                .iter()
                .enumerate()
                .map(|(row, &value)| Extreme {
                    row,
                    value,
                    bulk_edge,
                    gap: 31.0,
                    spread: 20.0,
                    bulk_share: 51.0 / 53.0,
                })
                .collect()
        }

        let cfg = SurpriseConfig::default();
        let high = make_extremes(&[75.0, 73.0], 42.0);
        let high_conditional = make_finding("age", Some(("cohort", "b")), 53, &high, true, &cfg);
        assert!(high_conditional
            .claim
            .contains("high cluster of 2 values from 73 to 75"));
        assert!(high_conditional.claim.contains("inner edge at 73"));
        assert!(high_conditional
            .claim
            .contains("all remaining values are <= 42"));
        assert!(!high_conditional.claim.contains("reaches 75"));

        let high_global = make_finding("age", None, 53, &high, true, &cfg);
        assert!(high_global
            .claim
            .contains("high cluster of 2 values from 73 to 75"));
        assert!(high_global.claim.contains("inner edge at 73"));
        assert!(high_global.claim.contains("remainder edge at 42"));

        let low = make_extremes(&[-75.0, -73.0], -42.0);
        let low_conditional = make_finding("age", Some(("cohort", "b")), 53, &low, false, &cfg);
        assert!(low_conditional
            .claim
            .contains("low cluster of 2 values from -75 to -73"));
        assert!(low_conditional.claim.contains("inner edge at -73"));
        assert!(low_conditional
            .claim
            .contains("all remaining values are >= -42"));

        let low_global = make_finding("age", None, 53, &low, false, &cfg);
        assert!(low_global
            .claim
            .contains("low cluster of 2 values from -75 to -73"));
        assert!(low_global.claim.contains("inner edge at -73"));
        assert!(low_global.claim.contains("remainder edge at -42"));
    }

    #[test]
    fn singleton_extreme_claims_keep_existing_wording() {
        let extreme = make_extreme_for_test(455.0, 94.0);
        let global = make_finding(
            "age",
            None,
            300,
            std::slice::from_ref(&extreme),
            true,
            &SurpriseConfig::default(),
        );
        assert!(global.claim.contains("age reaches 455"));
        assert!(!global.claim.contains("cluster"));

        let conditional = make_finding(
            "age",
            Some(("cohort", "b")),
            53,
            &[extreme],
            true,
            &SurpriseConfig::default(),
        );
        assert!(conditional.claim.contains("age reaches 455"));
        assert!(!conditional.claim.contains("cluster"));

        let low_extreme = make_extreme_for_test(-500.0, 30.0);
        let low_global = make_finding(
            "age",
            None,
            300,
            std::slice::from_ref(&low_extreme),
            false,
            &SurpriseConfig::default(),
        );
        assert!(low_global.claim.contains("age reaches -500"));
        assert!(!low_global.claim.contains("cluster"));

        let low_conditional = make_finding(
            "age",
            Some(("cohort", "b")),
            53,
            &[low_extreme],
            false,
            &SurpriseConfig::default(),
        );
        assert!(low_conditional.claim.contains("age reaches -500"));
        assert!(!low_conditional.claim.contains("cluster"));
    }

    fn make_extreme_for_test(value: f64, bulk_edge: f64) -> Extreme {
        Extreme {
            row: 0,
            value,
            bulk_edge,
            gap: value - bulk_edge,
            spread: 20.0,
            bulk_share: 0.99,
        }
    }

    #[test]
    fn peel_flags_isolated_max() {
        let cfg = SurpriseConfig::default();
        let mut vals: Vec<(f64, usize)> = (0..200).map(|i| (20.0 + (i % 50) as f64, i)).collect();
        vals.push((455.0, 999));
        let ex = peel_side(&vals, true, 50, &cfg);
        assert_eq!(ex.len(), 1);
        assert_eq!(ex[0].value, 455.0);
        assert_eq!(ex[0].row, 999);
    }

    #[test]
    fn peel_ignores_smooth_tail() {
        let cfg = SurpriseConfig::default();
        // Exponential-ish tail: each next value a small step above the last.
        let vals: Vec<(f64, usize)> = (0..300).map(|i| ((i as f64).ln_1p() * 10.0, i)).collect();
        let ex = peel_side(&vals, true, 50, &cfg);
        assert!(ex.is_empty(), "smooth heavy tail must not flag: {:?}", ex);
    }

    #[test]
    fn peel_flags_subset_style_cluster() {
        let cfg = SurpriseConfig::default();
        // Bulk 17..42, then two isolated values at 73 and 75.
        let mut vals: Vec<(f64, usize)> = (0..51).map(|i| (17.0 + (i % 26) as f64, i)).collect();
        vals.push((73.0, 100));
        vals.push((75.0, 101));
        let ex = peel_side(&vals, true, 30, &cfg);
        assert_eq!(ex.len(), 2);
        assert_eq!(ex[0].value, 75.0);
    }

    fn str_col(vals: Vec<Option<&str>>) -> TypedCol<'static> {
        TypedCol::StrOwned {
            vals: vals.into_iter().map(|v| v.map(|s| s.to_string())).collect(),
        }
    }

    fn cat_table(names: Vec<&str>, cols: Vec<TypedCol<'static>>, n: usize) -> TypedTable<'static> {
        TypedTable {
            n,
            names: names.iter().map(|s| s.to_string()).collect(),
            dtypes: vec!["string".into(); names.len()],
            cols,
            row_keys_cache: std::sync::OnceLock::new(),
        }
    }

    fn scan_categorical(
        table: &TypedTable<'static>,
        cfg: &SurpriseConfig,
        finding_budget: usize,
    ) -> CategoricalOutcome {
        let coded: Vec<Option<Coded>> = (0..table.cols.len())
            .map(|i| code_column(table, i, cfg))
            .collect();
        profile_categorical_surprises(table, cfg, finding_budget, &coded)
    }

    #[test]
    fn categorical_flags_single_breaker() {
        // grp = A (150 rows): outcome is "ok" except row 7.
        // grp = B (150 rows): outcome varies ordinarily.
        let mut grp: Vec<Option<&str>> = Vec::new();
        let mut out: Vec<Option<&str>> = Vec::new();
        for i in 0..150 {
            grp.push(Some("A"));
            out.push(Some(if i == 7 { "bad" } else { "ok" }));
        }
        for i in 0..150 {
            grp.push(Some("B"));
            out.push(Some(if i % 5 == 0 { "bad" } else { "ok" }));
        }
        let table = cat_table(
            vec!["grp", "outcome"],
            vec![str_col(grp), str_col(out)],
            300,
        );
        let cfg = SurpriseConfig::default();
        let findings = scan_categorical(&table, &cfg, 20).findings;
        assert_eq!(
            findings.len(),
            1,
            "claims: {:?}",
            findings.iter().map(|f| &f.claim).collect::<Vec<_>>()
        );
        assert!(
            findings[0].claim.contains("row 7"),
            "claim: {}",
            findings[0].claim
        );
        assert!(
            findings[0].claim.contains("grp = A"),
            "claim: {}",
            findings[0].claim
        );
    }

    #[test]
    fn categorical_quiet_on_ordinary_variation() {
        // Every subset splits outcome roughly 80/20: no context
        // is near-degenerate.
        let mut grp: Vec<Option<&str>> = Vec::new();
        let mut out: Vec<Option<&str>> = Vec::new();
        for i in 0..300 {
            grp.push(Some(if i % 2 == 0 { "A" } else { "B" }));
            out.push(Some(if i % 5 == 0 { "bad" } else { "ok" }));
        }
        let table = cat_table(
            vec!["grp", "outcome"],
            vec![str_col(grp), str_col(out)],
            300,
        );
        let cfg = SurpriseConfig::default();
        let findings = scan_categorical(&table, &cfg, 20).findings;
        assert!(
            findings.is_empty(),
            "claims: {:?}",
            findings.iter().map(|f| &f.claim).collect::<Vec<_>>()
        );
    }

    #[test]
    fn categorical_flags_pair_context_breaker() {
        // outcome is "y" only inside (c1 = a, c2 = b), with one
        // breaker; each single condition is uninformative.
        let mut c1: Vec<Option<&str>> = Vec::new();
        let mut c2: Vec<Option<&str>> = Vec::new();
        let mut out: Vec<Option<&str>> = Vec::new();
        for i in 0..400 {
            let (a, b, o): (&str, &str, &str) = match i {
                0..=99 => ("a", "b", if i == 42 { "x" } else { "y" }),
                100..=199 => ("a", "z", "x"),
                200..=299 => ("w", "b", "x"),
                _ => ("w", "z", if i % 2 == 0 { "x" } else { "y" }),
            };
            c1.push(Some(a));
            c2.push(Some(b));
            out.push(Some(o));
        }
        let table = cat_table(
            vec!["c1", "c2", "outcome"],
            vec![str_col(c1), str_col(c2), str_col(out)],
            400,
        );
        let cfg = SurpriseConfig::default();
        let findings = scan_categorical(&table, &cfg, 20).findings;
        // The planted context ranks first; the same row is also
        // the breaker from the other two columns' perspectives
        // (one finding per target, by design).
        assert!(!findings.is_empty());
        assert!(
            findings[0].claim.contains("row 42"),
            "claim: {}",
            findings[0].claim
        );
        assert!(
            findings[0].claim.contains("c1 = a") && findings[0].claim.contains("c2 = b"),
            "claim: {}",
            findings[0].claim
        );
        assert!(
            findings.iter().all(|f| f.claim.contains("row 42")),
            "claims: {:?}",
            findings.iter().map(|f| &f.claim).collect::<Vec<_>>()
        );
    }

    fn single_breaker_table() -> TypedTable<'static> {
        // grp = A (150 rows): outcome is "ok" except row 7.
        // grp = B (150 rows): outcome is "bad" every fifth row, so
        // the breaker level "bad" is 31 of 300 rows overall.
        let mut grp: Vec<Option<&str>> = Vec::new();
        let mut out: Vec<Option<&str>> = Vec::new();
        for i in 0..150 {
            grp.push(Some("A"));
            out.push(Some(if i == 7 { "bad" } else { "ok" }));
        }
        for i in 0..150 {
            grp.push(Some("B"));
            out.push(Some(if i % 5 == 0 { "bad" } else { "ok" }));
        }
        cat_table(
            vec!["grp", "outcome"],
            vec![str_col(grp), str_col(out)],
            300,
        )
    }

    #[test]
    fn categorical_gate_withholds_common_breaker_level() {
        // The breaker level "bad" is common in the column overall
        // (31 of 300 rows), so the rare-overall requirement
        // withholds the statement and counts it (issue #317).
        let table = single_breaker_table();
        let cfg = SurpriseConfig {
            require_rare_breakers: true,
            ..SurpriseConfig::default()
        };
        let out = scan_categorical(&table, &cfg, 20);
        let withheld = out.withheld;
        let findings = out.findings;
        assert!(
            findings.is_empty(),
            "claims: {:?}",
            findings.iter().map(|f| &f.claim).collect::<Vec<_>>()
        );
        assert_eq!(withheld, 1);
    }

    #[test]
    fn categorical_gate_count_reaches_the_coverage_detail() {
        let table = single_breaker_table();
        let cfg = SurpriseConfig {
            require_rare_breakers: true,
            ..SurpriseConfig::default()
        };
        let out = profile_surprises(&table, &[], &cfg);
        assert!(out.findings.is_empty());
        assert!(
            out.coverage
                .contains("1 categorical outlier statements not stated"),
            "{}",
            out.coverage
        );
    }

    #[test]
    fn categorical_gate_states_rare_breaker_level() {
        // grp = A (500 rows): outcome is "ok" except rows 7 and 8,
        // which carry "glitch" — 2 of 1000 rows overall, rare
        // under the 1% bar. grp = B (500 rows): outcome alternates
        // and forms no near-degenerate context.
        let mut grp: Vec<Option<&str>> = Vec::new();
        let mut out: Vec<Option<&str>> = Vec::new();
        for i in 0..500 {
            grp.push(Some("A"));
            out.push(Some(if i == 7 || i == 8 { "glitch" } else { "ok" }));
        }
        for i in 0..500 {
            grp.push(Some("B"));
            out.push(Some(if i % 2 == 0 { "ok" } else { "no" }));
        }
        let table = cat_table(
            vec!["grp", "outcome"],
            vec![str_col(grp), str_col(out)],
            1000,
        );
        let cfg = SurpriseConfig {
            require_rare_breakers: true,
            ..SurpriseConfig::default()
        };
        let out = scan_categorical(&table, &cfg, 20);
        let withheld = out.withheld;
        let findings = out.findings;
        assert_eq!(withheld, 0);
        assert_eq!(
            findings.len(),
            1,
            "claims: {:?}",
            findings.iter().map(|f| &f.claim).collect::<Vec<_>>()
        );
        assert!(
            findings[0].claim.contains("glitch"),
            "claim: {}",
            findings[0].claim
        );
    }

    #[test]
    fn categorical_gate_counts_only_would_be_statements() {
        // One target, five near-degenerate contexts. Four break on
        // levels that are common overall ("common" is 202 of 700
        // rows; "ok" is 497); the fifth's breaker "rare" is 1 of
        // 700. The shadow selection without the requirement states
        // three statements for the target (the per-target cap):
        // two of them are withheld by the requirement and the
        // third is the rare-breaker statement, so the withheld
        // count is 2 — the statements that would otherwise have
        // been stated, never every candidate the scan produced.
        // The withheld statements leave their real slots free, so
        // the rare-breaker statement is still stated.
        let mut grp: Vec<Option<&str>> = Vec::new();
        let mut out: Vec<Option<&str>> = Vec::new();
        for g in ["A", "B", "C"] {
            for i in 0..100 {
                grp.push(Some(g));
                out.push(Some(if i == 0 { "common" } else { "ok" }));
            }
        }
        for i in 0..200 {
            grp.push(Some("D"));
            out.push(Some(if i == 0 { "rare" } else { "ok" }));
        }
        for i in 0..200 {
            grp.push(Some("E"));
            out.push(Some(if i == 0 { "ok" } else { "common" }));
        }
        let table = cat_table(
            vec!["grp", "outcome"],
            vec![str_col(grp), str_col(out)],
            700,
        );
        let cfg = SurpriseConfig {
            require_rare_breakers: true,
            ..SurpriseConfig::default()
        };
        let out = scan_categorical(&table, &cfg, 20);
        let withheld = out.withheld;
        let findings = out.findings;
        assert_eq!(withheld, 2);
        assert_eq!(
            findings.len(),
            1,
            "claims: {:?}",
            findings.iter().map(|f| &f.claim).collect::<Vec<_>>()
        );
        assert!(
            findings[0].claim.contains("rare"),
            "claim: {}",
            findings[0].claim
        );
    }

    #[test]
    fn work_budget_caps_categorical_search_and_says_so() {
        let table = single_breaker_table();
        // Two columns x two levels at 300 rows cost 620 units to
        // build the shared bitsets; the next context exhausts this
        // budget before the deterministic enumeration ends.
        let cfg = SurpriseConfig {
            work_budget: 625,
            ..SurpriseConfig::default()
        };
        let capped = scan_categorical(&table, &cfg, 20);
        let full = scan_categorical(&table, &SurpriseConfig::default(), 20);
        assert!(capped.work.stopped);
        assert!(!capped.work.deadline_stopped);
        assert!(capped.contexts > 0 && capped.contexts < full.contexts);
        assert_eq!(capped.targets_partial, 1);
        assert_eq!(capped.targets_completed, 0);

        let out = profile_surprises(&table, &[], &cfg);
        assert!(out.work_capped, "{}", out.coverage);
        assert!(!out.deadline_stopped, "{}", out.coverage);
        assert!(
            out.coverage.contains("work budget bound"),
            "{}",
            out.coverage
        );
        assert!(
            out.coverage.contains("negative is partial"),
            "{}",
            out.coverage
        );
    }

    #[test]
    fn ordinary_frame_is_unchanged_without_a_binding_work_budget() {
        let table = single_breaker_table();
        let plain = profile_surprises(&table, &[], &SurpriseConfig::default());
        let generous = profile_surprises(
            &table,
            &[],
            &SurpriseConfig {
                work_budget: u64::MAX,
                ..SurpriseConfig::default()
            },
        );
        assert!(!plain.work_capped);
        assert!(!generous.work_capped);
        assert_eq!(plain.coverage, generous.coverage);
        assert_eq!(
            plain
                .findings
                .iter()
                .map(|f| f.claim.as_str())
                .collect::<Vec<_>>(),
            generous
                .findings
                .iter()
                .map(|f| f.claim.as_str())
                .collect::<Vec<_>>()
        );
        assert!(
            !plain.coverage.contains("work budget"),
            "{}",
            plain.coverage
        );
    }

    #[test]
    fn binomial_tail_orders_significance() {
        let strong = log10_binomial_tail(200, 199, 0.5);
        let weak = log10_binomial_tail(200, 110, 0.5);
        assert!(strong < -50.0, "strong tail {strong}");
        assert!(weak > -5.0, "weak tail {weak}");
    }
}

#[cfg(test)]
mod cluster_bar_tests {
    use super::cluster_probability;

    #[test]
    fn the_bar_counts_the_cluster_not_only_its_edge() {
        // The issue's own cluster: two values where the fitted tail
        // expects about 1.89 is an ordinary draw.
        assert!(cluster_probability(2, 1.89) > 0.5);
        // One value where 0.085 are expected passes at 0.05, as the
        // edge-only bar did.
        assert!(cluster_probability(1, 0.085) > 0.05);
        // Three values there do not: about 1 in 10,000.
        let p = cluster_probability(3, 0.085);
        assert!(p < 2e-4 && p > 5e-5, "{p}");
    }
}
