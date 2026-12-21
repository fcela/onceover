//! Whether a pooled relation between two columns holds along an
//! ordered axis.
//!
//! The association passes pool every row. When the rows are ordered
//! along a declared axis and the slope of y on x reverses part way
//! (+2 before day 400, -1 after), the pooled slope is a weak +0.6 and
//! the association pass calls the pair weakly positive: the one fact
//! that matters, that the relation changed, is lost. This pass sorts
//! the rows along the axis and, for each pair it checks, scans every
//! split between distinct axis values for the one where separate
//! lines before and after differ most in slope (each side with its
//! own intercept). A split is stated when the slope difference
//! clears a Bonferroni bar over the pairs and splits scanned and the
//! relation reverses or vanishes: the slopes differ by at least the
//! larger of the two. Pooled association statements on the pair are
//! qualified with the two slopes.
//!
//! Rows along an ordered axis are rarely independent. Two unrelated
//! persistent series (AR(1) at 0.9) give least-squares slopes whose
//! sampling variance is several times the independent-row formula,
//! and a split scan over them finds a "reversal" in most samples. The
//! slope variance on each side of the chosen split is therefore
//! inflated by (1 + r_x r_u) / (1 - r_x r_u), with r_x the lag-1
//! autocorrelation of x and r_u that of the residuals on that side
//! (the AR(1) approximation the series trend test also uses).

use std::collections::BTreeMap;

use onceover_core::{dateutil, TypedCol, TypedTable};
use onceover_report::{Category, EvidenceBasis, Finding, Method, Pattern};
use serde_json::json;

/// Each side of a split keeps at least this many rows, and this
/// share of them.
const MIN_SIDE_ROWS: usize = 30;
const TRIM_SHARE: f64 = 0.1;
/// At most this many rows are scanned, by a stride along the axis.
const MAX_ROWS: usize = 20_000;
/// At most this many pairs are scanned.
const MAX_PAIRS: usize = 64;
/// Family-wise error over the pairs and splits scanned.
const FAMILY_ALPHA: f64 = 0.01;
/// The product of the two lag-1 autocorrelations is capped here, so
/// the variance inflation stays finite (at most 199).
const MAX_RHO_PRODUCT: f64 = 0.99;

/// The axis value of each row as a sortable number, and how to show it.
#[derive(Clone, Copy)]
enum AxisKind {
    Number,
    Date,
    Datetime,
}

fn axis_keys(table: &TypedTable, axis: usize) -> (Vec<Option<f64>>, AxisKind) {
    let col = &table.cols[axis];
    match col {
        TypedCol::Date { vals } => (
            vals.iter().map(|v| v.map(f64::from)).collect(),
            AxisKind::Date,
        ),
        TypedCol::Datetime { .. } => (
            (0..table.n)
                .map(|r| col.datetime_micros(r).map(|m| m as f64))
                .collect(),
            AxisKind::Datetime,
        ),
        _ => (
            (0..table.n).map(|r| col.numeric_at(r)).collect(),
            AxisKind::Number,
        ),
    }
}

fn axis_label(kind: AxisKind, v: f64) -> String {
    match kind {
        AxisKind::Number => crate::fmt_float(v),
        AxisKind::Date => dateutil::iso_date(v as i64),
        AxisKind::Datetime => dateutil::iso_datetime(v as i64),
    }
}

fn is_numeric(col: &TypedCol) -> bool {
    matches!(
        col,
        TypedCol::I64 { .. }
            | TypedCol::U64 { .. }
            | TypedCol::F64 { .. }
            | TypedCol::Decimal { .. }
    )
}

/// Running sums for OLS of y on x over any prefix of the sorted rows.
struct Prefix {
    n: Vec<f64>,
    sx: Vec<f64>,
    sy: Vec<f64>,
    sxx: Vec<f64>,
    sxy: Vec<f64>,
    syy: Vec<f64>,
}

struct Seg {
    slope: f64,
    sse: f64,
    sxx: f64,
}

/// Lag-1 autocorrelation of a sequence about its mean, 0 for a
/// constant sequence.
fn lag1(v: &[f64]) -> f64 {
    if v.len() < 3 {
        return 0.0;
    }
    let m = v.iter().sum::<f64>() / v.len() as f64;
    let den: f64 = v.iter().map(|a| (a - m) * (a - m)).sum();
    if den <= 0.0 {
        return 0.0;
    }
    let num: f64 = v.windows(2).map(|w| (w[0] - m) * (w[1] - m)).sum();
    num / den
}

/// The AR(1) variance inflation of a least-squares slope on one side
/// of the split: (1 + r_x r_u) / (1 - r_x r_u), never below 1, with
/// r_x the lag-1 autocorrelation of x and r_u that of the residuals.
fn inflation(x: &[f64], y: &[f64], slope: f64) -> (f64, f64, f64) {
    let n = x.len().max(1) as f64;
    let mx = x.iter().sum::<f64>() / n;
    let my = y.iter().sum::<f64>() / n;
    let resid: Vec<f64> = x
        .iter()
        .zip(y)
        .map(|(a, b)| (b - my) - slope * (a - mx))
        .collect();
    let (rx, ru) = (lag1(x), lag1(&resid));
    let prod = (rx * ru).clamp(0.0, MAX_RHO_PRODUCT);
    ((1.0 + prod) / (1.0 - prod), rx, ru)
}

impl Prefix {
    /// The sums are taken over x and y centred on their means, so a
    /// column with a large offset (an epoch-like or identifier-like
    /// magnitude) does not lose its centred sums to cancellation.
    fn new(x: &[f64], y: &[f64]) -> Self {
        let m = x.len() + 1;
        let mean = |v: &[f64]| v.iter().sum::<f64>() / v.len().max(1) as f64;
        let (mx, my) = (mean(x), mean(y));
        let mut p = Prefix {
            n: vec![0.0; m],
            sx: vec![0.0; m],
            sy: vec![0.0; m],
            sxx: vec![0.0; m],
            sxy: vec![0.0; m],
            syy: vec![0.0; m],
        };
        for (i, (a, b)) in x.iter().zip(y).enumerate() {
            let (a, b) = (a - mx, b - my);
            p.n[i + 1] = p.n[i] + 1.0;
            p.sx[i + 1] = p.sx[i] + a;
            p.sy[i + 1] = p.sy[i] + b;
            p.sxx[i + 1] = p.sxx[i] + a * a;
            p.sxy[i + 1] = p.sxy[i] + a * b;
            p.syy[i + 1] = p.syy[i] + b * b;
        }
        p
    }

    fn seg(&self, lo: usize, hi: usize) -> Seg {
        let n = self.n[hi] - self.n[lo];
        let sx = self.sx[hi] - self.sx[lo];
        let sy = self.sy[hi] - self.sy[lo];
        let cxx = (self.sxx[hi] - self.sxx[lo]) - sx * sx / n;
        let cxy = (self.sxy[hi] - self.sxy[lo]) - sx * sy / n;
        let cyy = (self.syy[hi] - self.syy[lo]) - sy * sy / n;
        if cxx <= 0.0 {
            return Seg {
                slope: 0.0,
                sse: cyy.max(0.0),
                sxx: 0.0,
            };
        }
        let slope = cxy / cxx;
        Seg {
            slope,
            sse: (cyy - slope * cxy).max(0.0),
            sxx: cxx,
        }
    }
}

/// The best split for one pair, measured on rows sorted by the axis.
struct Split {
    k: usize,
    /// The slope-difference t with the autocorrelation inflation.
    t: f64,
    /// The same t under the independent-row formula.
    t_independent: f64,
    inflation_before: f64,
    inflation_after: f64,
    lag1_x: [f64; 2],
    lag1_residual: [f64; 2],
    before: f64,
    after: f64,
    pooled: f64,
    se_before: f64,
    se_after: f64,
    range_lo: usize,
    range_hi: usize,
    rows: usize,
}

fn scan(keys: &[f64], x: &[f64], y: &[f64]) -> Option<(Split, usize)> {
    let n = x.len();
    let trim = MIN_SIDE_ROWS.max((TRIM_SHARE * n as f64) as usize);
    if n < 2 * trim + 4 {
        return None;
    }
    let p = Prefix::new(x, y);
    let pooled = p.seg(0, n);
    if pooled.sxx <= 0.0 {
        return None;
    }
    let mut costs = vec![f64::INFINITY; n + 1];
    let mut best: Option<(usize, f64)> = None;
    let mut splits = 0usize;
    for k in trim..=(n - trim) {
        if keys[k - 1] == keys[k] {
            continue;
        }
        let (a, b) = (p.seg(0, k), p.seg(k, n));
        if a.sxx <= 0.0 || b.sxx <= 0.0 {
            continue;
        }
        splits += 1;
        let sse = a.sse + b.sse;
        costs[k] = sse;
        let s2 = sse / (n - 4) as f64;
        let se = (s2 / a.sxx + s2 / b.sxx).sqrt();
        if se <= 0.0 {
            continue;
        }
        let t = (a.slope - b.slope) / se;
        if best.is_none_or(|(_, bt)| t.abs() > bt.abs()) {
            best = Some((k, t));
        }
    }
    let (k, t_independent) = best?;
    let (a, b) = (p.seg(0, k), p.seg(k, n));
    let s2 = (a.sse + b.sse) / (n - 4) as f64;
    let (fa, rxa, rua) = inflation(&x[..k], &y[..k], a.slope);
    let (fb, rxb, rub) = inflation(&x[k..], &y[k..], b.slope);
    let se_adj = (s2 * fa / a.sxx + s2 * fb / b.sxx).sqrt();
    let t = if se_adj > 0.0 {
        (a.slope - b.slope) / se_adj
    } else {
        0.0
    };
    // The located range: splits whose cost is within 3.84 residual
    // variances of the chosen split's.
    let bar = costs[k] + 3.84 * s2;
    let (mut lo, mut hi) = (k, k);
    while lo > trim && costs[lo - 1] <= bar {
        lo -= 1;
    }
    while hi < n - trim && costs[hi + 1] <= bar {
        hi += 1;
    }
    Some((
        Split {
            k,
            t,
            t_independent,
            inflation_before: fa,
            inflation_after: fb,
            lag1_x: [rxa, rxb],
            lag1_residual: [rua, rub],
            before: a.slope,
            after: b.slope,
            pooled: pooled.slope,
            se_before: (s2 * fa / a.sxx).sqrt(),
            se_after: (s2 * fb / b.sxx).sqrt(),
            range_lo: lo,
            range_hi: hi,
            rows: n,
        },
        splits,
    ))
}

/// The pair's rows with axis, x and y present, sorted by the axis and
/// thinned by a stride to at most [`MAX_ROWS`].
fn ordered(keys: &[Option<f64>], xc: &TypedCol, yc: &TypedCol) -> (Vec<f64>, Vec<f64>, Vec<f64>) {
    let mut rows: Vec<(f64, f64, f64)> = keys
        .iter()
        .enumerate()
        .filter_map(|(r, k)| Some(((*k)?, xc.numeric_at(r)?, yc.numeric_at(r)?)))
        .filter(|(k, a, b)| k.is_finite() && a.is_finite() && b.is_finite())
        .collect();
    rows.sort_by(|a, b| a.0.total_cmp(&b.0));
    let stride = rows.len().div_ceil(MAX_ROWS).max(1);
    let mut out = (Vec::new(), Vec::new(), Vec::new());
    for r in rows.into_iter().step_by(stride) {
        out.0.push(r.0);
        out.1.push(r.1);
        out.2.push(r.2);
    }
    out
}

/// The pairs to check: the designated numeric target against every
/// other numeric column, or, with no such target, the numeric pairs
/// that association and dependence statements already name. Past
/// [`MAX_PAIRS`], the pairs those statements name come first, then
/// the rest by name. Returns the pairs kept and how many there were.
fn pairs(
    table: &TypedTable,
    axis: usize,
    target: Option<&str>,
    excluded: &[usize],
    findings: &[Finding],
) -> (Vec<(usize, usize)>, usize) {
    let usable = |i: usize| i != axis && !excluded.contains(&i) && is_numeric(&table.cols[i]);
    let col_of = |name: &str| table.names.iter().position(|n| n == name);
    let named = |a: usize, b: usize| {
        findings.iter().any(|f| {
            matches!(f.category, Category::Associations | Category::Dependencies)
                && f.subject.columns.len() == 2
                && f.subject.columns.contains(&table.names[a])
                && f.subject.columns.contains(&table.names[b])
        })
    };
    let mut out: Vec<(usize, usize)> = Vec::new();
    if let Some(t) = target.and_then(col_of).filter(|&t| usable(t)) {
        for x in (0..table.cols.len()).filter(|&i| i != t && usable(i)) {
            out.push((t, x));
        }
    } else {
        for f in findings {
            if !matches!(f.category, Category::Associations | Category::Dependencies) {
                continue;
            }
            let cols: Vec<usize> = f.subject.columns.iter().filter_map(|c| col_of(c)).collect();
            if cols.len() == 2 && cols.iter().all(|&i| usable(i)) {
                // The response is the column whose name sorts later,
                // so the statement does not depend on column order.
                let (a, b) = (cols[0], cols[1]);
                let pair = if table.names[a] > table.names[b] {
                    (a, b)
                } else {
                    (b, a)
                };
                if !out.contains(&pair) {
                    out.push(pair);
                }
            }
        }
    }
    out.sort_by(|p, q| {
        (!named(p.0, p.1), &table.names[p.0], &table.names[p.1]).cmp(&(
            !named(q.0, q.1),
            &table.names[q.0],
            &table.names[q.1],
        ))
    });
    let total = out.len();
    out.truncate(MAX_PAIRS);
    (out, total)
}

/// Scans the pairs along `axis`, states each pair whose relation
/// reverses or vanishes at a split, and qualifies the pooled
/// association statements on those pairs. Returns the new findings
/// and a coverage line.
pub fn slope_stability(
    table: &TypedTable,
    axis: &str,
    target: Option<&str>,
    excluded: &[usize],
    findings: &mut [Finding],
) -> (Vec<Finding>, String) {
    let Some(axis_idx) = table.names.iter().position(|n| n == axis) else {
        return (Vec::new(), format!("axis '{axis}' is not a column"));
    };
    let (keys, kind) = axis_keys(table, axis_idx);
    if keys.iter().all(Option::is_none) {
        return (Vec::new(), format!("axis '{axis}' has no orderable values"));
    }
    let (checked, candidates) = pairs(table, axis_idx, target, excluded, findings);
    let scanned: Vec<(usize, usize, Split, usize)> = checked
        .iter()
        .filter_map(|&(yi, xi)| {
            let (k, x, y) = ordered(&keys, &table.cols[xi], &table.cols[yi]);
            scan(&k, &x, &y).map(|(s, splits)| (yi, xi, s, splits))
        })
        .collect();
    let family: usize = scanned.iter().map(|s| s.3).sum::<usize>().max(1);
    // P(|Z| > z) <= 2 exp(-z^2 / 2): a conservative Bonferroni bar.
    let bar = (2.0 * (2.0 * family as f64 / FAMILY_ALPHA).ln()).sqrt();
    let mut out = Vec::new();
    for (yi, xi, s, _) in &scanned {
        let change = (s.before - s.after).abs();
        let larger = s.before.abs().max(s.after.abs());
        if s.t.abs() < bar || change < larger {
            continue;
        }
        let (yn, xn) = (&table.names[*yi], &table.names[*xi]);
        let (k, _, _) = ordered(&keys, &table.cols[*xi], &table.cols[*yi]);
        let at = axis_label(kind, k[s.k]);
        let lo = axis_label(kind, k[s.range_lo]);
        let hi = axis_label(kind, k[s.range_hi.min(k.len() - 1)]);
        let reverses = s.before * s.after < 0.0;
        let claim = format!(
            "the slope of {yn} on {xn} {} along {axis}: {} before {axis} {at} and {} from then on (break located between {lo} and {hi}); pooled over all rows it is {}, which describes neither part",
            if reverses { "reverses" } else { "fades" },
            crate::fmt_float(s.before),
            crate::fmt_float(s.after),
            crate::fmt_float(s.pooled),
        );
        let metrics = BTreeMap::from([
            ("breakpoint".to_string(), json!(at)),
            ("break_range_start".to_string(), json!(lo)),
            ("break_range_end".to_string(), json!(hi)),
            ("slope_before".to_string(), json!(s.before)),
            ("slope_after".to_string(), json!(s.after)),
            ("se_before".to_string(), json!(s.se_before)),
            ("se_after".to_string(), json!(s.se_after)),
            ("pooled_slope".to_string(), json!(s.pooled)),
            ("t_difference".to_string(), json!(s.t)),
            (
                "t_difference_independent_rows".to_string(),
                json!(s.t_independent),
            ),
            (
                "variance_inflation_before".to_string(),
                json!(s.inflation_before),
            ),
            (
                "variance_inflation_after".to_string(),
                json!(s.inflation_after),
            ),
            ("lag1_autocorrelation_x".to_string(), json!(s.lag1_x)),
            (
                "lag1_autocorrelation_residual".to_string(),
                json!(s.lag1_residual),
            ),
            ("bar".to_string(), json!(bar)),
            ("splits_scanned".to_string(), json!(family)),
            ("pairs_scanned".to_string(), json!(scanned.len())),
            ("rows".to_string(), json!(s.rows)),
            ("reverses".to_string(), json!(reverses)),
            ("x".to_string(), json!(xn)),
        ]);
        out.push(Finding::new(
            Pattern::SlopeBreak,
            BTreeMap::from([
                ("columns".to_string(), json!([yn, xn])),
                ("column".to_string(), json!(yn)),
                ("time_column".to_string(), json!(axis)),
            ]),
            claim,
            EvidenceBasis::Estimated,
            0.75,
            metrics,
            Some(format!(
                "a pooled association between {yn} and {xn} misstates both parts; quote the slope for the part of {axis} that matters, or model the change"
            )),
            Method::new(
                "slope_stability",
                "split_regression_slope_scan",
                "separate least-squares lines of one column on another before and after each split between distinct axis values (10% trimming, at least 30 rows a side); the split with the largest slope-difference t is kept when that t, with each side's slope variance inflated by (1 + r_x r_u) / (1 - r_x r_u) for the lag-1 autocorrelations of x and of the residuals on that side, clears a Bonferroni bar over every pair and split scanned and the slopes differ by at least the larger of the two (onceover v0.1)",
            ),
        ));
        for f in findings.iter_mut() {
            if !matches!(f.category, Category::Associations | Category::Dependencies) {
                continue;
            }
            let mut cols: Vec<&str> = f.subject.columns.iter().map(String::as_str).collect();
            cols.sort_unstable();
            let mut want = vec![yn.as_str(), xn.as_str()];
            want.sort_unstable();
            if cols != want {
                continue;
            }
            f.claim = format!(
                "{}; along {axis} the slope of {yn} on {xn} is {} before {at} and {} after, so this pooled figure describes neither part",
                f.claim.trim_end_matches('.'),
                crate::fmt_float(s.before),
                crate::fmt_float(s.after),
            );
            if let Some(ev) = f.evidence.first_mut() {
                ev.metrics.insert(
                    "slope_along_axis".into(),
                    json!({"axis": axis, "breakpoint": at, "slope_before": s.before, "slope_after": s.after}),
                );
            }
        }
    }
    let truncated = if candidates > checked.len() {
        format!(
            " ({} of {candidates} candidate pairs kept: those association statements name first, then by name)",
            checked.len()
        )
    } else {
        String::new()
    };
    let detail = format!(
        "{} pair(s) scanned along {axis}{truncated} over {family} split(s); {} with a slope that reverses or fades",
        scanned.len(),
        out.len()
    );
    (out, detail)
}
