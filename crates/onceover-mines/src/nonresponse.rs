//! Observed values where a column is mostly missing, against where it
//! is present (issue #498).
//!
//! A survey column is often missing on the nonrespondents, and a
//! flag column marks them (`responded = 0`). When some of the flagged
//! rows still carry a value (a follow-up of a random subset of the
//! nonrespondents, an administrative record), those values are the
//! only evidence in the table about the missing ones. If they differ
//! from the respondents' values, the missing values are probably not
//! like the observed ones, and complete-case statistics are biased.
//!
//! For each numeric column missing on 1% to 95% of rows, and each
//! two-valued flag, the flag must nearly mark the gaps: the missing
//! rate on one state is at least 50 points above the other. The
//! column's observed values on the mostly-missing state (at least 20)
//! are compared with those on the other (at least 20) by a Welch z,
//! stated when it clears a Bonferroni bar over the column-by-flag
//! pairs that pass those two filters (which use only where values are
//! missing, not the values compared) at a family alpha of 0.01 and
//! the difference is at least 0.2 pooled standard deviations.
//!
//! The statement says what was measured and no more. When another
//! numeric column correlates with the column (|r| at least 0.3 on the
//! observed rows), the difference at the same value of the most
//! correlated one is stated with its 95% interval, from a
//! least-squares fit of the column on it and the flag. That straight
//! line on one column is a slice of "random given the observed
//! columns", not the whole of it, so the claim names the column and
//! says only one of three things: the interval excludes zero (that
//! adjustment does not account for the difference), the interval lies
//! inside plus or minus 0.2 pooled standard deviations (it does), or
//! neither (the interval is too wide to say). With no such column, the claim says
//! that the other columns were not checked.

use std::collections::BTreeMap;

use onceover_core::{two_valued_flag_states, TypedTable};
use onceover_report::{EvidenceBasis, Finding, Method, Pattern};
use serde_json::json;

const MIN_MISSING_SHARE: f64 = 0.01;
const MAX_MISSING_SHARE: f64 = 0.95;
/// The flag's two missing rates must differ by at least this.
const MIN_RATE_GAP: f64 = 0.5;
/// Observed values needed on each side.
const MIN_OBSERVED: usize = 20;
const ALPHA: f64 = 0.01;
/// Smallest standardised difference stated.
const MIN_D: f64 = 0.2;
/// Smallest correlation for the adjusting column.
const MIN_COVARIATE_R: f64 = 0.3;
/// Statements kept.
const MAX_FINDINGS: usize = 3;
/// The two-sided 95% normal quantile, for the adjusted difference's
/// interval.
const Z95: f64 = 1.959_963_985;

fn mean_var(v: &[f64]) -> (f64, f64) {
    let n = v.len() as f64;
    let m = v.iter().sum::<f64>() / n;
    let var = v.iter().map(|x| (x - m) * (x - m)).sum::<f64>() / (n - 1.0).max(1.0);
    (m, var)
}

fn fmt(v: f64) -> String {
    crate::fmt_float((v * 100.0).round() / 100.0)
}

fn signed(v: f64) -> String {
    if v >= 0.0 {
        format!("+{}", fmt(v))
    } else {
        fmt(v)
    }
}

/// Least-squares fit of y on an intercept, x and a 0/1 indicator;
/// returns the indicator's coefficient and its standard error.
fn adjusted_gap(rows: &[(f64, f64, f64)]) -> Option<(f64, f64)> {
    let n = rows.len();
    if n < 10 {
        return None;
    }
    // Normal equations for [1, x, g].
    let mut a = [[0.0f64; 3]; 3];
    let mut b = [0.0f64; 3];
    for &(y, x, g) in rows {
        let z = [1.0, x, g];
        for (i, zi) in z.iter().enumerate() {
            b[i] += zi * y;
            for (j, zj) in z.iter().enumerate() {
                a[i][j] += zi * zj;
            }
        }
    }
    let inv = invert3(&a)?;
    let beta: Vec<f64> = (0..3)
        .map(|i| (0..3).map(|j| inv[i][j] * b[j]).sum())
        .collect();
    let rss: f64 = rows
        .iter()
        .map(|&(y, x, g)| {
            let e = y - beta[0] - beta[1] * x - beta[2] * g;
            e * e
        })
        .sum();
    let sigma2 = rss / (n as f64 - 3.0);
    let se = (sigma2 * inv[2][2]).sqrt();
    (se > 0.0).then_some((beta[2], se))
}

fn invert3(m: &[[f64; 3]; 3]) -> Option<[[f64; 3]; 3]> {
    let det = m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1])
        - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
        + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0]);
    if det.abs() < 1e-12 {
        return None;
    }
    let c =
        |r0: usize, c0: usize, r1: usize, c1: usize| m[r0][c0] * m[r1][c1] - m[r0][c1] * m[r1][c0];
    let adj = [
        [c(1, 1, 2, 2), -c(0, 1, 2, 2), c(0, 1, 1, 2)],
        [-c(1, 0, 2, 2), c(0, 0, 2, 2), -c(0, 0, 1, 2)],
        [c(1, 0, 2, 1), -c(0, 0, 2, 1), c(0, 0, 1, 1)],
    ];
    let mut out = [[0.0; 3]; 3];
    for (i, row) in adj.iter().enumerate() {
        for (j, v) in row.iter().enumerate() {
            out[i][j] = v / det;
        }
    }
    Some(out)
}

struct Test {
    col: usize,
    flag: usize,
    /// The flag state on which the column is mostly missing.
    low: bool,
    rate_low: f64,
    rate_high: f64,
    low_vals: Vec<f64>,
    high_vals: Vec<f64>,
}

/// The scan over the table's numeric columns and two-valued flags.
pub fn observed_by_flag(table: &TypedTable, excluded: &[usize]) -> (Vec<Finding>, String) {
    let n = table.n;
    let flags: Vec<(usize, Vec<Option<bool>>)> = (0..table.cols.len())
        .filter(|c| !excluded.contains(c))
        .filter_map(|c| two_valued_flag_states(table, c).map(|s| (c, s)))
        .collect();
    let mut tests: Vec<Test> = Vec::new();
    for (c, col) in table.cols.iter().enumerate() {
        if !col.is_numeric() || excluded.contains(&c) || flags.iter().any(|f| f.0 == c) {
            continue;
        }
        let missing = col.null_count();
        let share = missing as f64 / n.max(1) as f64;
        if !(MIN_MISSING_SHARE..=MAX_MISSING_SHARE).contains(&share) {
            continue;
        }
        for (fc, states) in &flags {
            let mut count = [[0usize; 2]; 2]; // [state][missing]
            let mut vals: [Vec<f64>; 2] = [Vec::new(), Vec::new()];
            for (r, s) in states.iter().enumerate() {
                let Some(s) = s else { continue };
                let v = col.numeric_at(r).filter(|v| v.is_finite());
                count[usize::from(*s)][usize::from(v.is_none())] += 1;
                if let Some(v) = v {
                    vals[usize::from(*s)].push(v);
                }
            }
            let rate = |s: usize| count[s][1] as f64 / (count[s][0] + count[s][1]).max(1) as f64;
            let (r0, r1) = (rate(0), rate(1));
            let low = r1 > r0;
            let (rl, rh) = if low { (r1, r0) } else { (r0, r1) };
            if rl - rh < MIN_RATE_GAP {
                continue;
            }
            let [v0, v1] = vals;
            let (low_vals, high_vals) = if low { (v1, v0) } else { (v0, v1) };
            if low_vals.len() < MIN_OBSERVED || high_vals.len() < MIN_OBSERVED {
                continue;
            }
            tests.push(Test {
                col: c,
                flag: *fc,
                low,
                rate_low: rl,
                rate_high: rh,
                low_vals,
                high_vals,
            });
        }
    }
    if tests.is_empty() {
        return (
            Vec::new(),
            "observed values by response flag: no numeric column with gaps that a two-valued flag nearly marks and that is observed on both of its states".into(),
        );
    }
    let bar = crate::hotspots::inv_normal_cdf(1.0 - ALPHA / (2.0 * tests.len() as f64));
    let mut hits: Vec<(f64, Finding)> = Vec::new();
    for t in &tests {
        let (ml, vl) = mean_var(&t.low_vals);
        let (mh, vh) = mean_var(&t.high_vals);
        let se = (vl / t.low_vals.len() as f64 + vh / t.high_vals.len() as f64).sqrt();
        let pooled = ((vl + vh) / 2.0).sqrt();
        if se <= 0.0 || pooled <= 0.0 {
            continue;
        }
        let diff = ml - mh;
        let z = diff / se;
        let d = diff / pooled;
        if z.abs() < bar || d.abs() < MIN_D {
            continue;
        }
        let (cname, fname) = (&table.names[t.col], &table.names[t.flag]);
        let state = |s: bool| {
            if table.cols[t.flag].is_numeric() {
                usize::from(s).to_string()
            } else {
                s.to_string()
            }
        };
        let (low_label, high_label) = (state(t.low), state(!t.low));
        // The difference at the same value of the strongest other
        // numeric column.
        let col = &table.cols[t.col];
        let flag_states = &flags.iter().find(|f| f.0 == t.flag).expect("tested flag").1;
        let mut adjusted: Option<(String, f64, f64)> = None;
        let mut best_r = MIN_COVARIATE_R;
        for (xc, xcol) in table.cols.iter().enumerate() {
            if xc == t.col || xc == t.flag || excluded.contains(&xc) || !xcol.is_numeric() {
                continue;
            }
            if flags.iter().any(|f| f.0 == xc) {
                continue;
            }
            let rows: Vec<(f64, f64, f64)> = (0..n)
                .filter_map(|r| {
                    let y = col.numeric_at(r).filter(|v| v.is_finite())?;
                    let x = xcol.numeric_at(r).filter(|v| v.is_finite())?;
                    let g = flag_states[r]?;
                    Some((y, x, f64::from(u8::from(g == t.low))))
                })
                .collect();
            let (ys, xs): (Vec<f64>, Vec<f64>) = rows.iter().map(|r| (r.0, r.1)).unzip();
            let Some(r) = onceover_core::stats::pearson(&xs, &ys) else {
                continue;
            };
            if r.abs() <= best_r {
                continue;
            }
            if let Some((gap, gse)) = adjusted_gap(&rows) {
                best_r = r.abs();
                adjusted = Some((table.names[xc].clone(), gap, gse));
            }
        }
        // What the one-column adjustment shows, scoped to that column.
        let material = MIN_D * pooled;
        let adjustment = match &adjusted {
            Some((x, gap, gse)) => {
                let (lo, hi) = (gap - Z95 * gse, gap + Z95 * gse);
                let reading = if lo > 0.0 || hi < 0.0 {
                    format!(", so a straight-line adjustment for {x} does not account for it")
                } else if lo > -material && hi < material {
                    format!(
                        ", inside plus or minus {} (0.2 pooled standard deviations), so a straight-line adjustment for {x} accounts for it",
                        fmt(material)
                    )
                } else {
                    format!(", too wide to say whether {x} accounts for it")
                };
                format!(
                    " At the same {x}, the column most correlated with {cname}, the difference is {} (95% interval {} to {}){reading}; other columns, and other forms of {x}, were not checked.",
                    signed(*gap),
                    signed(lo),
                    signed(hi),
                )
            }
            None => format!(
                " No other numeric column correlates with {cname} at |r| of 0.3 or more on the observed rows, so this does not say whether other columns account for the difference."
            ),
        };
        let claim = format!(
            "{cname} is missing on {:.0}% of rows where {fname} = {low_label} against {:.0}% where {fname} = {high_label}, and the {} values observed where {fname} = {low_label} average {} against {} where {fname} = {high_label} (difference {}, z {:.1}). If those values stand for the missing ones, the missing values differ from the observed ones, so complete-case statistics of {cname} are biased.{adjustment}",
            100.0 * t.rate_low,
            100.0 * t.rate_high,
            t.low_vals.len(),
            fmt(ml),
            fmt(mh),
            signed(diff),
            z,
        );
        let mut metrics = BTreeMap::from([
            ("column".into(), json!(cname)),
            ("flag_column".into(), json!(fname)),
            ("missing_rate_flagged".into(), json!(t.rate_low)),
            ("missing_rate_other".into(), json!(t.rate_high)),
            ("observed_flagged".into(), json!(t.low_vals.len())),
            ("observed_other".into(), json!(t.high_vals.len())),
            ("mean_flagged".into(), json!(ml)),
            ("mean_other".into(), json!(mh)),
            ("difference".into(), json!(diff)),
            ("standardized_difference".into(), json!(d)),
            ("z".into(), json!(z)),
            ("bar".into(), json!(bar)),
            ("pattern".into(), json!("observed_by_flag")),
        ]);
        if let Some((x, gap, gse)) = &adjusted {
            metrics.insert("adjusted_for".into(), json!(x));
            metrics.insert("adjusted_difference".into(), json!(gap));
            metrics.insert("adjusted_se".into(), json!(gse));
            metrics.insert(
                "adjusted_interval".into(),
                json!([gap - Z95 * gse, gap + Z95 * gse]),
            );
            metrics.insert("material_difference".into(), json!(material));
        }
        let finding = Finding::new(
            Pattern::MissingValues,
            BTreeMap::from([("columns".into(), json!([cname, fname]))]),
            claim,
            EvidenceBasis::Measured,
            (0.75 + 0.05 * (z.abs() - bar).min(3.0)).min(0.9),
            metrics,
            Some(format!(
                "{fname} nearly marks the rows where {cname} is missing; the rows on that side that still carry a value are the table's only evidence about the missing values. Whether they represent the missing rows depends on how they came to be observed (a random follow-up does; a selective one does not)"
            )),
            Method::new(
                "missingness",
                "observed_by_flag",
                "observed values on the flag state where the column is mostly missing against the other state, Welch z at a Bonferroni bar over the column-by-flag pairs whose missing rates differ by at least 50 points and that have at least 20 observed values on each state (family alpha 0.01); the flag's coefficient, with its 95% interval, in a least-squares fit on the most correlated other numeric column, read against plus or minus 0.2 pooled standard deviations (onceover v0.1)",
            ),
        );
        hits.push((z.abs(), finding));
    }
    hits.sort_by(|a, b| b.0.total_cmp(&a.0));
    let found = hits.len();
    hits.truncate(MAX_FINDINGS);
    let clause = format!(
        "observed values by response flag: {} column-by-flag pairs pass the missing-rate and observed-count filters (the Bonferroni family), bar |z| >= {bar:.2}; {found} differ",
        tests.len()
    );
    (hits.into_iter().map(|(_, f)| f).collect(), clause)
}
