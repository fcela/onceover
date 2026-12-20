//! Two columns that reach their extremes together.
//!
//! A correlation of 0.3 says little about the tails. Under a normal
//! (Gaussian) dependence at that correlation, two columns land in
//! their top 1% on the same row about 0.05% of the time; a
//! t-copula with the same correlation does it five times as often.
//! For risk questions that difference is the answer, and an
//! association line that calls the pair weak points the reader away
//! from it.
//!
//! The check works on ranks, so the columns' own distributions do not
//! matter. Each column is turned into normal scores, their correlation
//! gives the Gaussian dependence that matches the pair's ranks, and for
//! each corner (both high, both low, one high and the other low) at the
//! 5% and 1% levels the observed count of rows in the corner is set
//! against the count that Gaussian dependence implies. A corner is
//! stated when it holds at least twice the implied count, at least ten
//! rows, and a Poisson tail probability below 1e-5 under the implied
//! count.
//! Both columns need at least 200 distinct values.

use std::collections::BTreeMap;

use onceover_core::{TypedCol, TypedTable};
use onceover_report::{Category, EvidenceBasis, Finding, Method, Pattern};
use serde_json::json;

use crate::dep::{gamma_p, norm_sf};
use crate::hotspots::inv_normal_cdf;

/// Tail levels checked, as the share of rows in each margin's tail.
const LEVELS: [f64; 2] = [0.05, 0.01];
/// Each margin's tail must hold at least this many rows for a level.
const MIN_TAIL_ROWS: usize = 50;
/// A corner must hold at least this many rows.
const MIN_JOINT_ROWS: usize = 10;
/// Observed over Gaussian-implied rows in the corner.
const MIN_RATIO: f64 = 2.0;
/// Poisson upper-tail probability of the observed count under the
/// Gaussian-implied count.
const MAX_P: f64 = 1e-5;
/// Pairs this closely related are left to the association statements.
const MAX_ABS_RHO: f64 = 0.9;
/// At most this many pairs are checked.
const MAX_PAIRS: usize = 64;
/// Each column needs this many distinct values: on a column with a
/// few values (years of schooling, hours heaped at round numbers) the
/// tails are a handful of tied values, and the Gaussian benchmark,
/// which assumes continuous columns, does not apply.
const MIN_DISTINCT: usize = 200;
/// Without a target, all numeric pairs are checked up to this many
/// numeric columns, and only pairs named by association statements
/// beyond it.
const ALL_PAIRS_UP_TO: usize = 12;

fn is_numeric(col: &TypedCol) -> bool {
    matches!(
        col,
        TypedCol::I64 { .. }
            | TypedCol::U64 { .. }
            | TypedCol::F64 { .. }
            | TypedCol::Decimal { .. }
    )
}

/// Average ranks, 0-based.
fn avg_ranks(v: &[f64]) -> Vec<f64> {
    let n = v.len();
    let mut idx: Vec<usize> = (0..n).collect();
    idx.sort_by(|&a, &b| v[a].total_cmp(&v[b]));
    let mut r = vec![0.0; n];
    let mut i = 0;
    while i < n {
        let mut j = i;
        while j + 1 < n && v[idx[j + 1]] == v[idx[i]] {
            j += 1;
        }
        let avg = (i + j) as f64 / 2.0;
        for &k in &idx[i..=j] {
            r[k] = avg;
        }
        i = j + 1;
    }
    r
}

fn pearson(a: &[f64], b: &[f64]) -> f64 {
    let n = a.len() as f64;
    let (ma, mb) = (a.iter().sum::<f64>() / n, b.iter().sum::<f64>() / n);
    let (mut sab, mut saa, mut sbb) = (0.0, 0.0, 0.0);
    for (x, y) in a.iter().zip(b) {
        sab += (x - ma) * (y - mb);
        saa += (x - ma) * (x - ma);
        sbb += (y - mb) * (y - mb);
    }
    if saa <= 0.0 || sbb <= 0.0 {
        0.0
    } else {
        sab / (saa * sbb).sqrt()
    }
}

fn distinct(v: &[f64]) -> usize {
    let mut s = v.to_vec();
    s.sort_by(|a, b| a.total_cmp(b));
    s.dedup();
    s.len()
}

fn norm_pdf(x: f64) -> f64 {
    (-0.5 * x * x).exp() / (2.0 * std::f64::consts::PI).sqrt()
}

/// P(Z1 > a, Z2 > b) for standard normals with correlation rho, by
/// Simpson's rule on the integral of φ(x)·P(Z2 > b | Z1 = x) over x > a.
fn upper_orthant(a: f64, b: f64, rho: f64) -> f64 {
    let s = (1.0 - rho * rho).sqrt();
    let hi = a.max(-8.0) + 16.0;
    let lo = a.max(-8.0);
    let steps = 2000;
    let h = (hi - lo) / steps as f64;
    let f = |x: f64| norm_pdf(x) * norm_sf((b - rho * x) / s);
    let mut sum = f(lo) + f(hi);
    for k in 1..steps {
        let x = lo + k as f64 * h;
        sum += if k % 2 == 1 { 4.0 } else { 2.0 } * f(x);
    }
    sum * h / 3.0
}

/// P(X ≥ k) for X ~ Poisson(lambda).
fn poisson_upper(k: usize, lambda: f64) -> f64 {
    if k == 0 {
        1.0
    } else {
        gamma_p(k as f64, lambda)
    }
}

/// One corner at one level.
#[derive(Clone)]
struct Corner {
    /// +1 for the upper tail, -1 for the lower, per column (a, b).
    sides: (i8, i8),
    level: f64,
    joint: usize,
    tail_a: usize,
    tail_b: usize,
    implied: f64,
    inflation: f64,
    p: f64,
}

/// Rows in the given tail of a column: above its (1 - level) quantile
/// for the upper side, below its level quantile for the lower.
fn tail_rows(v: &[f64], level: f64, side: i8) -> Vec<bool> {
    let mut s = v.to_vec();
    s.sort_by(|a, b| a.total_cmp(b));
    let n = s.len();
    let k = ((n as f64) * level).round() as usize;
    if side > 0 {
        let cut = s[n - k - 1];
        v.iter().map(|&x| x > cut).collect()
    } else {
        let cut = s[k];
        v.iter().map(|&x| x < cut).collect()
    }
}

/// Autocorrelations of a 0/1 series at lags 1..=max_lag, computed from
/// the positions of its set rows (the series is sparse).
fn autocorrelations(v: &[bool], max_lag: usize) -> Vec<f64> {
    let n = v.len();
    let ones: Vec<usize> = (0..n).filter(|&i| v[i]).collect();
    let m = ones.len() as f64 / n as f64;
    let var = m * (1.0 - m);
    if var <= 0.0 {
        return vec![0.0; max_lag];
    }
    (1..=max_lag)
        .map(|k| {
            let both = ones.iter().filter(|&&i| i + k < n && v[i + k]).count() as f64;
            let pairs = (n - k) as f64;
            (both / pairs - m * m) / var
        })
        .collect()
}

/// Variance inflation of the count of rows where two tail indicators
/// are both set, when each is autocorrelated in row order:
/// 1 + 2 Σ_k r_a(k) r_b(k), the variance of a sum of products of two
/// independent stationary series. Rows in no particular order give
/// autocorrelations near zero; unless both lag-1 autocorrelations
/// reach 0.1 there is no inflation, so a shuffle does not move the
/// result.
fn serial_inflation(a: &[bool], b: &[bool]) -> f64 {
    let max_lag = (a.len() / 10).min(250);
    if max_lag == 0 {
        return 1.0;
    }
    let (ra, rb) = (autocorrelations(a, max_lag), autocorrelations(b, max_lag));
    if ra[0] < 0.1 || rb[0] < 0.1 {
        return 1.0;
    }
    let sum: f64 = ra.iter().zip(&rb).map(|(x, y)| (x * y).max(0.0)).sum();
    1.0 + 2.0 * sum
}

fn corners(a: &[f64], b: &[f64]) -> (f64, Vec<Corner>) {
    let n = a.len();
    let score = |v: &[f64]| -> Vec<f64> {
        avg_ranks(v)
            .into_iter()
            .map(|r| inv_normal_cdf((r + 0.5) / n as f64))
            .collect()
    };
    let rho = pearson(&score(a), &score(b));
    let mut out = Vec::new();
    if rho.abs() > MAX_ABS_RHO {
        return (rho, out);
    }
    for &level in &LEVELS {
        let want = (n as f64 * level) as usize;
        if want < MIN_TAIL_ROWS {
            continue;
        }
        for sides in [(1i8, 1i8), (-1, -1), (1, -1), (-1, 1)] {
            let ta = tail_rows(a, level, sides.0);
            let tb = tail_rows(b, level, sides.1);
            let (na, nb) = (
                ta.iter().filter(|&&t| t).count(),
                tb.iter().filter(|&&t| t).count(),
            );
            // Heavy ties at the cut leave a tail far from its nominal
            // share; the comparison would be about the ties.
            let ok = |m: usize| (m as f64) >= 0.8 * want as f64 && (m as f64) <= 1.2 * want as f64;
            if !ok(na) || !ok(nb) {
                continue;
            }
            let joint = ta.iter().zip(&tb).filter(|(x, y)| **x && **y).count();
            let (pa, pb) = (na as f64 / n as f64, nb as f64 / n as f64);
            // The corner in score space: flip a score for a lower tail.
            let r = rho * f64::from(sides.0) * f64::from(sides.1);
            let implied =
                n as f64 * upper_orthant(inv_normal_cdf(1.0 - pa), inv_normal_cdf(1.0 - pb), r);
            // Rows in row order that sit in long runs of the tail (two
            // persistent series in the same excursion) make the corner
            // count vary more than a Poisson count. Scale both counts
            // down by the variance inflation of a product of two
            // autocorrelated indicators before the test.
            let inflation = serial_inflation(&ta, &tb);
            let p = poisson_upper(
                (joint as f64 / inflation).floor() as usize,
                implied / inflation,
            );
            out.push(Corner {
                sides,
                level,
                joint,
                tail_a: na,
                tail_b: nb,
                implied,
                inflation,
                p,
            });
        }
    }
    (rho, out)
}

fn stated(c: &Corner) -> bool {
    c.joint >= MIN_JOINT_ROWS && c.joint as f64 >= MIN_RATIO * c.implied && c.p <= MAX_P
}

fn pct(v: f64) -> String {
    let p = v * 100.0;
    if p >= 10.0 {
        format!("{p:.0}%")
    } else if p >= 1.0 {
        format!("{p:.1}%")
    } else {
        format!("{p:.2}%")
    }
}

fn tail_name(side: i8, level: f64) -> String {
    format!("{} {}", if side > 0 { "top" } else { "bottom" }, pct(level))
}

/// Checks the pairs and returns one statement for each pair with a
/// corner that holds far more rows than Gaussian dependence at the
/// pair's rank correlation implies, with a coverage line.
pub fn joint_tails(
    table: &TypedTable,
    target: Option<&str>,
    excluded: &[usize],
    findings: &[Finding],
) -> (Vec<Finding>, String) {
    let col_of = |name: &str| table.names.iter().position(|n| n == name);
    let usable = |i: usize| !excluded.contains(&i) && is_numeric(&table.cols[i]);
    let numeric: Vec<usize> = (0..table.cols.len()).filter(|&i| usable(i)).collect();
    let mut pairs: Vec<(usize, usize)> = Vec::new();
    if let Some(t) = target.and_then(col_of).filter(|&t| usable(t)) {
        for &x in numeric.iter().filter(|&&i| i != t) {
            pairs.push((t, x));
        }
    } else if numeric.len() <= ALL_PAIRS_UP_TO {
        for (k, &i) in numeric.iter().enumerate() {
            for &j in &numeric[k + 1..] {
                pairs.push((i, j));
            }
        }
    } else {
        for f in findings {
            if f.category != Category::Associations {
                continue;
            }
            let cols: Vec<usize> = f.subject.columns.iter().filter_map(|c| col_of(c)).collect();
            if cols.len() == 2 && cols.iter().all(|&i| usable(i)) {
                let p = (cols[0].min(cols[1]), cols[0].max(cols[1]));
                if !pairs.contains(&p) {
                    pairs.push(p);
                }
            }
        }
    }
    // Name order, so the set checked does not depend on column order.
    for p in pairs.iter_mut() {
        if table.names[p.1] < table.names[p.0] {
            *p = (p.1, p.0);
        }
    }
    pairs.sort_by(|p, q| {
        (&table.names[p.0], &table.names[p.1]).cmp(&(&table.names[q.0], &table.names[q.1]))
    });
    pairs.dedup();
    pairs.truncate(MAX_PAIRS);
    let mut out = Vec::new();
    let mut checked = 0usize;
    for &(ai, bi) in &pairs {
        let (ac, bc) = (&table.cols[ai], &table.cols[bi]);
        let (a, b): (Vec<f64>, Vec<f64>) = (0..table.n)
            .filter_map(|r| Some((ac.numeric_at(r)?, bc.numeric_at(r)?)))
            .filter(|(x, y)| x.is_finite() && y.is_finite())
            .unzip();
        if (a.len() as f64) * LEVELS[0] < MIN_TAIL_ROWS as f64
            || distinct(&a) < MIN_DISTINCT
            || distinct(&b) < MIN_DISTINCT
        {
            continue;
        }
        checked += 1;
        let (rho, all) = corners(&a, &b);
        let hits: Vec<&Corner> = all.iter().filter(|c| stated(c)).collect();
        // The corner that matches the sign of the correlation leads
        // (both high or both low for a positive one), at its most
        // extreme stated level; a pair with only the other corners
        // stated leads with its strongest.
        let concordant = |c: &&Corner| (c.sides.0 == c.sides.1) == (rho >= 0.0);
        let by_level_then_p =
            |x: &&&Corner, y: &&&Corner| x.level.total_cmp(&y.level).then(x.p.total_cmp(&y.p));
        let lead = hits
            .iter()
            .filter(|c| concordant(c))
            .min_by(by_level_then_p)
            .or_else(|| hits.iter().min_by(by_level_then_p));
        let Some(lead) = lead else {
            continue;
        };
        let (an, bn) = (&table.names[ai], &table.names[bi]);
        let n = a.len();
        let both = if lead.sides.0 == lead.sides.1 {
            format!("both are in their {}", tail_name(lead.sides.0, lead.level))
        } else {
            format!(
                "{an} is in its {} and {bn} in its {}",
                tail_name(lead.sides.0, lead.level),
                tail_name(lead.sides.1, lead.level)
            )
        };
        let cond = lead.joint as f64 / lead.tail_b as f64;
        let implied_cond = lead.implied / lead.tail_b as f64;
        // Every other corner once, at its most extreme stated level;
        // the two mixed corners together when both are stated at the
        // same level.
        let mut rest: Vec<&&Corner> = hits.iter().filter(|c| c.sides != lead.sides).collect();
        rest.sort_by(|x, y| x.level.total_cmp(&y.level));
        let mut best: Vec<&Corner> = Vec::new();
        for c in rest {
            if !best.iter().any(|b| b.sides == c.sides) {
                best.push(c);
            }
        }
        let mixed: Vec<&&Corner> = best.iter().filter(|c| c.sides.0 != c.sides.1).collect();
        let mut others: Vec<String> = Vec::new();
        if let Some(c) = best.iter().find(|c| c.sides.0 == c.sides.1) {
            others.push(format!("both in their {}", tail_name(c.sides.0, c.level)));
        }
        if mixed.len() == 2 && mixed[0].level == mixed[1].level {
            others.push(format!(
                "either in its {} while the other is in its {}",
                tail_name(1, mixed[0].level),
                tail_name(-1, mixed[0].level)
            ));
        } else {
            for c in mixed {
                others.push(format!(
                    "{an} in its {} with {bn} in its {}",
                    tail_name(c.sides.0, c.level),
                    tail_name(c.sides.1, c.level)
                ));
            }
        }
        let also = if others.is_empty() {
            String::new()
        } else {
            format!(
                "; the same excess shows with {}",
                others.join(", and with ")
            )
        };
        let claim = format!(
            "{an} and {bn} reach their extremes together far more often than their correlation implies: on {} of {n} rows ({}) {both}, so when {bn} is in that tail {an} is too {} of the time; a normal (Gaussian) dependence at the same rank correlation ({:.2}) implies about {} such rows ({}){also}",
            lead.joint,
            pct(lead.joint as f64 / n as f64),
            pct(cond),
            rho,
            crate::fmt_float(lead.implied),
            pct(implied_cond),
        );
        let corner_json: Vec<serde_json::Value> = all
            .iter()
            .map(|c| {
                json!({
                    "a_side": if c.sides.0 > 0 { "upper" } else { "lower" },
                    "b_side": if c.sides.1 > 0 { "upper" } else { "lower" },
                    "level": c.level,
                    "joint_rows": c.joint,
                    "a_tail_rows": c.tail_a,
                    "b_tail_rows": c.tail_b,
                    "gaussian_rows": c.implied,
                    "ratio": if c.implied > 0.0 { c.joint as f64 / c.implied } else { f64::INFINITY },
                    "serial_inflation": c.inflation,
                    "p_value": c.p,
                    "stated": stated(c),
                })
            })
            .collect();
        let metrics = BTreeMap::from([
            ("normal_score_correlation".to_string(), json!(rho)),
            ("rows".to_string(), json!(n)),
            ("joint_rows".to_string(), json!(lead.joint)),
            ("gaussian_rows".to_string(), json!(lead.implied)),
            ("conditional_share".to_string(), json!(cond)),
            (
                "gaussian_conditional_share".to_string(),
                json!(implied_cond),
            ),
            ("level".to_string(), json!(lead.level)),
            ("corners".to_string(), json!(corner_json)),
        ]);
        let mut finding = Finding::new(
            Pattern::StatisticalAssociation,
            BTreeMap::from([("columns".to_string(), json!([an, bn]))]),
            claim,
            EvidenceBasis::Measured,
            0.7,
            metrics,
            Some(format!(
                "judge the joint risk of {an} and {bn} from their tails, not from their correlation"
            )),
            Method::new(
                "joint_tails",
                "corner_exceedance_vs_gaussian_copula",
                "rows in each corner (both upper, both lower, upper with lower) at the 5% and 1% tail levels against the count implied by a Gaussian copula at the correlation of the columns' normal scores; stated when the corner holds at least 10 rows, at least twice the implied count, and the Poisson probability of at least that many under the implied count is at most 1e-5 (onceover v0.1)",
            ),
        );
        // Its own form, so it is a different statement from the
        // pooled association on the same pair.
        finding.specification.form = Some("joint_extremes".into());
        out.push(finding);
    }
    let detail = format!(
        "{checked} pair(s) checked for extremes that coincide more often than their correlation implies; {} stated",
        out.len()
    );
    (out, detail)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orthant_matches_known_values() {
        // Independence: P(Z1 > 0, Z2 > 0) = 1/4; rho = 0.5: 1/3.
        assert!((upper_orthant(0.0, 0.0, 0.0) - 0.25).abs() < 1e-6);
        assert!((upper_orthant(0.0, 0.0, 0.5) - 1.0 / 3.0).abs() < 1e-6);
        // Independence at the 1% tails: 1e-4.
        let q = inv_normal_cdf(0.99);
        assert!((upper_orthant(q, q, 0.0) - 1e-4).abs() < 1e-7);
    }

    #[test]
    fn poisson_upper_tail() {
        assert!((poisson_upper(1, 2.0) - (1.0 - (-2.0f64).exp())).abs() < 1e-9);
        assert_eq!(poisson_upper(0, 3.0), 1.0);
    }
}
