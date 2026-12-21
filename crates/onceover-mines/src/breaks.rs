/// The type of structural break detected in a series.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BreakKind {
    /// A shift in the level (mean) of the series.
    Level,
    /// A change in the slope of the series.
    Trend,
    /// A change in the variance of the series.
    Variance,
}

/// Configuration parameters governing break detection.
pub struct BreaksConfig {
    /// Maximum number of rows processed per series.
    pub row_cap: usize,
    /// Maximum number of series analyzed. When more series are
    /// eligible, the analyzed set is chosen by a whole-population
    /// prescore (see `prescore`), not by column order.
    pub series_cap: usize,
    /// Maximum number of breaks reported per series.
    pub max_breaks: usize,
    /// Minimum number of observations in each segment around a break.
    pub min_segment: usize,
    /// Minimum gain on training data to accept a candidate break.
    /// Calibrated with `min_holdout_gain` on planted breaks and
    /// break-free controls (docs/benchmarks/2026-11-17-breaks-calibration.md):
    /// the detection frontier is set by the holdout bar, and the
    /// train bar's measured role is limiting recursion into noise
    /// splits on short series.
    pub min_train_gain: f64,
    /// Minimum gain on holdout data to accept a candidate break.
    /// The binding acceptance bar: at the previous 0.15, planted
    /// level shifts of 0.75 sigma and variance doublings on
    /// 2,000-point series were almost never stated; 0.10 states
    /// them while break-free iid, seasonal, and AR(0.5) series
    /// stay silent (same calibration record).
    pub min_holdout_gain: f64,
    /// Maximum number of grouping columns considered.
    pub max_groups: usize,
    /// Maximum levels per grouping column.
    pub max_group_levels: usize,
    /// Minimum rows required per group to be analyzed.
    pub min_group_rows: usize,
    /// Robust-z threshold for transient excursion points.
    pub excursion_z: f64,
    /// Rolling-median window (points) for the local baseline.
    pub excursion_window: usize,
    /// Unflagged points bridged when grouping excursion runs.
    pub excursion_merge_gap: usize,
    /// Maximum events reported per series.
    pub excursion_max_events: usize,
}

impl Default for BreaksConfig {
    fn default() -> Self {
        Self {
            row_cap: 10000,
            series_cap: 16,
            max_breaks: 3,
            min_segment: 30,
            min_train_gain: 0.075,
            min_holdout_gain: 0.10,
            max_groups: 2,
            max_group_levels: 8,
            min_group_rows: 60,
            excursion_z: 8.0,
            excursion_window: 97,
            excursion_merge_gap: 12,
            excursion_max_events: 10,
        }
    }
}

/// A single detected structural break in a series.
///
/// `left` and `right` hold segment statistics on either side of the break:
/// segment means for [`BreakKind::Level`], segment slopes for
/// [`BreakKind::Trend`], and segment variances for [`BreakKind::Variance`].
#[derive(Clone, Copy, Debug)]
pub struct FoundBreak {
    /// Index of the observation where the break occurs.
    pub index: usize,
    /// Earliest split index whose two-segment fit is within
    /// [`RANGE_CHI2`] residual variances of the best split's fit:
    /// the located range's start. Always `lo <= index <= hi`.
    pub lo: usize,
    /// Latest split index in the located range.
    pub hi: usize,
    /// The kind of break detected.
    pub kind: BreakKind,
    /// Improvement on training data achieved by splitting at this break.
    pub train_gain: f64,
    /// Statistic of the left segment (mean, slope, or variance).
    pub left: f64,
    /// Statistic of the right segment (mean, slope, or variance).
    pub right: f64,
}

use crate::regimes::single_break_l2;

/// The 95th percentile of the chi-square distribution with one
/// degree of freedom. A split point belongs to a break's located
/// range when its two-segment cost exceeds the best split's cost by
/// at most this many residual variances — the likelihood-ratio bar
/// for "the evidence does not separate this split from the best
/// one". The range is read off the detection scan's own cost curve;
/// it is not a confidence interval from a separate model.
pub const RANGE_CHI2: f64 = 3.84;

/// The located range around `best`: the maximal run of split points
/// in `costs` (split, cost pairs in increasing split order) that
/// contains `best` and whose costs stay within `RANGE_CHI2 * sigma2`
/// of the best cost. `sigma2` is the residual variance at the best
/// split.
fn located_range(costs: &[(usize, f64)], best: usize, sigma2: f64) -> (usize, usize) {
    let Some(pos) = costs.iter().position(|(k, _)| *k == best) else {
        return (best, best);
    };
    let bar = costs[pos].1 + RANGE_CHI2 * sigma2.max(0.0);
    let mut lo = best;
    for (k, c) in costs[..pos].iter().rev() {
        if *c > bar {
            break;
        }
        lo = *k;
    }
    let mut hi = best;
    for (k, c) in &costs[pos + 1..] {
        if *c > bar {
            break;
        }
        hi = *k;
    }
    (lo, hi)
}

/// The two-mean squared-error cost of every admissible split of
/// `seg`, as (split, cost) pairs, via prefix sums.
fn two_mean_costs(seg: &[f64], min_segment: usize) -> Vec<(usize, f64)> {
    let m = seg.len();
    if m < 2 * min_segment.max(1) {
        return Vec::new();
    }
    let mut pre = vec![0.0f64; m + 1];
    let mut pre2 = vec![0.0f64; m + 1];
    for i in 0..m {
        pre[i + 1] = pre[i] + seg[i];
        pre2[i + 1] = pre2[i] + seg[i] * seg[i];
    }
    let sse = |a: usize, b: usize| -> f64 {
        let n = (b - a) as f64;
        let s = pre[b] - pre[a];
        let s2 = pre2[b] - pre2[a];
        (s2 - s * s / n).max(0.0)
    };
    (min_segment..=m - min_segment)
        .map(|k| (k, sse(0, k) + sse(k, m)))
        .collect()
}

/// The located range of a two-mean break in `seg` (the series the
/// break was scanned on), from its own cost curve.
fn two_mean_range(seg: &[f64], best: usize, min_segment: usize) -> (usize, usize) {
    let costs = two_mean_costs(seg, min_segment);
    let Some(&(_, best_cost)) = costs.iter().find(|(k, _)| *k == best) else {
        return (best, best);
    };
    let sigma2 = best_cost / (seg.len().saturating_sub(2)).max(1) as f64;
    located_range(&costs, best, sigma2)
}

pub fn level_breaks(values: &[f64], cfg: &BreaksConfig) -> Vec<FoundBreak> {
    if values.len() < 2 * cfg.min_segment || cfg.max_breaks == 0 {
        return Vec::new();
    }
    if values.iter().any(|v| !v.is_finite()) {
        return Vec::new();
    }
    let mut out = Vec::new();
    scan(values, 0, values.len(), cfg, &mut out);
    out.sort_by_key(|b| b.index);
    out
}

fn scan(values: &[f64], start: usize, end: usize, cfg: &BreaksConfig, out: &mut Vec<FoundBreak>) {
    if out.len() >= cfg.max_breaks || end - start < 2 * cfg.min_segment {
        return;
    }
    let br = match single_break_l2(&values[start..end], cfg.min_segment) {
        Some(br) => br,
        None => return,
    };
    if br.gain_fraction < cfg.min_train_gain {
        return;
    }
    let left_slice = &values[start..start + br.index];
    let right_slice = &values[start + br.index..end];
    let left = left_slice.iter().sum::<f64>() / left_slice.len() as f64;
    let right = right_slice.iter().sum::<f64>() / right_slice.len() as f64;
    let (lo, hi) = two_mean_range(&values[start..end], br.index, cfg.min_segment);
    out.push(FoundBreak {
        index: start + br.index,
        lo: start + lo,
        hi: start + hi,
        kind: BreakKind::Level,
        train_gain: br.gain_fraction,
        left,
        right,
    });
    scan(values, start, start + br.index, cfg, out);
    scan(values, start + br.index, end, cfg, out);
}

/// Find the single best trend (slope) change point by comparing a one-line OLS
/// fit over the whole range against the best two-line OLS fit, in O(n) via
/// prefix sums. Returns `None` when no split clears the configured gain
/// threshold or when the input is unusable.
pub fn trend_break(values: &[f64], times: &[f64], cfg: &BreaksConfig) -> Option<FoundBreak> {
    let n = values.len();
    if n != times.len() {
        return None;
    }
    if n < cfg.min_segment.saturating_mul(2) {
        return None;
    }
    if values.iter().any(|v| !v.is_finite()) || times.iter().any(|t| !t.is_finite()) {
        return None;
    }

    // Shift times so the first sample is at the origin for numerical stability.
    let t0 = times.first().copied().unwrap_or(0.0);

    // Prefix sums (length n + 1) for u, y, u*u, u*y, y*y.
    let mut pu = vec![0.0f64; n + 1];
    let mut py = vec![0.0f64; n + 1];
    let mut puu = vec![0.0f64; n + 1];
    let mut puy = vec![0.0f64; n + 1];
    let mut pyy = vec![0.0f64; n + 1];
    for i in 0..n {
        let u = times[i] - t0;
        let y = values[i];
        pu[i + 1] = pu[i] + u;
        py[i + 1] = py[i] + y;
        puu[i + 1] = puu[i] + u * u;
        puy[i + 1] = puy[i] + u * y;
        pyy[i + 1] = pyy[i] + y * y;
    }

    // OLS fit of the segment [a, b) from the prefix sums.
    // Returns (slope, sse), or None when the fit is invalid.
    let seg_fit = |a: usize, b: usize| -> Option<(f64, f64)> {
        let n_seg = (b - a) as f64;
        let su = pu[b] - pu[a];
        let sy = py[b] - py[a];
        let suu = puu[b] - puu[a];
        let suy = puy[b] - puy[a];
        let syy = pyy[b] - pyy[a];
        let denom = n_seg * suu - su * su;
        if !denom.is_finite() || denom <= 0.0 {
            return None;
        }
        let slope = (n_seg * suy - su * sy) / denom;
        let intercept = (sy - slope * su) / n_seg;
        let sse = (syy - intercept * sy - slope * suy).max(0.0);
        Some((slope, sse))
    };

    // One-line fit over the whole range.
    let (_, sse_one) = seg_fit(0, n)?;
    if sse_one <= 1e-12 {
        return None;
    }

    // Best two-line fit over all admissible split points.
    let mut best_total = f64::INFINITY;
    let mut best_k: Option<usize> = None;
    let mut best_left = 0.0f64;
    let mut best_right = 0.0f64;
    let mut costs: Vec<(usize, f64)> = Vec::new();

    for k in cfg.min_segment..=n - cfg.min_segment {
        let (slope_l, sse_l) = match seg_fit(0, k) {
            Some(v) => v,
            None => continue,
        };
        let (slope_r, sse_r) = match seg_fit(k, n) {
            Some(v) => v,
            None => continue,
        };
        let total = sse_l + sse_r;
        costs.push((k, total));
        if total < best_total {
            best_total = total;
            best_k = Some(k);
            best_left = slope_l;
            best_right = slope_r;
        }
    }

    let k_best = best_k?;
    let gain = (sse_one - best_total) / sse_one;
    if gain < cfg.min_train_gain {
        return None;
    }

    let sigma2 = best_total / (n.saturating_sub(4)).max(1) as f64;
    let (lo, hi) = located_range(&costs, k_best, sigma2);
    Some(FoundBreak {
        index: k_best,
        lo,
        hi,
        kind: BreakKind::Trend,
        train_gain: gain,
        left: best_left,
        right: best_right,
    })
}

pub fn variance_break(values: &[f64], cfg: &BreaksConfig) -> Option<FoundBreak> {
    if values.len() < 2 * cfg.min_segment {
        return None;
    }
    if values.iter().any(|v| !v.is_finite()) {
        return None;
    }

    let n = values.len() as f64;
    let mean = values.iter().sum::<f64>() / n;
    let sq: Vec<f64> = values.iter().map(|v| (v - mean) * (v - mean)).collect();

    let br = crate::regimes::single_break_l2(&sq, cfg.min_segment)?;

    if br.gain_fraction < cfg.min_train_gain {
        return None;
    }

    let pop_var = |seg: &[f64]| -> f64 {
        if seg.is_empty() {
            return 0.0;
        }
        let m = seg.len() as f64;
        let seg_mean = seg.iter().sum::<f64>() / m;
        seg.iter()
            .map(|v| (v - seg_mean) * (v - seg_mean))
            .sum::<f64>()
            / m
    };

    let left = pop_var(&values[..br.index]);
    let right = pop_var(&values[br.index..]);

    // The scan ran on the squared deviations, so the located range
    // is read off that series' two-mean cost curve.
    let (lo, hi) = two_mean_range(&sq, br.index, cfg.min_segment);
    Some(FoundBreak {
        index: br.index,
        lo,
        hi,
        kind: BreakKind::Variance,
        train_gain: br.gain_fraction,
        left,
        right,
    })
}

use onceover_core::{TypedCol, TypedTable};
use onceover_report::{EvidenceBasis, Finding, Method, Pattern};
use serde_json::json;
use std::collections::BTreeMap;

fn time_at(col: &TypedCol, row: usize) -> Option<Tick> {
    match col {
        TypedCol::Date { vals } => vals[row].map(i128::from),
        TypedCol::Datetime { .. } => col.datetime_micros(row).map(i128::from),
        TypedCol::I64 { vals } => vals.get(row).flatten().map(i128::from),
        TypedCol::U64 { vals } => vals.at(row).map(i128::from),
        _ => None,
    }
}

fn numeric_at(col: &TypedCol, row: usize) -> Option<f64> {
    let v = match col {
        TypedCol::I64 { vals } => vals.get(row)?.map(|v| v as f64),
        TypedCol::U64 { vals } => vals.get(row)?.map(|v| v as f64),
        TypedCol::F64 { vals } => vals.get(row)?,
        _ => None,
    }?;
    v.is_finite().then_some(v)
}

fn is_holdout(row: u32) -> bool {
    let mut x = row as u64 ^ 0xD16A_0057_5EED;
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d049bb133111eb);
    (x ^ (x >> 31)).is_multiple_of(5)
}

fn mean(values: &[f64]) -> f64 {
    values.iter().sum::<f64>() / values.len() as f64
}

fn pop_variance(values: &[f64], mean: f64) -> f64 {
    values.iter().map(|v| (v - mean) * (v - mean)).sum::<f64>() / values.len() as f64
}

fn ols(ts: &[f64], ys: &[f64]) -> Option<(f64, f64)> {
    if ts.len() < 2 {
        return None;
    }
    let n = ts.len() as f64;
    let st: f64 = ts.iter().sum();
    let sy: f64 = ys.iter().sum();
    let stt: f64 = ts.iter().map(|t| t * t).sum();
    let sty: f64 = ts.iter().zip(ys).map(|(t, y)| t * y).sum();
    let denom = n * stt - st * st;
    if denom <= 0.0 || !denom.is_finite() {
        return None;
    }
    let slope = (n * sty - st * sy) / denom;
    let intercept = (sy - slope * st) / n;
    Some((slope, intercept))
}

fn line_sse(ts: &[f64], ys: &[f64], slope: f64, intercept: f64) -> f64 {
    ts.iter()
        .zip(ys)
        .map(|(t, y)| {
            let d = y - (slope * t + intercept);
            d * d
        })
        .sum()
}

/// The time axis a series is scanned along. Date keys are days,
/// datetime keys are microseconds; an integer axis (a declared
/// `hints.time` column, a year-like integer column when no date
/// column exists, or a strictly increasing integer sequence
/// column) uses its raw values as keys and labels.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Axis {
    Date,
    Datetime,
    Integer,
}

/// Axis tick. Dates and datetimes stay in their i64 ranges; an
/// integer axis may be an unsigned Polars column with values above
/// i64::MAX, so scanning it through i64 would silently drop rows.
type Tick = i128;

fn display_time(axis: Axis, t: Tick) -> String {
    match axis {
        // Date/datetime helpers take i64; an i128 tick on either
        // axis can only have come from an i64 source value.
        Axis::Datetime => onceover_core::dateutil::iso_datetime(t as i64),
        Axis::Date => onceover_core::dateutil::iso_date(t as i64),
        Axis::Integer => t.to_string(),
    }
}

/// JSON raw tick without narrowing a U64 axis through i64 or f64.
fn tick_json(t: Tick) -> serde_json::Value {
    if t >= 0 && t <= u64::MAX as Tick {
        json!(t as u64)
    } else {
        json!(t as i64)
    }
}

#[allow(clippy::too_many_arguments)]
fn make_finding(
    pattern: Pattern,
    column: &str,
    time_column: &str,
    claim: String,
    holdout_gain: f64,
    metrics: BTreeMap<String, serde_json::Value>,
    algorithm: &str,
    provenance: &str,
) -> Finding {
    Finding::new(
        pattern,
        BTreeMap::from([
            ("column".into(), json!(column)),
            ("time_column".into(), json!(time_column)),
        ]),
        claim,
        EvidenceBasis::Estimated,
        (0.6 + 0.25 * holdout_gain).min(0.9),
        metrics,
        Some(
            "check for changes in collection, processing, or business behavior around this date"
                .into(),
        ),
        Method::new("breaks", algorithm, provenance),
    )
}

fn level_findings(
    column: &str,
    time_column: &str,
    axis: Axis,
    train: &[(Tick, f64)],
    holdout: &[(Tick, f64)],
    cfg: &BreaksConfig,
) -> Vec<Finding> {
    level_findings_grouped(column, time_column, axis, train, holdout, cfg, None)
}

fn level_findings_grouped(
    column: &str,
    time_column: &str,
    axis: Axis,
    train: &[(Tick, f64)],
    holdout: &[(Tick, f64)],
    cfg: &BreaksConfig,
    group: Option<(&str, &str)>,
) -> Vec<Finding> {
    let train_values: Vec<f64> = train.iter().map(|&(_, v)| v).collect();
    let breaks = level_breaks(&train_values, cfg);
    if breaks.is_empty() {
        return Vec::new();
    }

    let boundaries: Vec<Tick> = breaks.iter().map(|b| train[b.index].0).collect();

    let n_segments = breaks.len() + 1;
    let mut seg_means: Vec<f64> = Vec::with_capacity(n_segments);
    for j in 0..n_segments {
        let start = if j == 0 { 0 } else { breaks[j - 1].index };
        let end = if j < breaks.len() {
            breaks[j].index
        } else {
            train_values.len()
        };
        seg_means.push(mean(&train_values[start..end]));
    }

    let assignment: Vec<usize> = holdout
        .iter()
        .map(|&(t, _)| boundaries.iter().filter(|&&bt| t >= bt).count())
        .collect();

    let mut holdout_counts = vec![0usize; n_segments];
    for &seg in &assignment {
        holdout_counts[seg] += 1;
    }
    if holdout_counts.iter().any(|&c| c < 10) {
        return Vec::new();
    }

    let global_mean = mean(&train_values);
    let mut sse_base = 0.0;
    let mut sse_piece = 0.0;
    for (&seg, &(_, y)) in assignment.iter().zip(holdout.iter()) {
        sse_base += (y - global_mean) * (y - global_mean);
        let m = seg_means[seg];
        sse_piece += (y - m) * (y - m);
    }
    if sse_base <= 1e-12 {
        return Vec::new();
    }
    let gain = (sse_base - sse_piece) / sse_base;
    if gain < cfg.min_holdout_gain {
        return Vec::new();
    }

    // Bespoke evidence payload for level-shift findings: the full
    // training segmentation the per-breakpoint findings are drawn
    // from, one row per segment.
    let segments_json: Vec<serde_json::Value> = (0..n_segments)
        .map(|j| {
            let start = if j == 0 { 0 } else { breaks[j - 1].index };
            let end = if j < breaks.len() {
                breaks[j].index
            } else {
                train.len()
            };
            json!({
                "segment": j + 1,
                "from": display_time(axis, train[start].0),
                "to": display_time(axis, train[end - 1].0),
                "rows": end - start,
                "mean": seg_means[j],
            })
        })
        .collect();

    let provenance = if group.is_some() {
        "binary segmentation over one-break L2 scans within a subgroup; holdout validation (onceover)"
    } else {
        "binary segmentation over one-break L2 scans; holdout validation (onceover)"
    };

    let mut findings = Vec::with_capacity(breaks.len());
    for j in 0..breaks.len() {
        let display = display_time(axis, boundaries[j]);
        let range_start = train[breaks[j].lo].0;
        let range_end = train[breaks[j].hi].0;
        let range_start_display = display_time(axis, range_start);
        let range_end_display = display_time(axis, range_end);
        let claim = if let Some((gcol, gval)) = group {
            format!(
                "{} level shifts along {} between {} and {} (best estimate {}) within {} = {}: mean {} before, {} after; the training-selected segmentation reduces holdout squared error by {:.1}%",
                column,
                time_column,
                range_start_display,
                range_end_display,
                display,
                gcol,
                gval,
                crate::fmt_float(seg_means[j]),
                crate::fmt_float(seg_means[j + 1]),
                100.0 * gain
            )
        } else {
            format!(
                "{} level shifts along {} between {} and {} (best estimate {}): mean {} before, {} after; the training-selected segmentation reduces holdout squared error by {:.1}%",
                column,
                time_column,
                range_start_display,
                range_end_display,
                display,
                crate::fmt_float(seg_means[j]),
                crate::fmt_float(seg_means[j + 1]),
                100.0 * gain
            )
        };
        let mut metrics = BTreeMap::from([
            ("breakpoint".into(), json!(display)),
            ("breakpoint_raw".into(), tick_json(boundaries[j])),
            ("breakpoint_range_start".into(), json!(range_start_display)),
            ("breakpoint_range_start_raw".into(), tick_json(range_start)),
            ("breakpoint_range_end".into(), json!(range_end_display)),
            ("breakpoint_range_end_raw".into(), tick_json(range_end)),
            ("mean_before".into(), json!(seg_means[j])),
            ("mean_after".into(), json!(seg_means[j + 1])),
            ("train_gain".into(), json!(breaks[j].train_gain)),
            ("holdout_error_reduction".into(), json!(gain)),
            ("n_breaks".into(), json!(breaks.len())),
            ("n_train".into(), json!(train.len())),
            ("n_holdout".into(), json!(holdout.len())),
            (
                "validation".into(),
                json!("breakpoints and segment means learned on training rows; fixed segmentation evaluated on holdout; no p-value; the breakpoint range holds every split whose two-mean squared error is within 3.84 residual variances of the best split")
            ),
        ]);
        metrics.insert("segments".into(), json!(segments_json.clone()));
        if let Some((gcol, gval)) = group {
            metrics.insert("group_column".into(), json!(gcol));
            metrics.insert("group_value".into(), json!(gval));
        }
        findings.push(make_finding(
            Pattern::LevelShift,
            column,
            time_column,
            claim,
            gain,
            metrics,
            "binary_segmentation",
            provenance,
        ));
    }
    findings
}

fn trend_finding(
    column: &str,
    time_column: &str,
    axis: Axis,
    train: &[(Tick, f64)],
    holdout: &[(Tick, f64)],
    cfg: &BreaksConfig,
) -> Option<Finding> {
    let train_values: Vec<f64> = train.iter().map(|(_, v)| *v).collect();
    let train_times_raw: Vec<f64> = train.iter().map(|(t, _)| *t as f64).collect();
    let tb = trend_break(&train_values, &train_times_raw, cfg)?;

    let t0 = train[0].0;
    let train_ts: Vec<f64> = train.iter().map(|(t, _)| (*t - t0) as f64).collect();

    let (slope_all, int_all) = ols(&train_ts, &train_values)?;
    let (slope_l, int_l) = ols(&train_ts[..tb.index], &train_values[..tb.index])?;
    let (slope_r, int_r) = ols(&train_ts[tb.index..], &train_values[tb.index..])?;

    let boundary = train[tb.index].0;

    let mut hold_all_ts: Vec<f64> = Vec::with_capacity(holdout.len());
    let mut hold_all_vals: Vec<f64> = Vec::with_capacity(holdout.len());
    let mut hold_left_ts: Vec<f64> = Vec::new();
    let mut hold_left_vals: Vec<f64> = Vec::new();
    let mut hold_right_ts: Vec<f64> = Vec::new();
    let mut hold_right_vals: Vec<f64> = Vec::new();

    for (t, v) in holdout {
        let ts = (*t - t0) as f64;
        hold_all_ts.push(ts);
        hold_all_vals.push(*v);
        if *t < boundary {
            hold_left_ts.push(ts);
            hold_left_vals.push(*v);
        } else {
            hold_right_ts.push(ts);
            hold_right_vals.push(*v);
        }
    }

    if hold_left_ts.len() < 10 || hold_right_ts.len() < 10 {
        return None;
    }

    let sse_base = line_sse(&hold_all_ts, &hold_all_vals, slope_all, int_all);
    let sse_piece = line_sse(&hold_left_ts, &hold_left_vals, slope_l, int_l)
        + line_sse(&hold_right_ts, &hold_right_vals, slope_r, int_r);

    if sse_base <= 1e-12 {
        return None;
    }
    let gain = (sse_base - sse_piece) / sse_base;
    if gain < cfg.min_holdout_gain {
        return None;
    }

    let display = display_time(axis, boundary);
    let range_start = train[tb.lo].0;
    let range_end = train[tb.hi].0;
    let range_start_display = display_time(axis, range_start);
    let range_end_display = display_time(axis, range_end);
    let claim = format!(
        "{} trend changes along {} between {} and {} (best estimate {}): slope {} before, {} after; the training-selected two-line model reduces holdout squared error by {:.1}%",
        column,
        time_column,
        range_start_display,
        range_end_display,
        display,
        crate::fmt_float(slope_l),
        crate::fmt_float(slope_r),
        100.0 * gain
    );

    let mut metrics = BTreeMap::from([
        ("breakpoint".into(), json!(display)),
        ("breakpoint_raw".into(), tick_json(boundary)),
        ("breakpoint_range_start".into(), json!(range_start_display)),
        ("breakpoint_range_start_raw".into(), tick_json(range_start)),
        ("breakpoint_range_end".into(), json!(range_end_display)),
        ("breakpoint_range_end_raw".into(), tick_json(range_end)),
        ("slope_before".into(), json!(slope_l)),
        ("slope_after".into(), json!(slope_r)),
        ("train_gain".into(), json!(tb.train_gain)),
        ("holdout_error_reduction".into(), json!(gain)),
        ("n_train".into(), json!(train.len())),
        ("n_holdout".into(), json!(holdout.len())),
        (
            "validation".into(),
            json!("breakpoint and slopes learned on training rows; fixed two-line model evaluated on holdout; no p-value; the breakpoint range holds every split whose two-line squared error is within 3.84 residual variances of the best split"),
        ),
    ]);
    // Bespoke evidence payload: the two fitted segments.
    metrics.insert(
        "segments".into(),
        json!([
            {
                "segment": 1,
                "from": display_time(axis, train[0].0),
                "to": display_time(axis, train[tb.index - 1].0),
                "rows": tb.index,
                "slope": slope_l,
            },
            {
                "segment": 2,
                "from": display,
                "to": display_time(axis, train[train.len() - 1].0),
                "rows": train.len() - tb.index,
                "slope": slope_r,
            },
        ]),
    );

    Some(make_finding(
        Pattern::TrendChange,
        column,
        time_column,
        claim,
        gain,
        metrics,
        "piecewise_linear_scan",
        "prefix-sum two-line OLS scan; holdout validation (onceover)",
    ))
}

fn variance_finding(
    column: &str,
    time_column: &str,
    axis: Axis,
    train: &[(Tick, f64)],
    holdout: &[(Tick, f64)],
    cfg: &BreaksConfig,
) -> Option<Finding> {
    let train_values: Vec<f64> = train.iter().map(|&(_, v)| v).collect();
    let vb = variance_break(&train_values, cfg)?;

    let boundary = train[vb.index].0;
    let left = &train_values[..vb.index];
    let right = &train_values[vb.index..];
    let m_l = mean(left);
    let m_r = mean(right);
    let v_l = pop_variance(left, m_l);
    let v_r = pop_variance(right, m_r);
    let m_g = mean(&train_values);
    let v_g = pop_variance(&train_values, m_g);

    let mut left_holdout: Vec<f64> = Vec::new();
    let mut right_holdout: Vec<f64> = Vec::new();
    for &(t, y) in holdout {
        if t < boundary {
            left_holdout.push(y);
        } else {
            right_holdout.push(y);
        }
    }
    if left_holdout.len() < 10 || right_holdout.len() < 10 {
        return None;
    }

    let sse_base: f64 = holdout
        .iter()
        .map(|&(_, y)| {
            let d = (y - m_g) * (y - m_g) - v_g;
            d * d
        })
        .sum();
    let sse_piece: f64 = left_holdout
        .iter()
        .map(|&y| {
            let d = (y - m_l) * (y - m_l) - v_l;
            d * d
        })
        .sum::<f64>()
        + right_holdout
            .iter()
            .map(|&y| {
                let d = (y - m_r) * (y - m_r) - v_r;
                d * d
            })
            .sum::<f64>();

    if sse_base <= 1e-12 {
        return None;
    }
    let gain = (sse_base - sse_piece) / sse_base;
    if gain < cfg.min_holdout_gain {
        return None;
    }

    let display = display_time(axis, boundary);
    let range_start = train[vb.lo].0;
    let range_end = train[vb.hi].0;
    let range_start_display = display_time(axis, range_start);
    let range_end_display = display_time(axis, range_end);
    let claim = format!(
        "{} variance changes along {} between {} and {} (best estimate {}): variance {} before, {} after; the training-selected split reduces holdout squared-deviation error by {:.1}%",
        column,
        time_column,
        range_start_display,
        range_end_display,
        display,
        crate::fmt_float(v_l),
        crate::fmt_float(v_r),
        100.0 * gain
    );

    let mut metrics = BTreeMap::from([
        ("breakpoint".into(), json!(display)),
        ("breakpoint_raw".into(), tick_json(boundary)),
        ("breakpoint_range_start".into(), json!(range_start_display)),
        ("breakpoint_range_start_raw".into(), tick_json(range_start)),
        ("breakpoint_range_end".into(), json!(range_end_display)),
        ("breakpoint_range_end_raw".into(), tick_json(range_end)),
        ("variance_before".into(), json!(v_l)),
        ("variance_after".into(), json!(v_r)),
        ("train_gain".into(), json!(vb.train_gain)),
        ("holdout_error_reduction".into(), json!(gain)),
        ("n_train".into(), json!(train.len())),
        ("n_holdout".into(), json!(holdout.len())),
        (
            "validation".into(),
            json!("breakpoint, segment means and variances learned on training rows; fixed split evaluated on holdout; no p-value; the breakpoint range holds every split whose squared-deviation cost is within 3.84 residual variances of the best split"),
        ),
    ]);
    // Bespoke evidence payload: the two segments of the split.
    metrics.insert(
        "segments".into(),
        json!([
            {
                "segment": 1,
                "from": display_time(axis, train[0].0),
                "to": display_time(axis, train[vb.index - 1].0),
                "rows": vb.index,
                "mean": m_l,
                "variance": v_l,
            },
            {
                "segment": 2,
                "from": display,
                "to": display_time(axis, train[train.len() - 1].0),
                "rows": train.len() - vb.index,
                "mean": m_r,
                "variance": v_r,
            },
        ]),
    );

    Some(make_finding(
        Pattern::VarianceChange,
        column,
        time_column,
        claim,
        gain,
        metrics,
        "squared_deviation_scan",
        "one-break L2 scan of squared deviations; holdout validation (onceover)",
    ))
}

/// Number of contiguous time blocks the prescore compares.
const PRESCORE_BLOCKS: usize = 16;

/// Number of largest absolute deviations whose share of the
/// total absolute deviation forms the prescore's excursion
/// component.
const PRESCORE_TOP_POINTS: usize = 10;

/// Share of a series' total variance that sits between the
/// means of `blocks` contiguous blocks (eta-squared). A series
/// whose level moves between blocks scores near 1; stationary
/// noise scores near (blocks - 1) / (n - 1).
fn eta_squared_blocks(xs: &[f64], blocks: usize) -> f64 {
    let n = xs.len();
    if n == 0 {
        return 0.0;
    }
    let grand = xs.iter().sum::<f64>() / n as f64;
    let total: f64 = xs.iter().map(|&x| (x - grand) * (x - grand)).sum();
    if total <= 0.0 {
        return 0.0;
    }
    let blocks = blocks.min(n);
    let mut between = 0.0f64;
    for b in 0..blocks {
        let lo = b * n / blocks;
        let hi = (b + 1) * n / blocks;
        if hi > lo {
            let m = xs[lo..hi].iter().sum::<f64>() / (hi - lo) as f64;
            between += (hi - lo) as f64 * (m - grand) * (m - grand);
        }
    }
    crate::dep::eta_squared(between, total)
}

/// Cheap whole-population prescore for one series' values in
/// time order: the largest of three components, one per break
/// family the scan reports. The between-block variance share of
/// the values themselves ranks level and trend breaks; the same
/// share computed on the squared deviations from the mean ranks
/// variance breaks (a variance break is a level break in the
/// squared series); and the share of the total absolute
/// deviation from the median held by the largest few points
/// ranks transient excursions. Column position plays no part.
fn prescore(values: &[f64]) -> f64 {
    let n = values.len();
    if n < 2 {
        return 0.0;
    }
    let mean = values.iter().sum::<f64>() / n as f64;
    let level = eta_squared_blocks(values, PRESCORE_BLOCKS);
    let squared: Vec<f64> = values.iter().map(|&v| (v - mean) * (v - mean)).collect();
    let variance = eta_squared_blocks(&squared, PRESCORE_BLOCKS);
    let mut scratch = values.to_vec();
    let median = {
        let (_, pivot, _) = scratch.select_nth_unstable_by(n / 2, |a, b| a.total_cmp(b));
        *pivot
    };
    let mut devs: Vec<f64> = values.iter().map(|&v| (v - median).abs()).collect();
    let total_dev: f64 = devs.iter().sum();
    let excursion = if total_dev <= 0.0 {
        0.0
    } else {
        let k = PRESCORE_TOP_POINTS.min(n - 1);
        if k == 0 {
            0.0
        } else {
            devs.select_nth_unstable_by(k, |a, b| b.total_cmp(a));
            devs[..k].iter().sum::<f64>() / total_dev
        }
    };
    level.max(variance).max(excursion)
}

pub fn profile_breaks(
    table: &TypedTable,
    excluded: &[usize],
    cfg: &BreaksConfig,
    time_hint: Option<&str>,
    hinted_only: bool,
) -> (Vec<Finding>, String) {
    // Axis selection, in order: a declared `hints.time` column of a
    // date, datetime, or integer type; the first date/datetime
    // column; a year-like integer column (every present value in
    // 1900..=2100, at least 8 distinct); a strictly increasing
    // integer sequence column (at least 99% of adjacent present
    // pairs increasing, at least 48 distinct values). Panels keyed
    // by integer years are the common case the third rule exists
    // for; the sequence rule admits row-order indices and other
    // declared-order integer axes. With `hinted_only` only the
    // hinted axis is used: the caller named the one axis a default
    // run may scan along (the frame's time axis or a declared
    // `ordered_axis`), and the pass picks no axis of its own.
    fn axis_of(col: &TypedCol) -> Option<Axis> {
        match col {
            TypedCol::Date { .. } => Some(Axis::Date),
            TypedCol::Datetime { .. } => Some(Axis::Datetime),
            TypedCol::I64 { .. } | TypedCol::U64 { .. } => Some(Axis::Integer),
            _ => None,
        }
    }
    let hinted = time_hint
        .and_then(|name| table.names.iter().position(|n| n == name))
        .and_then(|i| axis_of(&table.cols[i]).map(|a| (i, a)));
    let auto_date = table.cols.iter().enumerate().find_map(|(i, c)| match c {
        TypedCol::Date { .. } => Some((i, Axis::Date)),
        TypedCol::Datetime { .. } => Some((i, Axis::Datetime)),
        _ => None,
    });
    let year_like = table.cols.iter().enumerate().find_map(|(i, c)| match c {
        TypedCol::I64 { vals } => {
            let present: Vec<i64> = vals.iter().flatten().copied().collect();
            let mut distinct = present.clone();
            distinct.sort_unstable();
            distinct.dedup();
            let year_like = !present.is_empty()
                && distinct.len() >= 8
                && present.iter().all(|&v| (1900..=2100).contains(&v));
            year_like.then_some((i, Axis::Integer))
        }
        TypedCol::U64 { vals } => {
            let present: Vec<u64> = vals.iter().flatten().copied().collect();
            let mut distinct = present.clone();
            distinct.sort_unstable();
            distinct.dedup();
            let year_like = !present.is_empty()
                && distinct.len() >= 8
                && present.iter().all(|&v| (1900..=2100).contains(&v));
            year_like.then_some((i, Axis::Integer))
        }
        _ => None,
    });
    // A strictly increasing integer sequence in row order (#273):
    // a declared order the rows already follow — a sample index, a
    // dose step, a reading number. At least 99% of adjacent present
    // pairs increase and at least 48 distinct values are present.
    let sequence = table.cols.iter().enumerate().find_map(|(i, c)| {
        let present: Vec<Tick> = match c {
            TypedCol::I64 { vals } => vals.iter().flatten().copied().map(i128::from).collect(),
            TypedCol::U64 { vals } => (0..table.n)
                .filter_map(|r| vals.at(r))
                .map(i128::from)
                .collect(),
            _ => return None,
        };
        if present.len() < 48 {
            return None;
        }
        let pairs = present.len() - 1;
        let increasing = present.windows(2).filter(|w| w[1] > w[0]).count();
        let mut distinct = present.clone();
        distinct.sort_unstable();
        distinct.dedup();
        let is_sequence = distinct.len() >= 48 && increasing as f64 >= 0.99 * pairs as f64;
        is_sequence.then_some((i, Axis::Integer))
    });
    let chosen = if hinted_only {
        hinted
    } else {
        hinted.or(auto_date).or(year_like).or(sequence)
    };
    let (time_col, axis) = match chosen {
        Some(pair) => pair,
        None => {
            return (
                Vec::new(),
                if hinted_only {
                    match time_hint {
                        Some(name) => format!(
                            "the axis {name} named for the break scan is not a date, datetime, \
                             or integer column; break scan skipped"
                        ),
                        None => "no axis named for the break scan; break scan skipped".to_string(),
                    }
                } else {
                    "no date, datetime, year-like integer, or sequence column; break scan skipped"
                        .to_string()
                },
            )
        }
    };
    let time_name = table.names[time_col].as_str();

    let mut timed: Vec<(Tick, u32)> = (0..table.n)
        .filter_map(|r| time_at(&table.cols[time_col], r).map(|t| (t, r as u32)))
        .collect();
    timed.sort_by_key(|&(t, _)| t);

    if timed.len() > cfg.row_cap {
        let pos = onceover_core::positional_rows(timed.len(), cfg.row_cap);
        timed = pos.iter().map(|&p| timed[p as usize]).collect();
    }

    let series: Vec<usize> = (0..table.cols.len())
        .filter(|&i| table.cols[i].is_numeric() && i != time_col && !excluded.contains(&i))
        .collect();
    let eligible = series.len();
    let capped = eligible > cfg.series_cap;

    // Prescore every eligible series before the series cap
    // binds, so the cap spends on signal rather than on column
    // position (issue #126). The prescore reads each series'
    // values once, in time order; the values are rebuilt for
    // the scanned subset, so nothing per-series is retained
    // across the cap. The scanned set is iterated in column
    // order, so an uncapped run is unchanged.
    let mut scored: Vec<(usize, f64)> = series
        .iter()
        .map(|&col| {
            let values: Vec<f64> = timed
                .iter()
                .filter_map(|&(_, r)| numeric_at(&table.cols[col], r as usize))
                .collect();
            let score = if values.len() < 2 * cfg.min_segment + 40 {
                0.0
            } else {
                prescore(&values)
            };
            (col, score)
        })
        .collect();
    scored.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    let mut chosen: Vec<usize> = scored
        .iter()
        .take(cfg.series_cap)
        .map(|&(col, _)| col)
        .collect();
    chosen.sort_unstable();
    let scanned_count = chosen.len();

    let mut findings: Vec<Finding> = Vec::new();
    let mut skipped = 0usize;

    for col in &chosen {
        let name = table.names[*col].as_str();
        let points: Vec<(Tick, u32, f64)> = timed
            .iter()
            .filter_map(|&(t, r)| numeric_at(&table.cols[*col], r as usize).map(|v| (t, r, v)))
            .collect();
        if points.len() < 2 * cfg.min_segment + 40 {
            skipped += 1;
            continue;
        }
        findings.extend(excursion_findings(name, time_name, axis, &points, cfg));
        let train: Vec<(Tick, f64)> = points
            .iter()
            .filter(|&&(_, r, _)| !is_holdout(r))
            .map(|&(t, _, v)| (t, v))
            .collect();
        let holdout: Vec<(Tick, f64)> = points
            .iter()
            .filter(|&&(_, r, _)| is_holdout(r))
            .map(|&(t, _, v)| (t, v))
            .collect();
        if train.len() < 2 * cfg.min_segment || holdout.len() < 20 {
            skipped += 1;
            continue;
        }
        let level_fs = level_findings(name, time_name, axis, &train, &holdout, cfg);
        let had_global_level = !level_fs.is_empty();
        findings.extend(level_fs);
        if let Some(f) = trend_finding(name, time_name, axis, &train, &holdout, cfg) {
            findings.push(f);
        }
        if let Some(f) = variance_finding(name, time_name, axis, &train, &holdout, cfg) {
            findings.push(f);
        }
        findings.extend(subgroup_findings(
            table,
            time_name,
            axis,
            name,
            &points,
            had_global_level,
            cfg,
        ));
    }

    let mut coverage = format!(
        "{} of {} numeric series scanned along {} over {} time-ordered rows, {} skipped, {} findings; training-selected, holdout-validated",
        scanned_count,
        eligible,
        time_name,
        timed.len(),
        skipped,
        findings.len()
    );
    if capped {
        let mut is_chosen = vec![false; table.cols.len()];
        for &col in &chosen {
            is_chosen[col] = true;
        }
        let not_scanned: Vec<&str> = series
            .iter()
            .filter(|&&c| !is_chosen[c])
            .map(|&c| table.names[c].as_str())
            .collect();
        let total_unscanned = not_scanned.len();
        let shown = total_unscanned.min(40);
        let mut names = not_scanned[..shown].join(", ");
        if total_unscanned > shown {
            names.push_str(&format!(", and {} more", total_unscanned - shown));
        }
        coverage.push_str(&format!(
            "; series cap {} bound: {} of {} eligible series scanned, chosen by prescore \
             (between-block variance shares of the series and of its squared deviations, \
             and largest-point deviation share), not column order; not scanned: {}",
            cfg.series_cap, scanned_count, eligible, names
        ));
    }

    (findings, coverage)
}

fn group_key(col: &TypedCol, row: usize) -> Option<String> {
    match col {
        TypedCol::Str { vals } => vals.get(row).copied().flatten().map(str::to_owned),
        TypedCol::StrOwned { vals } => vals.get(row).cloned().flatten(),
        _ => None,
    }
}

fn subgroup_findings(
    table: &TypedTable,
    time_column: &str,
    axis: Axis,
    series_name: &str,
    points: &[(Tick, u32, f64)],
    had_global_level: bool,
    cfg: &BreaksConfig,
) -> Vec<Finding> {
    if cfg.max_groups == 0 || had_global_level {
        return Vec::new();
    }
    let mut findings: Vec<Finding> = Vec::new();
    let mut used = 0usize;
    for (gi, gcol) in table.cols.iter().enumerate() {
        if used >= cfg.max_groups {
            break;
        }
        if !matches!(gcol, TypedCol::Str { .. } | TypedCol::StrOwned { .. }) {
            continue;
        }
        let mut groups: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for (pos, &(_, r, _)) in points.iter().enumerate() {
            if let Some(k) = group_key(gcol, r as usize) {
                groups.entry(k).or_default().push(pos);
            }
        }
        if groups.len() < 2 || groups.len() > cfg.max_group_levels {
            continue;
        }
        used += 1;
        let gname = table.names[gi].as_str();
        for (key, positions) in &groups {
            if positions.len() < cfg.min_group_rows {
                continue;
            }
            let gtrain: Vec<(Tick, f64)> = positions
                .iter()
                .copied()
                .filter(|&p| !is_holdout(points[p].1))
                .map(|p| (points[p].0, points[p].2))
                .collect();
            let ghost: Vec<(Tick, f64)> = positions
                .iter()
                .copied()
                .filter(|&p| is_holdout(points[p].1))
                .map(|p| (points[p].0, points[p].2))
                .collect();
            if gtrain.len() < 2 * cfg.min_segment || ghost.len() < 20 {
                continue;
            }
            findings.extend(level_findings_grouped(
                series_name,
                time_column,
                axis,
                &gtrain,
                &ghost,
                cfg,
                Some((gname, key.as_str())),
            ));
        }
    }
    findings
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Lcg(u64);

    impl Lcg {
        fn next_u64(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x >> 12;
            x ^= x << 25;
            x ^= x >> 27;
            self.0 = x;
            x.wrapping_mul(0x2545F4914F6CDD1D)
        }

        fn next_f64(&mut self) -> f64 {
            (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
        }

        fn noise(&mut self, scale: f64) -> f64 {
            (self.next_f64() + self.next_f64() + self.next_f64() - 1.5) * scale
        }
    }

    fn test_cfg() -> BreaksConfig {
        BreaksConfig {
            min_segment: 10,
            min_train_gain: 0.10,
            ..Default::default()
        }
    }

    #[test]
    fn prescore_ranks_level_break_above_noise() {
        let n = 2000;
        let mut rng = Lcg(1234);
        let noise: Vec<f64> = (0..n).map(|_| rng.noise(2.0)).collect();
        let mut rng = Lcg(99);
        let level: Vec<f64> = (0..n)
            .map(|i| {
                if i < n / 2 {
                    rng.noise(2.0)
                } else {
                    4.0 + rng.noise(2.0)
                }
            })
            .collect();
        assert!(
            prescore(&level) > 0.5,
            "level prescore {} should be large",
            prescore(&level)
        );
        assert!(
            prescore(&level) > 5.0 * prescore(&noise),
            "level {} vs noise {}",
            prescore(&level),
            prescore(&noise)
        );
    }

    #[test]
    fn prescore_ranks_variance_break_above_noise() {
        let n = 2000;
        let mut rng = Lcg(1234);
        let noise: Vec<f64> = (0..n).map(|_| rng.noise(2.0)).collect();
        let mut rng = Lcg(7);
        let variance: Vec<f64> = (0..n)
            .map(|i| {
                if i < n / 2 {
                    rng.noise(2.0)
                } else {
                    rng.noise(6.0)
                }
            })
            .collect();
        assert!(
            prescore(&variance) > 3.0 * prescore(&noise),
            "variance {} vs noise {}",
            prescore(&variance),
            prescore(&noise)
        );
    }

    #[test]
    fn prescore_ranks_transient_spike_above_noise() {
        let n = 2000;
        let mut rng = Lcg(1234);
        let noise: Vec<f64> = (0..n).map(|_| rng.noise(2.0)).collect();
        let mut rng = Lcg(5);
        let mut spike: Vec<f64> = (0..n).map(|_| rng.noise(2.0)).collect();
        for v in spike.iter_mut().skip(1000).take(10) {
            *v += 12.0;
        }
        assert!(
            prescore(&spike) > 3.0 * prescore(&noise),
            "spike {} vs noise {}",
            prescore(&spike),
            prescore(&noise)
        );
    }

    /// A table with a date axis and `n_shifted + n_flat` numeric
    /// series: the shifted ones step from 0 to 10 halfway (prescore
    /// near 1), the flat ones are constant (prescore exactly 0), so
    /// the prescore ranking — and therefore the set the series cap
    /// leaves unscanned — is known exactly.
    fn cap_table(n_shifted: usize, n_flat: usize) -> TypedTable<'static> {
        let n = 300usize;
        let mut rng = Lcg(7);
        let mut names: Vec<String> = vec!["day".to_string()];
        let mut cols: Vec<TypedCol<'static>> = vec![TypedCol::Date {
            vals: (0..n).map(|d| Some(d as i32)).collect(),
        }];
        for k in 0..n_shifted {
            names.push(format!("shift_{k:02}"));
            let vals: Vec<Option<f64>> = (0..n)
                .map(|i| {
                    let base = if i < n / 2 { 0.0 } else { 10.0 };
                    Some(base + rng.noise(0.5))
                })
                .collect();
            cols.push(TypedCol::F64 { vals: vals.into() });
        }
        for k in 0..n_flat {
            names.push(format!("flat_{k:02}"));
            let vals: Vec<Option<f64>> = (0..n).map(|_| Some(1.0)).collect();
            cols.push(TypedCol::F64 { vals: vals.into() });
        }
        TypedTable {
            n,
            names,
            dtypes: vec!["float64".to_string(); n_shifted + n_flat + 1],
            cols,
            row_keys_cache: std::sync::OnceLock::new(),
        }
    }

    #[test]
    fn cap_binds_states_unscanned_series_in_coverage() {
        // 20 eligible series against the default cap of 16: the
        // four constant series rank last on prescore and are the
        // ones left unscanned. The unscanned set is a statement
        // about the examination, not about the data: it is stated
        // in the pass's coverage, and no finding carries it.
        let table = cap_table(16, 4);
        let (findings, coverage) = profile_breaks(&table, &[], &test_cfg(), None, false);
        assert!(
            findings.iter().all(|f| !f.claim.contains("did not scan")),
            "findings: {findings:?}"
        );
        assert!(
            coverage.contains("series cap 16 bound: 16 of 20 eligible series scanned"),
            "coverage: {coverage}"
        );
        let tail = coverage.split("not scanned: ").nth(1).unwrap();
        for name in ["flat_00", "flat_01", "flat_02", "flat_03"] {
            assert!(tail.contains(name), "coverage: {coverage}");
        }
    }

    #[test]
    fn cap_not_reached_states_nothing() {
        // Exactly at the cap: every eligible series is scanned, so
        // no cap wording in coverage.
        let table = cap_table(12, 4);
        let (_findings, coverage) = profile_breaks(&table, &[], &test_cfg(), None, false);
        assert!(!coverage.contains("series cap"), "coverage: {coverage}");
    }

    #[test]
    fn level_shift_found_at_known_index() {
        let mut rng = Lcg(42);
        let values: Vec<f64> = (0..100)
            .map(|i| {
                if i < 50 {
                    rng.noise(0.6)
                } else {
                    5.0 + rng.noise(0.6)
                }
            })
            .collect();
        let breaks = level_breaks(&values, &test_cfg());
        assert_eq!(breaks.len(), 1);
        assert!((breaks[0].index as i64 - 50).abs() <= 3);
        assert!((breaks[0].left - 0.0).abs() < 0.5);
        assert!((breaks[0].right - 5.0).abs() < 0.5);
        assert!(breaks[0].kind == BreakKind::Level);
    }

    #[test]
    fn two_level_shifts_found() {
        let mut rng = Lcg(7);
        let values: Vec<f64> = (0..150)
            .map(|i| {
                let level = if i < 50 {
                    0.0
                } else if i < 100 {
                    4.0
                } else {
                    1.0
                };
                level + rng.noise(0.6)
            })
            .collect();
        let breaks = level_breaks(&values, &test_cfg());
        assert_eq!(breaks.len(), 2);
        assert!((breaks[0].index as i64 - 50).abs() <= 3);
        assert!((breaks[1].index as i64 - 100).abs() <= 3);
    }

    #[test]
    fn noise_only_yields_no_level_break() {
        let cfg = BreaksConfig {
            min_train_gain: 0.25,
            ..test_cfg()
        };
        let mut rng = Lcg(99);
        let values: Vec<f64> = (0..200).map(|_| rng.noise(2.0)).collect();
        assert!(level_breaks(&values, &cfg).is_empty());
    }

    #[test]
    fn trend_change_found() {
        let mut rng = Lcg(3);
        let times: Vec<f64> = (0..100).map(|i| i as f64).collect();
        let values: Vec<f64> = (0..100)
            .map(|i| {
                let t = i as f64;
                if i < 50 {
                    t + rng.noise(1.2)
                } else {
                    100.0 - t + rng.noise(1.2)
                }
            })
            .collect();
        let br = trend_break(&values, &times, &test_cfg()).expect("trend break");
        assert!((br.index as i64 - 50).abs() <= 4);
        assert!(br.left > 0.5);
        assert!(br.right < -0.5);
        assert!(br.kind == BreakKind::Trend);
    }

    #[test]
    fn variance_change_found() {
        let mut rng = Lcg(11);
        let values: Vec<f64> = (0..100)
            .map(|i| {
                if i < 50 {
                    rng.noise(0.7)
                } else {
                    rng.noise(4.2)
                }
            })
            .collect();
        let br = variance_break(&values, &test_cfg()).expect("variance break");
        assert!((br.index as i64 - 50).abs() <= 6);
        assert!(br.right > 4.0 * br.left);
        assert!(br.kind == BreakKind::Variance);
    }

    #[test]
    fn constant_series_yields_nothing() {
        let values = vec![3.0; 100];
        let times: Vec<f64> = (0..100).map(|i| i as f64).collect();
        assert!(level_breaks(&values, &test_cfg()).is_empty());
        assert!(variance_break(&values, &test_cfg()).is_none());
        assert!(trend_break(&values, &times, &test_cfg()).is_none());
    }

    #[test]
    fn empty_and_short_inputs() {
        let cfg = test_cfg();
        assert!(level_breaks(&[], &cfg).is_empty());
        assert!(level_breaks(&[1.0, 2.0, 3.0], &cfg).is_empty());
        assert!(variance_break(&[1.0, 2.0], &cfg).is_none());
        assert!(trend_break(&[1.0, 2.0], &[0.0], &cfg).is_none());
    }

    // -------------------------------------------------------------
    // Calibration regression tests (issue #361; record:
    // docs/benchmarks/2026-11-17-breaks-calibration.md). The
    // default bars (train 0.075, holdout 0.10, segment 30) were
    // set from a planted-break sweep at 16-64 series per cell.
    // These tests pin the two ends of that sweep at the shipped
    // defaults: planted breaks the previous bars (0.10 / 0.15)
    // almost never stated, and break-free shapes that stayed
    // silent at every swept cell.

    fn single_series_table(values: &[f64]) -> TypedTable<'static> {
        let n = values.len();
        TypedTable {
            n,
            names: vec!["day".to_string(), "value".to_string()],
            dtypes: vec!["float64".to_string(); 2],
            cols: vec![
                TypedCol::Date {
                    vals: (0..n).map(|d| Some(d as i32)).collect(),
                },
                TypedCol::F64 {
                    vals: values.iter().map(|v| Some(*v)).collect::<Vec<_>>().into(),
                },
            ],
            row_keys_cache: std::sync::OnceLock::new(),
        }
    }

    fn stated_breaks(values: &[f64]) -> Vec<(String, i64)> {
        let table = single_series_table(values);
        let (findings, _coverage) =
            profile_breaks(&table, &[], &BreaksConfig::default(), None, false);
        findings
            .iter()
            .filter_map(|f| {
                let kind = f.finding_type.as_deref()?;
                if !matches!(kind, "level_shift" | "trend_change" | "variance_change") {
                    return None;
                }
                let bp = f
                    .evidence
                    .first()
                    .and_then(|e| e.metrics.get("breakpoint_raw"))
                    .and_then(|v| v.as_i64())?;
                Some((kind.to_string(), bp))
            })
            .collect()
    }

    #[test]
    fn default_bars_keep_break_free_shapes_silent() {
        // iid noise at panel length.
        let mut rng = Lcg(4242);
        let iid: Vec<f64> = (0..609).map(|_| rng.noise(2.0)).collect();
        assert!(
            stated_breaks(&iid).is_empty(),
            "iid: {:?}",
            stated_breaks(&iid)
        );
        // A period-12 seasonal of amplitude 1 sigma over noise.
        let mut rng = Lcg(777);
        let seasonal: Vec<f64> = (0..609)
            .map(|i| (2.0 * std::f64::consts::PI * (i % 12) as f64 / 12.0).sin() + rng.noise(2.0))
            .collect();
        assert!(
            stated_breaks(&seasonal).is_empty(),
            "seasonal: {:?}",
            stated_breaks(&seasonal)
        );
        // AR(1) with rho = 0.5.
        let mut rng = Lcg(31337);
        let mut x = 0.0;
        let ar: Vec<f64> = (0..609)
            .map(|_| {
                x = 0.5 * x + rng.noise(2.0);
                x
            })
            .collect();
        assert!(
            stated_breaks(&ar).is_empty(),
            "ar(0.5): {:?}",
            stated_breaks(&ar)
        );
    }

    #[test]
    fn default_bars_state_variance_doubling_on_long_series() {
        // Sigma doubles at the midpoint of a 2,000-point series.
        // At the previous bars this was stated in 0 of 16 sweep
        // series; at the calibrated bars in 13 of 16.
        let mut rng = Lcg(2027);
        let values: Vec<f64> = (0..2000)
            .map(|i| {
                if i < 1000 {
                    rng.noise(2.0)
                } else {
                    rng.noise(4.0)
                }
            })
            .collect();
        let stated = stated_breaks(&values);
        assert!(
            stated
                .iter()
                .any(|(kind, bp)| kind == "variance_change" && (*bp - 1000).abs() <= 100),
            "stated: {stated:?}"
        );
    }

    #[test]
    fn default_bars_state_three_quarter_sigma_level_shift_on_long_series() {
        // A 0.75-sigma level shift at the midpoint of a
        // 2,000-point series. At the previous bars this was
        // stated in 1 of 16 sweep series; at the calibrated bars
        // in 10 of 16.
        let mut rng = Lcg(909);
        let values: Vec<f64> = (0..2000)
            .map(|i| {
                if i < 1000 {
                    rng.noise(2.0)
                } else {
                    0.75 + rng.noise(2.0)
                }
            })
            .collect();
        let stated = stated_breaks(&values);
        assert!(
            stated
                .iter()
                .any(|(kind, bp)| kind == "level_shift" && (*bp - 1000).abs() <= 100),
            "stated: {stated:?}"
        );
    }

    #[test]
    fn default_bars_do_not_break_ar09_long_series() {
        // AR(1) with rho = 0.9 and no planted break, 2,000
        // points. The previous bars stated a level shift on
        // about a third of such series in the sweep; the
        // calibrated bars on about 1 in 32. (Stronger
        // autocorrelation still defeats the interleaved holdout
        // at any bar setting; the sweep record carries the
        // rates.)
        let mut rng = Lcg(5150);
        let mut x = 0.0;
        let values: Vec<f64> = (0..2000)
            .map(|_| {
                x = 0.9 * x + rng.noise(2.0);
                x
            })
            .collect();
        let stated = stated_breaks(&values);
        assert!(
            !stated.iter().any(|(kind, _)| kind == "level_shift"),
            "stated: {stated:?}"
        );
    }
}

// ---------------------------------------------------------------------
// Transient excursions (issue #32): short deviations from a local
// baseline, grouped into events. The level/trend machinery above
// targets sustained shifts; the labeled events in the corpus's
// anomaly pack are excursions of a few points to a few days that the
// sustained-shift scans do not report.

fn median_of(vals: &[f64]) -> f64 {
    if vals.is_empty() {
        return 0.0;
    }
    onceover_core::stats::median(vals)
}

/// Points per week implied by the median interval between
/// consecutive timestamps, when the cadence divides a week evenly.
fn weekly_period(points: &[(Tick, u32, f64)], axis: Axis) -> Option<usize> {
    if points.len() < 3 || axis == Axis::Integer {
        // No calendar week exists on an abstract integer axis.
        return None;
    }
    let mut diffs: Vec<f64> = points
        .windows(2)
        .filter_map(|w| {
            let d = w[1].0 - w[0].0;
            (d > 0).then_some(d as f64)
        })
        .collect();
    if diffs.is_empty() {
        return None;
    }
    diffs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let step = diffs[diffs.len() / 2];
    let week = if axis == Axis::Datetime {
        7.0 * 86_400.0 * 1_000_000.0
    } else {
        7.0
    };
    let period = week / step;
    let rounded = period.round();
    if rounded >= 48.0 && (period - rounded).abs() < 0.01 {
        Some(rounded as usize)
    } else {
        None
    }
}

struct Excursion {
    start: usize,
    end: usize,
    peak: usize,
    peak_z: f64,
}

/// Family-wise bar for an event's flagged points clustering by chance.
const EVENT_ALPHA: f64 = 0.01;
/// At or below this share of lone flagged points (or this count, on short
/// series) the series is not heavy-tailed at the excursion bar.
const RARE_LONE_SHARE: f64 = 0.0005;
const RARE_LONE_FLOOR: f64 = 3.0;

/// Upper tail of Binomial(trials, p) at k, in log space.
fn ln_binomial_tail(trials: usize, k: usize, p: f64) -> f64 {
    if k == 0 {
        return 0.0;
    }
    if p >= 1.0 {
        return 0.0;
    }
    let ln_p = p.ln();
    let ln_q = (1.0 - p).ln();
    let mut ln_term = (0..k)
        .map(|i| ((trials - i) as f64 / (i + 1) as f64).ln())
        .sum::<f64>()
        + k as f64 * ln_p
        + (trials - k) as f64 * ln_q;
    let mut ln_sum = ln_term;
    for j in k..trials {
        ln_term += ((trials - j) as f64 / (j + 1) as f64).ln() + ln_p - ln_q;
        let (hi, lo) = if ln_sum > ln_term {
            (ln_sum, ln_term)
        } else {
            (ln_term, ln_sum)
        };
        ln_sum = hi + (lo - hi).exp().ln_1p();
        if ln_term < ln_sum - 40.0 {
            break;
        }
    }
    ln_sum.min(0.0)
}

/// A robust z of 8 assumes roughly Gaussian tails. A heavy-tailed column
/// clears it for up to 2% of its points with no event behind them, and in
/// i.i.d. data those points are scattered singly or in chance pairs. So a
/// lone flagged point counts only when the series has very few of them, and a
/// longer run counts only when its points sit closer together than that
/// scattered background allows (a binomial tail, Bonferroni-corrected over
/// the series' length). Points in longer runs stay out of the background:
/// they belong to other events.
fn event_is_temporal(
    span: usize,
    in_run: usize,
    n: usize,
    background_points: usize,
    lone_points: usize,
) -> bool {
    if in_run == 1 {
        return lone_points as f64 <= (n as f64 * RARE_LONE_SHARE).max(RARE_LONE_FLOOR);
    }
    let rate = background_points.max(1) as f64 / n.max(1) as f64;
    ln_binomial_tail(span, in_run, rate) + (n as f64).ln() < EVENT_ALPHA.ln()
}

fn excursion_scan(points: &[(Tick, u32, f64)], axis: Axis, cfg: &BreaksConfig) -> Vec<Excursion> {
    let n = points.len();
    if n < 50 {
        return Vec::new();
    }
    let ys: Vec<f64> = points.iter().map(|p| p.2).collect();
    // Baseline: seasonal (same time of week in neighbouring weeks)
    // when the cadence supports it and the series spans at least 2.5
    // periods; otherwise a centered rolling median. Seasonal
    // neighbours are matched by timestamp, not by index: the series
    // may be a stride sample of the full grid or have gaps, and an
    // index offset drifts out of phase as soon as a row is missing.
    let period = weekly_period(points, axis).filter(|&p| (n as f64) >= 2.5 * p as f64);
    let residuals: Vec<f64> = match period {
        Some(p) => {
            let times: Vec<Tick> = points.iter().map(|pt| pt.0).collect();
            let week: Tick = if axis == Axis::Datetime {
                7 * 86_400 * 1_000_000
            } else {
                7
            };
            let step = week / p as Tick;
            (0..n)
                .map(|i| {
                    let mut neigh: Vec<f64> = Vec::new();
                    for k in 1..=3i128 {
                        for sgn in [1i128, -1] {
                            let target = times[i] + sgn * k * week;
                            let idx = times.partition_point(|&t| t < target);
                            for cand in [idx.saturating_sub(1), idx.min(n - 1)] {
                                if (times[cand] - target).abs() <= step / 2 && cand != i {
                                    neigh.push(ys[cand]);
                                    break;
                                }
                            }
                        }
                    }
                    if neigh.len() >= 2 {
                        ys[i] - median_of(&neigh)
                    } else {
                        0.0
                    }
                })
                .collect()
        }
        None => {
            let half = cfg.excursion_window / 2;
            (0..n)
                .map(|i| {
                    let lo = i.saturating_sub(half);
                    let hi = (i + half + 1).min(n);
                    ys[i] - median_of(&ys[lo..hi])
                })
                .collect()
        }
    };
    let abs_res: Vec<f64> = residuals.iter().map(|r| r.abs()).collect();
    let mad = median_of(&abs_res);
    let mut scale = 1.4826 * mad;
    if scale <= 0.0 {
        // Degenerate scale: at least half the series sits exactly on
        // its baseline (quantized or constant stretches). Fall back
        // to 1% of the series' central range so a genuine excursion
        // in such a series still registers; a constant series has
        // range 0 and is skipped below.
        let mut sorted = ys.clone();
        sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let p = |q: f64| sorted[((q * (n - 1) as f64) as usize).min(n - 1)];
        scale = 0.01 * (p(0.99) - p(0.01));
    }
    if scale <= 0.0 {
        return Vec::new();
    }
    let flagged: Vec<bool> = residuals
        .iter()
        .map(|r| r.abs() / scale >= cfg.excursion_z)
        .collect();
    let max_span = match period {
        Some(p) => p,
        None => cfg.excursion_window / 2,
    };
    // Assign each distinct tick a dense rank so panel tables with multiple
    // rows per timestamp merge contiguous multi-day excursions by tick
    // distance rather than raw row distance (issue #589). Single-row-per-tick
    // series keep `tick_idx[i] == i` identically.
    let mut tick_idx: Vec<usize> = Vec::with_capacity(n);
    let mut rank = 0usize;
    for i in 0..n {
        if i > 0 && points[i].0 != points[i - 1].0 {
            rank += 1;
        }
        tick_idx.push(rank);
    }
    // Runs of flagged points, bridging short unflagged stretches by tick rank.
    let mut runs: Vec<(usize, usize, usize)> = Vec::new();
    let mut i = 0usize;
    while i < n {
        if !flagged[i] {
            i += 1;
            continue;
        }
        let mut last = i;
        let mut j = i;
        while j < n {
            if flagged[j] {
                last = j;
            } else if tick_idx[j] - tick_idx[last] > cfg.excursion_merge_gap {
                break;
            }
            j += 1;
        }
        let in_run = flagged[i..=last].iter().filter(|f| **f).count();
        runs.push((i, last, in_run));
        i = last + 1;
    }
    let lone_points = runs.iter().filter(|r| r.2 == 1).count();
    let total_flagged: usize = runs.iter().map(|r| r.2).sum();
    // Global robust baseline for lone-point gating: a single point that
    // is already an extreme marginal outlier of the whole column has no
    // temporal evidence (shuffling timestamps leaves it unchanged, and
    // the outliers pass owns marginal extremes). A lone point that sits
    // inside the column's normal range but spikes relative to its local
    // or seasonal baseline IS a genuine temporal event.
    let (global_med, global_scale) = if lone_points > 0 {
        let g_med = median_of(&ys);
        let g_abs: Vec<f64> = ys.iter().map(|&v| (v - g_med).abs()).collect();
        let mut g_sc = 1.4826 * median_of(&g_abs);
        if g_sc <= 0.0 {
            let mut sorted = ys.clone();
            sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            let p = |q: f64| sorted[((q * (n - 1) as f64) as usize).min(n - 1)];
            g_sc = 0.01 * (p(0.99) - p(0.01));
        }
        (g_med, g_sc)
    } else {
        (0.0, 0.0)
    };
    let mut events: Vec<Excursion> = Vec::new();
    for &(start, last, in_run) in &runs {
        // Leave-one-run-out background rate: in a heavy-tailed i.i.d.
        // series, flagged points cluster into runs of size >= 3 by
        // Poisson chance alone; excluding other runs from the
        // background understates the true marginal rate by 10-50x.
        let other_flagged = total_flagged.saturating_sub(in_run);
        if tick_idx[last] - tick_idx[start] >= max_span
            || !event_is_temporal(last - start + 1, in_run, n, other_flagged, lone_points)
        {
            continue;
        }
        if in_run == 1
            && global_scale > 0.0
            && (ys[start] - global_med).abs() / global_scale >= 0.75 * cfg.excursion_z
        {
            continue;
        }
        let peak = (start..=last)
            .max_by(|&a, &b| {
                residuals[a]
                    .abs()
                    .partial_cmp(&residuals[b].abs())
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .unwrap_or(start);
        events.push(Excursion {
            start,
            end: last,
            peak,
            peak_z: residuals[peak] / scale,
        });
    }
    events.sort_by(|a, b| {
        b.peak_z
            .abs()
            .partial_cmp(&a.peak_z.abs())
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    events.truncate(cfg.excursion_max_events);
    events
}

fn excursion_findings(
    column: &str,
    time_column: &str,
    axis: Axis,
    points: &[(Tick, u32, f64)],
    cfg: &BreaksConfig,
) -> Vec<Finding> {
    excursion_scan(points, axis, cfg)
        .iter()
        .map(|ev| {
            let start = display_time(axis, points[ev.start].0);
            let end = display_time(axis, points[ev.end].0);
            let peak_t = display_time(axis, points[ev.peak].0);
            let peak_v = points[ev.peak].2;
            let direction = if ev.peak_z >= 0.0 { "spike" } else { "dip" };
            let claim = format!(
                "{} {} between {} and {}: peak value {} at {}, {:.1} robust z from the local baseline",
                column,
                if direction == "spike" { "spikes" } else { "dips" },
                start,
                end,
                crate::fmt_float(peak_v),
                peak_t,
                ev.peak_z.abs(),
            );
            let mut metrics: BTreeMap<String, serde_json::Value> = BTreeMap::new();
            metrics.insert("event_start".into(), json!(start));
            metrics.insert("event_end".into(), json!(end));
            metrics.insert("peak_time".into(), json!(peak_t));
            metrics.insert("peak_value".into(), json!(peak_v));
            metrics.insert("peak_z".into(), json!(ev.peak_z));
            metrics.insert("direction".into(), json!(direction));
            metrics.insert(
                "duration_points".into(),
                json!((ev.end - ev.start + 1) as u64),
            );
            metrics.insert("n".into(), json!(points.len() as u64));
            Finding::new(
                Pattern::TransientExcursion,
                BTreeMap::from([
                    ("column".into(), json!(column)),
                    ("time_column".into(), json!(time_column)),
                ]),
                claim,
                EvidenceBasis::Estimated,
                (0.55 + 0.02 * ev.peak_z.abs()).min(0.9),
                metrics,
                Some(
                    "check for incidents, holidays, outages, or collection changes in this window"
                        .into(),
                ),
                Method::new(
                    "breaks",
                    "transient excursion vs local baseline",
                    "onceover transient events v1 (issue #32)",
                ),
            )
        })
        .collect()
}

#[cfg(test)]
mod excursion_tests {
    use super::*;

    fn cfg() -> BreaksConfig {
        BreaksConfig::default()
    }

    fn series(ys: &[f64]) -> Vec<(Tick, u32, f64)> {
        ys.iter()
            .enumerate()
            .map(|(i, &v)| (i as Tick * 300_000_000, i as u32, v))
            .collect()
    }

    #[test]
    fn planted_dip_is_an_event() {
        let mut ys = vec![100.0; 600];
        for (k, v) in ys.iter_mut().enumerate().skip(300).take(6) {
            let _ = k;
            *v = 40.0;
        }
        let ev = excursion_scan(&series(&ys), Axis::Date, &cfg());
        assert_eq!(ev.len(), 1);
        assert!(ev[0].peak_z < 0.0);
        assert!((300..306).contains(&ev[0].peak));
    }

    #[test]
    fn heavy_tailed_noise_has_no_events() {
        // Lognormal-shaped, i.i.d.: many points clear z = 8 with no event.
        let mut state = 0x1234_5678_9abc_def0u64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 11) as f64 / (1u64 << 53) as f64
        };
        let ys: Vec<f64> = (0..3000)
            .map(|_| {
                let (u, v) = (next().max(1e-12), next());
                ((-2.0 * u.ln()).sqrt() * (std::f64::consts::TAU * v).cos()).exp()
            })
            .collect();
        assert!(excursion_scan(&series(&ys), Axis::Date, &cfg()).is_empty());
    }

    #[test]
    fn clustered_spike_is_an_event_in_heavy_tailed_noise() {
        let mut state = 0x1234_5678_9abc_def0u64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 11) as f64 / (1u64 << 53) as f64
        };
        let mut ys: Vec<f64> = (0..3000)
            .map(|_| {
                let (u, v) = (next().max(1e-12), next());
                ((-2.0 * u.ln()).sqrt() * (std::f64::consts::TAU * v).cos()).exp()
            })
            .collect();
        for y in &mut ys[1000..1010] {
            *y += 100.0;
        }
        let ev = excursion_scan(&series(&ys), Axis::Date, &cfg());
        assert!(
            ev.iter().any(|e| e.start <= 1009 && e.end >= 1000),
            "{}",
            ev.len()
        );
    }

    #[test]
    fn level_shift_is_not_an_excursion() {
        let mut ys = vec![100.0; 600];
        for v in ys.iter_mut().skip(300) {
            *v = 160.0;
        }
        let ev = excursion_scan(&series(&ys), Axis::Date, &cfg());
        assert!(
            ev.is_empty(),
            "sustained shift must not flag: {} events",
            ev.len()
        );
    }

    #[test]
    fn constant_series_has_no_events() {
        let ys = vec![7.0; 600];
        assert!(excursion_scan(&series(&ys), Axis::Date, &cfg()).is_empty());
    }

    #[test]
    fn panel_multi_day_subgroup_spike_merges_to_one_event() {
        // 24 entities per day across 180 days; 7 entities spike 3.6x on days 60..=75.
        let mut points: Vec<(Tick, u32, f64)> = Vec::new();
        let mut row = 0u32;
        for d in 0..180i64 {
            for e in 0..24 {
                let mut y = 150.0 + ((e * 7 + d * 3) % 11) as f64 - 5.0;
                if e < 7 && (60..=75).contains(&d) {
                    y *= 3.6;
                }
                points.push((d as Tick, row, y));
                row += 1;
            }
        }
        let ev = excursion_scan(&points, Axis::Date, &cfg());
        assert_eq!(
            ev.len(),
            1,
            "expected 1 merged multi-day subgroup excursion, got {}",
            ev.len()
        );
        assert_eq!(points[ev[0].start].0, 60);
        assert_eq!(points[ev[0].end].0, 75);
    }
}

#[cfg(test)]
mod range_tests {
    use super::*;

    struct Lcg(u64);

    impl Lcg {
        fn next_u64(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x >> 12;
            x ^= x << 25;
            x ^= x >> 27;
            self.0 = x;
            x.wrapping_mul(0x2545F4914F6CDD1D)
        }

        fn next_f64(&mut self) -> f64 {
            (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
        }

        fn noise(&mut self, scale: f64) -> f64 {
            (self.next_f64() + self.next_f64() + self.next_f64() - 1.5) * scale
        }
    }

    fn test_cfg() -> BreaksConfig {
        BreaksConfig {
            min_segment: 10,
            min_train_gain: 0.10,
            ..Default::default()
        }
    }

    fn shifted(seed: u64, scale: f64, shift: f64) -> Vec<f64> {
        let n = 400;
        let mut rng = Lcg(seed);
        let mut y: Vec<f64> = (0..n).map(|_| rng.noise(scale)).collect();
        for v in &mut y[200..] {
            *v += shift;
        }
        y
    }

    fn break_near(breaks: &[FoundBreak], at: usize) -> FoundBreak {
        *breaks
            .iter()
            .min_by_key(|b| b.index.abs_diff(at))
            .expect("at least one break")
    }

    #[test]
    fn level_break_range_contains_the_planted_split() {
        let breaks = level_breaks(&shifted(42, 2.4, 4.0), &test_cfg());
        let b = break_near(&breaks, 200);
        assert!(
            b.lo <= 200 && 200 <= b.hi,
            "range {}..={} must contain the planted split 200",
            b.lo,
            b.hi
        );
        assert!(b.lo <= b.index && b.index <= b.hi);
    }

    #[test]
    fn level_break_range_narrows_with_less_noise() {
        // A weak shift is located loosely at high noise — a range of
        // several splits — and tightly at low noise.
        let wide = break_near(&level_breaks(&shifted(7, 2.4, 1.5), &test_cfg()), 200);
        let narrow = break_near(&level_breaks(&shifted(7, 0.6, 1.5), &test_cfg()), 200);
        assert!(
            wide.lo <= 200 && 200 <= wide.hi,
            "range {}..={} must contain the planted split 200",
            wide.lo,
            wide.hi
        );
        assert!(
            narrow.hi - narrow.lo < wide.hi - wide.lo,
            "range at low noise ({}..={}) should be narrower than at high noise ({}..={})",
            narrow.lo,
            narrow.hi,
            wide.lo,
            wide.hi
        );
    }

    #[test]
    fn trend_break_range_contains_the_planted_split() {
        // A tent: rising at 0.1 per step, then falling at the same
        // rate. The kink is sharply located, unlike a flat-then-
        // rising join, whose early post-break values sit near the
        // pre-break level.
        let n = 400;
        let mut rng = Lcg(123);
        let times: Vec<f64> = (0..n).map(|i| i as f64).collect();
        let y: Vec<f64> = (0..n)
            .map(|i| {
                let base = if i < 200 {
                    0.1 * i as f64
                } else {
                    20.0 - 0.1 * (i - 200) as f64
                };
                base + rng.noise(1.0)
            })
            .collect();
        let b = trend_break(&y, &times, &test_cfg()).expect("a trend break");
        assert!(
            b.lo <= 200 && 200 <= b.hi,
            "range {}..={} must contain the planted split 200",
            b.lo,
            b.hi
        );
        assert!(b.lo <= b.index && b.index <= b.hi);
    }

    #[test]
    fn variance_break_range_contains_the_planted_split() {
        let n = 400;
        let mut rng = Lcg(77);
        let y: Vec<f64> = (0..n)
            .map(|i| rng.noise(if i < 200 { 0.8 } else { 3.2 }))
            .collect();
        let b = variance_break(&y, &test_cfg()).expect("a variance break");
        assert!(
            b.lo <= 200 && 200 <= b.hi,
            "range {}..={} must contain the planted split 200",
            b.lo,
            b.hi
        );
        assert!(b.lo <= b.index && b.index <= b.hi);
    }
}

#[cfg(test)]
mod excursion_debug_tests {
    use super::*;

    #[test]
    fn seasonal_series_with_dip() {
        // Weekly-seasonal series at 30-min cadence (336 pts/week),
        // 30 weeks, with a 1-day demand collapse in week 20.
        let mut ys: Vec<f64> = Vec::new();
        for i in 0..(336 * 30) {
            let tod = (i % 48) as f64;
            let dow = ((i / 48) % 7) as f64;
            let daily = 1000.0 + 400.0 * ((tod / 48.0) * std::f64::consts::TAU).sin().abs();
            let weekly = if dow >= 5.0 { 0.6 } else { 1.0 };
            ys.push(daily * weekly + (i % 13) as f64);
        }
        for v in ys.iter_mut().skip(336 * 20 + 100).take(48) {
            *v *= 0.3;
        }
        let pts: Vec<(Tick, u32, f64)> = ys
            .iter()
            .enumerate()
            .map(|(i, &v)| (i as Tick * 1_800_000_000, i as u32, v))
            .collect();
        let ev = excursion_scan(&pts, Axis::Datetime, &BreaksConfig::default());
        assert!(!ev.is_empty(), "expected the planted collapse to be found");
        assert!(ev
            .iter()
            .any(|e| (336 * 20 + 90..336 * 20 + 160).contains(&e.peak)));
    }
}
