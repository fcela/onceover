//! Target-aware shape decomposition: how each numeric predictor
//! relates to a designated response column.
//!
//! The profiler is response-free by default; this pass runs only
//! when the caller designates a target (`profile(df, target="y")`).
//! The statistics are a port of mboostrs-dev's
//! `column_diagnostics` (its specification search uses them to
//! pick a shape per term): linear R², a degrees-of-freedom-adjusted
//! binned-curve R² (up to 20 equal-count bins, never splitting a
//! tie), the best single-step R² over all splits of the sorted
//! predictor, and Spearman monotonicity — all on the same
//! complete-case rows per predictor, with the missing-value policy
//! stated in the coverage line.
//!
//! A finding is the interpretation, not the numbers (the column
//! cards and the dependence screen already carry summaries), so a
//! predictor is reported only when a shape is decisive: a single
//! step carries the curve's gain over the line, or the curve adds
//! materially over the line. The step finding records the located
//! cut (`step_at`) — the same quantity the discontinuity screen
//! reports for its jumps, so the two findings corroborate by value
//! when both fire.
//!
//! Two further questions run on the same complete pairs (issue #482,
//! `shape_questions`): whether a continuous hinge fits (`hinge_shape`),
//! and whether an integer predictor's numeric order carries information
//! (`unordered_levels`). Both locate their candidates on a fixed half
//! of the rows and validate on the other; their reporting bars are
//! calibrated across the predictors searched.

use crate::deadline::Deadline;
use crate::shape_questions::{
    calibrated_bar, hinge_fit, hinge_verdict, level_fit, level_screen, levels_unordered, Halves,
    HingeFit, HingeSettings, HingeVerdict, LevelFit, LevelSettings,
};
use onceover_core::{TypedCol, TypedTable};
use onceover_report::{EvidenceBasis, Finding, Method, Pattern};
use serde_json::json;
use std::collections::BTreeMap;

#[derive(Clone, Debug)]
pub struct ShapesConfig {
    /// Minimum complete-case rows per predictor.
    pub min_rows: usize,
    /// Findings cap per designated target.
    pub max_findings: usize,
    /// Decisiveness bars (see module docs).
    pub step_r2_min: f64,
    pub step_over_line_min: f64,
    pub step_share_min: f64,
    pub curve_r2_min: f64,
    pub curvature_min: f64,
    /// Complete pairs per predictor used by the hinge and level
    /// questions; above it a deterministic positional subsample is
    /// used and the coverage says so. The step/curve diagnostics use
    /// every complete pair.
    pub question_row_cap: usize,
    /// Family-wise level of each question's reporting bar, split
    /// across the predictors searched (Bonferroni).
    pub alpha: f64,
    pub hinge: HingeSettings,
    pub levels: LevelSettings,
    /// Findings caps for the two questions, per designated target.
    pub max_hinge_findings: usize,
    pub max_level_findings: usize,
    /// Polled before each predictor; a stopped pass reports `capped`.
    pub deadline: Deadline,
}

impl Default for ShapesConfig {
    fn default() -> Self {
        Self {
            min_rows: 30,
            max_findings: 10,
            step_r2_min: 0.05,
            step_over_line_min: 0.05,
            step_share_min: 0.8,
            curve_r2_min: 0.10,
            curvature_min: 0.05,
            question_row_cap: 50_000,
            alpha: 0.01,
            hinge: HingeSettings::default(),
            levels: LevelSettings::default(),
            max_hinge_findings: 10,
            max_level_findings: 10,
            deadline: Deadline::none(),
        }
    }
}

/// The pass's findings, its coverage line, and whether the search
/// stopped early (deadline) so that its negatives are partial.
pub struct ShapesOutcome {
    pub findings: Vec<Finding>,
    pub coverage: String,
    pub capped: bool,
}

/// The ported per-column diagnostics, plus the located step cut
/// (mboostrs-dev returns only the R² shares; the cut is needed to
/// state and corroborate the step).
#[derive(Clone, Debug, PartialEq)]
pub struct ShapeDiagnostics {
    pub distinct: usize,
    pub pearson: f64,
    pub spearman: f64,
    pub linear_r2: f64,
    pub curve_r2: f64,
    pub step_r2: f64,
    /// Midpoint between the two predictor values bracketing the
    /// best split.
    pub step_at: f64,
    /// Spearman correlation between the curve's bin order and its bin
    /// means: near 1 or -1 only when the binned curve itself rises or
    /// falls throughout (issue #446).
    pub bin_trend: f64,
}

impl ShapeDiagnostics {
    pub fn curvature(&self) -> f64 {
        (self.curve_r2 - self.linear_r2).max(0.0)
    }
    /// What a single step explains beyond the line, relative to
    /// what the curve adds: near or above one when a jump carries
    /// the curve.
    pub fn step_share(&self) -> f64 {
        let curve = self.curvature();
        if curve <= 0.0 {
            0.0
        } else {
            (self.step_r2 - self.linear_r2).max(0.0) / curve
        }
    }
}

fn ranks(values: &[f64]) -> Vec<f64> {
    onceover_core::stats::midranks(values)
}

fn correlation(a: &[f64], b: &[f64]) -> f64 {
    onceover_core::stats::pearson(a, b).unwrap_or(0.0)
}

/// Diagnostics of how `y` depends on the column `x` (complete,
/// finite pairs; the caller guarantees at least a handful of rows
/// and a non-constant `y` for a meaningful result).
pub fn shape_diagnostics(x: &[f64], y: &[f64]) -> ShapeDiagnostics {
    let n = x.len();
    let nf = n as f64;
    let mean_y = y.iter().sum::<f64>() / nf;
    let tss: f64 = y.iter().map(|v| (v - mean_y).powi(2)).sum();
    let pearson = correlation(x, y);
    let spearman = correlation(&ranks(x), &ranks(y));
    let linear_r2 = pearson * pearson;

    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&a, &b| x[a].total_cmp(&x[b]));
    let mut distinct = 0usize;
    for k in 0..n {
        if k == 0 || x[order[k]] != x[order[k - 1]] {
            distinct += 1;
        }
    }

    // Curve: means in up to 20 bins of equal counts, never
    // splitting a tie; adjusted for the bins' degrees of freedom.
    let bins = distinct.clamp(1, 20);
    let mut rss_curve = 0.0;
    let mut bin_means: Vec<f64> = Vec::new();
    let mut start = 0usize;
    for b in 0..bins {
        let mut end = ((b + 1) * n) / bins;
        if b + 1 == bins {
            end = n;
        }
        while end < n && end > start && x[order[end]] == x[order[end - 1]] {
            end += 1;
        }
        if end <= start {
            continue;
        }
        let m = order[start..end].iter().map(|&k| y[k]).sum::<f64>() / (end - start) as f64;
        bin_means.push(m);
        rss_curve += order[start..end]
            .iter()
            .map(|&k| (y[k] - m).powi(2))
            .sum::<f64>();
        start = end;
        if start >= n {
            break;
        }
    }
    let bin_trend = {
        let idx: Vec<f64> = (0..bin_means.len()).map(|i| i as f64).collect();
        onceover_core::stats::spearman(&idx, &bin_means).unwrap_or(0.0)
    };
    let curve_r2 = if tss > 0.0 && n > bins {
        (1.0 - (rss_curve / tss) * (nf - 1.0) / (nf - bins as f64)).max(0.0)
    } else {
        0.0
    };

    // Best single split, scanning the sorted column; splits only
    // between distinct values.
    let total: f64 = y.iter().sum();
    let (mut left_sum, mut best_between, mut best_k) = (0.0, 0.0f64, 0usize);
    for k in 0..n - 1 {
        left_sum += y[order[k]];
        if x[order[k]] == x[order[k + 1]] {
            continue;
        }
        let nl = (k + 1) as f64;
        let nr = nf - nl;
        let between =
            left_sum * left_sum / nl + (total - left_sum).powi(2) / nr - total * total / nf;
        if between > best_between {
            best_between = between;
            best_k = k;
        }
    }
    let step_r2 = if tss > 0.0 { best_between / tss } else { 0.0 };
    let step_at = if n >= 2 && best_between > 0.0 {
        (x[order[best_k]] + x[order[best_k + 1]]) / 2.0
    } else {
        0.0
    };

    ShapeDiagnostics {
        distinct,
        pearson,
        spearman,
        linear_r2,
        curve_r2,
        step_r2,
        step_at,
        bin_trend,
    }
}

fn column_f64(table: &TypedTable, ci: usize) -> Option<Vec<Option<f64>>> {
    match &table.cols[ci] {
        TypedCol::I64 { vals } => Some(vals.iter().map(|v| v.map(|x| *x as f64)).collect()),
        TypedCol::U64 { vals } => Some(vals.iter().map(|v| v.map(|x| *x as f64)).collect()),
        TypedCol::F64 { vals } => Some(vals.iter().map(|v| v.copied()).collect()),
        _ => None,
    }
}

pub fn profile_target_shapes(
    table: &TypedTable,
    target_name: &str,
    cfg: &ShapesConfig,
    basis: &crate::gbm::ModelBasis,
) -> ShapesOutcome {
    let early = |coverage: String| ShapesOutcome {
        findings: Vec::new(),
        coverage,
        capped: false,
    };
    let Some(tci) = table.names.iter().position(|n| n == target_name) else {
        return early(format!(
            "designated target '{target_name}' is not a column of the frame"
        ));
    };
    let Some(target_vals) = column_f64(table, tci) else {
        return early(format!(
            "designated target '{target_name}' is not numeric; shape decomposition needs a numeric target"
        ));
    };

    let mut scored: Vec<(f64, usize, Finding)> = Vec::new();
    let mut hinges: Vec<(usize, HingeFit)> = Vec::new();
    let mut levels: Vec<(usize, LevelFit)> = Vec::new();
    let mut n_predictors = 0usize;
    let mut n_evaluated = 0usize;
    let mut n_level_eligible = 0usize;
    let mut n_sampled = 0usize;
    let mut stopped_after: Option<usize> = None;
    let excluded = basis.excluded_for(tci);
    for ci in 0..table.cols.len() {
        // A scaffolding column, a recoding or indicator, or an
        // identity partner of the target is not a predictor whose
        // shape informs (issue #446).
        if ci == tci || excluded.contains(&ci) {
            continue;
        }
        let Some(pred_vals) = column_f64(table, ci) else {
            continue;
        };
        if cfg.deadline.exceeded() {
            stopped_after = Some(n_predictors);
            break;
        }
        n_predictors += 1;
        let mut rows: Vec<usize> = Vec::new();
        let mut xs: Vec<f64> = Vec::new();
        let mut ys: Vec<f64> = Vec::new();
        for r in 0..table.n {
            if let (Some(x), Some(y)) = (pred_vals[r], target_vals[r]) {
                if x.is_finite() && y.is_finite() {
                    rows.push(r);
                    xs.push(x);
                    ys.push(y);
                }
            }
        }
        if xs.len() < cfg.min_rows {
            continue;
        }
        let d = shape_diagnostics(&xs, &ys);
        if d.distinct < 2 {
            continue;
        }
        n_evaluated += 1;
        let is_step = d.step_r2 >= cfg.step_r2_min
            && d.step_r2 - d.linear_r2 >= cfg.step_over_line_min
            && d.step_share() >= cfg.step_share_min;
        let is_curve =
            !is_step && d.curve_r2 >= cfg.curve_r2_min && d.curvature() >= cfg.curvature_min;
        if is_step || is_curve {
            let rank_key = if is_step { d.step_r2 } else { d.curve_r2 };
            scored.push((
                rank_key,
                ci,
                make_finding(table, ci, target_name, &d, xs.len(), is_step),
            ));
        }

        // The hinge and level questions, on at most
        // `question_row_cap` pairs.
        let (qrows, qx, qy) = if xs.len() > cfg.question_row_cap {
            n_sampled += 1;
            let keep = onceover_core::positional_rows(xs.len(), cfg.question_row_cap);
            (
                keep.iter().map(|&k| rows[k as usize]).collect::<Vec<_>>(),
                keep.iter().map(|&k| xs[k as usize]).collect::<Vec<_>>(),
                keep.iter().map(|&k| ys[k as usize]).collect::<Vec<_>>(),
            )
        } else {
            (rows, xs, ys)
        };
        let halves = Halves::new(&qrows, &qx, &qy);
        if let Some(h) = hinge_fit(&halves, &qx, &qy, &cfg.hinge) {
            hinges.push((ci, h));
        }
        if let Some(screen) = level_screen(&qx, &cfg.levels) {
            n_level_eligible += 1;
            if let Some(l) = level_fit(&screen, &qrows, &qy, &cfg.levels) {
                levels.push((ci, l));
            }
        }
    }

    // Calibrated verdicts over the predictors each question searched.
    let level_bar = calibrated_bar(cfg.alpha, levels.len());
    let mut unordered: Vec<(usize, LevelFit)> = levels
        .into_iter()
        .filter(|(_, l)| levels_unordered(l, &cfg.levels, level_bar))
        .collect();
    let label_cols: Vec<usize> = unordered.iter().map(|(ci, _)| *ci).collect();
    let hinge_bar = calibrated_bar(cfg.alpha, hinges.len());
    let n_hinge_evaluated = hinges.len();
    let mut confirmed: Vec<(usize, HingeFit)> = Vec::new();
    let mut ambiguous: Vec<usize> = Vec::new();
    for (ci, h) in hinges {
        match hinge_verdict(&h, &cfg.hinge, hinge_bar) {
            HingeVerdict::Confirmed => confirmed.push((ci, h)),
            HingeVerdict::Ambiguous => ambiguous.push(ci),
            HingeVerdict::NoHinge => {}
        }
    }

    // A predictor whose level order carries no information gets no
    // threshold advice: its step and hinge statements are withheld.
    let mut n_suppressed = 0usize;
    scored.retain(|(_, ci, f)| {
        let threshold = f.metrics().get("form").and_then(|v| v.as_str()) == Some("step_shape");
        let drop = threshold && label_cols.contains(ci);
        n_suppressed += usize::from(drop);
        !drop
    });
    confirmed.retain(|(ci, _)| {
        let drop = label_cols.contains(ci);
        n_suppressed += usize::from(drop);
        !drop
    });

    scored.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.2.claim.cmp(&b.2.claim)));
    let n_shapes = scored.len();
    scored.truncate(cfg.max_findings);
    confirmed.sort_by(|a, b| {
        b.1.gain_over_line
            .total_cmp(&a.1.gain_over_line)
            .then(table.names[a.0].cmp(&table.names[b.0]))
    });
    let n_confirmed = confirmed.len();
    confirmed.truncate(cfg.max_hinge_findings);
    unordered.sort_by(|a, b| {
        b.1.gain_over_mean
            .total_cmp(&a.1.gain_over_mean)
            .then(table.names[a.0].cmp(&table.names[b.0]))
    });
    let n_unordered = unordered.len();
    unordered.truncate(cfg.max_level_findings);

    let mut findings: Vec<Finding> = scored.into_iter().map(|(_, _, f)| f).collect();
    for (ci, h) in &confirmed {
        findings.push(make_hinge_finding(
            table,
            *ci,
            target_name,
            h,
            hinge_bar,
            n_hinge_evaluated,
        ));
    }
    for (ci, l) in &unordered {
        findings.push(make_levels_finding(table, *ci, target_name, l, level_bar));
    }

    let withheld = |total: usize, cap: usize| {
        if total > cap {
            format!(" ({} more withheld by the {cap}-finding cap)", total - cap)
        } else {
            String::new()
        }
    };
    let mut coverage = format!(
        "target '{target_name}' designated; {} numeric predictors, {} evaluated on complete cases (rows missing the predictor or the target excluded); {} decisive step or curve shapes reported{}",
        n_predictors,
        n_evaluated,
        n_shapes.min(cfg.max_findings),
        withheld(n_shapes, cfg.max_findings),
    );
    let ambiguous_names: Vec<&str> = ambiguous
        .iter()
        .take(10)
        .map(|&ci| table.names[ci].as_str())
        .collect();
    coverage.push_str(&format!(
        "; hinge question (y = a + b*x + d*max(0, x - c), cut located on a fixed half of the rows, checked on the other against a line, a line with a jump, and a cubic): {} predictors evaluated, bar z >= {:.2} (alpha {} over {}), {} confirmed{}, {} ambiguous and not reported (a jump or a smooth curve fits as well){}",
        n_hinge_evaluated,
        hinge_bar,
        cfg.alpha,
        n_hinge_evaluated.max(1),
        n_confirmed.min(cfg.max_hinge_findings),
        withheld(n_confirmed, cfg.max_hinge_findings),
        ambiguous.len(),
        if ambiguous_names.is_empty() {
            String::new()
        } else {
            format!(": {}", ambiguous_names.join(", "))
        },
    ));
    coverage.push_str(&format!(
        "; level-order question ({}-{} repeated integer values, at least {:.0}% of rows in repeated values): {} eligible, bar z >= {:.2}, {} read as unordered labels{}",
        cfg.levels.min_levels,
        cfg.levels.max_levels,
        100.0 * cfg.levels.repeated_share_min,
        n_level_eligible,
        level_bar,
        n_unordered.min(cfg.max_level_findings),
        withheld(n_unordered, cfg.max_level_findings),
    ));
    if n_suppressed > 0 {
        coverage.push_str(&format!(
            "; {n_suppressed} step or hinge statements withheld on predictors whose level order carries no information"
        ));
    }
    if n_sampled > 0 {
        coverage.push_str(&format!(
            "; the hinge and level questions used a positional subsample of {} complete pairs for {} predictors",
            cfg.question_row_cap, n_sampled
        ));
    }
    if let Some(k) = stopped_after {
        coverage.push_str(&format!(
            "; deadline reached after {k} predictors: the remaining predictors were not examined, so their absence is not a negative result"
        ));
    }
    ShapesOutcome {
        findings,
        coverage,
        capped: stopped_after.is_some(),
    }
}

fn make_hinge_finding(
    table: &TypedTable,
    ci: usize,
    target_name: &str,
    h: &HingeFit,
    bar: f64,
    searched: usize,
) -> Finding {
    let pname = &table.names[ci];
    let mut params: BTreeMap<String, serde_json::Value> = BTreeMap::new();
    params.insert("columns".into(), json!([pname.clone(), target_name]));
    params.insert("inputs".into(), json!([pname.clone()]));
    params.insert("target".into(), json!(target_name));
    params.insert("column".into(), json!(target_name));
    let mut m: BTreeMap<String, serde_json::Value> = BTreeMap::new();
    m.insert("form".into(), json!("hinge_shape"));
    m.insert("cut".into(), json!(h.cut));
    m.insert("slope_left".into(), json!(h.slope_left));
    m.insert("slope_right".into(), json!(h.slope_right));
    m.insert("n_left".into(), json!(h.n_left));
    m.insert("n_right".into(), json!(h.n_right));
    m.insert("n_fit_left".into(), json!(h.n_fit_left));
    m.insert("n_fit_right".into(), json!(h.n_fit_right));
    m.insert("n_validation_left".into(), json!(h.n_val_left));
    m.insert("n_validation_right".into(), json!(h.n_val_right));
    m.insert("n_used".into(), json!(h.n_left + h.n_right));
    m.insert("validation_gain_over_line".into(), json!(h.gain_over_line));
    m.insert("validation_sse_line".into(), json!(h.sse_line));
    m.insert("validation_sse_hinge".into(), json!(h.sse_hinge));
    m.insert("validation_sse_step".into(), json!(h.sse_step));
    m.insert("validation_sse_smooth".into(), json!(h.sse_smooth));
    m.insert("validation_sst".into(), json!(h.sst));
    m.insert("z_over_line".into(), json!(h.t_line));
    m.insert("z_over_step".into(), json!(h.t_step));
    m.insert("z_over_smooth".into(), json!(h.t_smooth));
    m.insert("z_bar".into(), json!(bar));
    m.insert("predictors_searched".into(), json!(searched));
    m.insert("step_cut".into(), json!(h.step_cut));
    let claim = format!(
        "{target_name} follows {pname} along two joined lines that bend at {pname} = {}: slope {} below the bend and {} above it; on rows not used to locate the bend the hinge removes {:.1}% of the squared error a straight line leaves in {target_name}, and it also beats a line with a jump and a cubic curve",
        crate::fmt_float(h.cut),
        crate::fmt_float(h.slope_left),
        crate::fmt_float(h.slope_right),
        100.0 * h.gain_over_line,
    );
    Finding::new(
        Pattern::PredictiveDependency,
        params,
        claim,
        EvidenceBasis::Measured,
        (0.5 + 0.35 * h.gain_over_line).min(0.9),
        m,
        Some(format!(
            "model {target_name} with a hinge (a linear spline with one knot) in {pname} at the recorded cut; a straight line misstates both slopes"
        )),
        Method::new(
            "target_shapes",
            "continuous hinge located on a fixed half of the complete pairs and validated on the other against a line, a line with a jump, and a cubic",
            "onceover target shapes v2 (issue #482)",
        ),
    )
}

fn make_levels_finding(
    table: &TypedTable,
    ci: usize,
    target_name: &str,
    l: &LevelFit,
    bar: f64,
) -> Finding {
    let pname = &table.names[ci];
    let mut params: BTreeMap<String, serde_json::Value> = BTreeMap::new();
    params.insert("columns".into(), json!([pname.clone(), target_name]));
    params.insert("inputs".into(), json!([pname.clone()]));
    params.insert("target".into(), json!(target_name));
    params.insert("column".into(), json!(target_name));
    let mut m: BTreeMap<String, serde_json::Value> = BTreeMap::new();
    m.insert("form".into(), json!("unordered_levels"));
    m.insert("n_levels".into(), json!(l.n_levels));
    m.insert("repeated_rows".into(), json!(l.repeated_rows));
    m.insert(
        "repeated_share".into(),
        json!(l.repeated_rows as f64 / l.n_rows.max(1) as f64),
    );
    m.insert("n_used".into(), json!(l.n_rows));
    m.insert("adjacency_ratio".into(), json!(l.adjacency_ratio));
    m.insert("adjacent_msd".into(), json!(l.adjacent_msd));
    m.insert("all_pairs_msd".into(), json!(l.all_pairs_msd));
    m.insert("validation_gain_over_mean".into(), json!(l.gain_over_mean));
    m.insert(
        "validation_gain_over_ordered".into(),
        json!(l.gain_over_ordered),
    );
    m.insert("ordered_window".into(), json!(l.ordered_window));
    m.insert("z_signal".into(), json!(l.t_signal));
    m.insert("z_over_ordered".into(), json!(l.t_order));
    m.insert("z_bar".into(), json!(bar));
    let claim = format!(
        "{pname}'s {} integer values act as unordered labels for {target_name}: per-value means of {target_name} predict rows not used to estimate them better than one overall mean ({:.1}% of variance) and better than smoothing over neighbouring values, and adjacent values differ as much as arbitrary pairs (adjacency ratio {:.2})",
        l.n_levels,
        100.0 * l.gain_over_mean,
        l.adjacency_ratio,
    );
    Finding::new(
        Pattern::PredictiveDependency,
        params,
        claim,
        EvidenceBasis::Measured,
        (0.5 + 0.35 * l.gain_over_mean).min(0.9),
        m,
        Some(format!(
            "compare {target_name} across {pname}'s values as categories (a factor term) rather than through a threshold or trend in {pname}; the column's inferred or declared role is unchanged"
        )),
        Method::new(
            "target_shapes",
            "per-value means validated on a fixed half of the complete pairs against one mean and ordered running means, with a noise-adjusted adjacency ratio",
            "onceover target shapes v2 (issue #482)",
        ),
    )
}

fn make_finding(
    table: &TypedTable,
    ci: usize,
    target_name: &str,
    d: &ShapeDiagnostics,
    n_used: usize,
    is_step: bool,
) -> Finding {
    let pname = &table.names[ci];
    let mut params: BTreeMap<String, serde_json::Value> = BTreeMap::new();
    params.insert("columns".into(), json!([pname.clone(), target_name]));
    params.insert("inputs".into(), json!([pname.clone()]));
    params.insert("target".into(), json!(target_name));
    params.insert("column".into(), json!(target_name));

    let mut metrics: BTreeMap<String, serde_json::Value> = BTreeMap::new();
    metrics.insert("linear_r2".into(), json!(d.linear_r2));
    metrics.insert("curve_r2".into(), json!(d.curve_r2));
    metrics.insert("step_r2".into(), json!(d.step_r2));
    metrics.insert("step_share".into(), json!(d.step_share()));
    metrics.insert("curvature".into(), json!(d.curvature()));
    metrics.insert("pearson".into(), json!(d.pearson));
    metrics.insert("spearman".into(), json!(d.spearman));
    metrics.insert("distinct".into(), json!(d.distinct));
    metrics.insert("n_used".into(), json!(n_used));

    let (claim, score) = if is_step {
        metrics.insert("form".into(), json!("step_shape"));
        metrics.insert("step_at".into(), json!(d.step_at));
        (
            format!(
                "{} relates to {} mainly as a step at {}: a single split explains {:.1}% of {}'s variance, against {:.1}% for a straight line; the step carries {:.0}% of what a binned curve adds over the line",
                pname,
                target_name,
                crate::fmt_float(d.step_at),
                100.0 * d.step_r2,
                target_name,
                100.0 * d.linear_r2,
                100.0 * d.step_share()
            ),
            0.5 + 0.35 * d.step_r2,
        )
    } else {
        metrics.insert("form".into(), json!("curved_shape"));
        // Monotone only when the binned curve itself rises or falls
        // throughout; a twin-peaked profile has a positive rank
        // correlation with its column but is not monotone.
        let monotone = if d.bin_trend >= 0.9 {
            "monotone increasing"
        } else if d.bin_trend <= -0.9 {
            "monotone decreasing"
        } else {
            "non-monotone"
        };
        (
            format!(
                "{} relates to {} as a {} curve, not a line: a binned curve explains {:.1}% of {}'s variance, against {:.1}% for a straight line (Spearman {:.2})",
                pname,
                target_name,
                monotone,
                100.0 * d.curve_r2,
                target_name,
                100.0 * d.linear_r2,
                d.spearman
            ),
            0.5 + 0.35 * d.curve_r2,
        )
    };
    Finding::new(
        Pattern::PredictiveDependency,
        params,
        claim,
        EvidenceBasis::Measured,
        score,
        metrics,
        Some(if is_step {
            format!(
                "model {target_name} with a threshold term in {pname} at the recorded cut, or check the discontinuities screen for a located jump on the same pair"
            )
        } else {
            format!(
                "model {target_name} with a smooth or piecewise term in {pname}; a straight line leaves the recorded curvature unmodelled"
            )
        }),
        Method::new(
            "target_shapes",
            "shape decomposition against the designated target (linear / binned-curve / single-step R² shares)",
            "onceover target shapes v1 (issue #43)",
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairs(f: impl Fn(f64) -> f64, n: usize) -> (Vec<f64>, Vec<f64>) {
        // Deterministic grid predictors, no RNG.
        let xs: Vec<f64> = (0..n).map(|i| i as f64 / n as f64).collect();
        let ys: Vec<f64> = xs.iter().map(|&x| f(x)).collect();
        (xs, ys)
    }

    #[test]
    fn step_function_scores_step_near_one() {
        let (xs, ys) = pairs(|x| if x < 0.5 { 0.0 } else { 2.0 }, 400);
        let d = shape_diagnostics(&xs, &ys);
        assert!(d.step_r2 > 0.99, "step_r2 = {}", d.step_r2);
        assert!(d.step_share() > 0.9, "share = {}", d.step_share());
        assert!((d.step_at - 0.5).abs() < 0.01, "step_at = {}", d.step_at);
    }

    #[test]
    fn line_scores_linear_near_one_and_no_step() {
        let (xs, ys) = pairs(|x| 3.0 * x + 1.0, 400);
        let d = shape_diagnostics(&xs, &ys);
        assert!(d.linear_r2 > 0.99, "linear_r2 = {}", d.linear_r2);
        assert!(d.curvature() < 0.02, "curvature = {}", d.curvature());
    }

    #[test]
    fn cube_is_curved_and_monotone() {
        let (xs, ys) = pairs(|x| (x - 0.5).powi(3) * 8.0, 400);
        let d = shape_diagnostics(&xs, &ys);
        assert!(d.curvature() > 0.05, "curvature = {}", d.curvature());
        assert!(d.spearman > 0.99, "spearman = {}", d.spearman);
    }

    fn table_of(cols: Vec<(&str, Vec<f64>)>) -> TypedTable<'static> {
        let n = cols[0].1.len();
        TypedTable {
            n,
            names: cols.iter().map(|(name, _)| name.to_string()).collect(),
            dtypes: vec!["float64".to_string(); cols.len()],
            cols: cols
                .into_iter()
                .map(|(_, v)| TypedCol::F64 {
                    vals: v.into_iter().map(Some).collect::<Vec<_>>().into(),
                })
                .collect(),
            row_keys_cache: std::sync::OnceLock::new(),
        }
    }

    #[test]
    fn expired_deadline_reads_as_capped_with_no_predictor_examined() {
        let x: Vec<f64> = (0..400).map(|i| i as f64 / 400.0).collect();
        let y: Vec<f64> = x.iter().map(|v| v + 5.0 * (v - 0.4).max(0.0)).collect();
        let table = table_of(vec![("x", x), ("y", y)]);
        let cfg = ShapesConfig {
            deadline: Deadline::at(std::time::Instant::now() - std::time::Duration::from_secs(1)),
            ..Default::default()
        };
        let out = profile_target_shapes(&table, "y", &cfg, &crate::gbm::ModelBasis::default());
        assert!(out.capped);
        assert!(out.findings.is_empty());
        assert!(out.coverage.contains("deadline reached after 0 predictors"));
    }

    #[test]
    fn hinge_on_a_grid_is_reported_with_its_form() {
        let x: Vec<f64> = (0..1200).map(|i| i as f64 / 1200.0).collect();
        let y: Vec<f64> = x
            .iter()
            .enumerate()
            .map(|(i, v)| {
                v + 5.0 * (v - 0.4).max(0.0) + 0.05 * (((i * 7919) % 101) as f64 / 101.0 - 0.5)
            })
            .collect();
        let table = table_of(vec![("x", x), ("y", y)]);
        let out = profile_target_shapes(
            &table,
            "y",
            &ShapesConfig::default(),
            &crate::gbm::ModelBasis::default(),
        );
        assert!(!out.capped);
        let hinge = out
            .findings
            .iter()
            .find(|f| f.metrics()["form"] == "hinge_shape")
            .expect("hinge reported");
        assert_eq!(hinge.specification.form.as_deref(), Some("hinge_shape"));
        assert_eq!(hinge.subject.inputs, vec!["x".to_string()]);
        assert_eq!(hinge.subject.target.as_deref(), Some("y"));
        let cut = hinge.metrics()["cut"].as_f64().unwrap();
        assert!((cut - 0.4).abs() < 0.02, "{cut}");
        hinge.validate().unwrap();
    }

    #[test]
    fn noise_curve_adjusts_to_near_zero() {
        // Deterministic pseudo-noise: y alternates by a hash of i.
        let n = 400;
        let xs: Vec<f64> = (0..n).map(|i| i as f64 / n as f64).collect();
        let ys: Vec<f64> = (0..n)
            .map(|i| ((i * 2654435761usize) % 97) as f64 / 97.0)
            .collect();
        let d = shape_diagnostics(&xs, &ys);
        assert!(d.curve_r2 < 0.05, "curve_r2 = {}", d.curve_r2);
        assert!(d.linear_r2 < 0.05, "linear_r2 = {}", d.linear_r2);
    }
}
