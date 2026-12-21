//! Spells observed in progress: the time already spent and the time
//! still to come.
//!
//! When spells (an unemployment episode, a hospital stay, a job) are
//! sampled because they are under way on a given date, each row holds
//! the time elapsed so far and the time remaining. The sampling date
//! falls at a uniform point inside each spell, so the two columns have
//! the same distribution and the elapsed share of their sum is spread
//! evenly over 0 to 1. Long spells are more likely to be under way on
//! any date, so they are over-represented: the mean of the sum
//! overstates the typical spell, and weighting each row by the inverse
//! of its sum recovers the mean of spells as they start.
//!
//! The check looks for pairs of non-negative columns with matching
//! distributions (two-sample Kolmogorov-Smirnov) and an elapsed share
//! that is uniform (one-sample Kolmogorov-Smirnov) and unrelated to
//! the sum. Two independent
//! exponential columns share that signature exactly, so when both
//! columns look exponential a name must say which it is.

use std::collections::BTreeMap;

use onceover_core::{TypedCol, TypedTable};
use onceover_report::{EvidenceBasis, Finding, Method, Pattern};
use serde_json::json;

/// Rows with both values present and non-negative.
const MIN_ROWS: usize = 200;
/// Distinct values each column needs.
const MIN_DISTINCT: usize = 50;
/// Largest two-sample KS distance between the columns, and the
/// smallest p-value.
const MAX_MARGIN_D: f64 = 0.05;
const MIN_MARGIN_P: f64 = 0.01;
/// The same for the elapsed share against the uniform distribution.
const MAX_SHARE_D: f64 = 0.04;
const MIN_SHARE_P: f64 = 0.01;
/// Largest rank correlation between the share's distance from one
/// half and the sum (or 3/√n where that is larger).
const MAX_SHARE_DEPENDENCE: f64 = 0.1;
/// KS distance to an exponential with the same mean under which a
/// column counts as exponential-looking.
const MAX_EXP_D: f64 = 0.03;
/// Name parts that say a column is the time spent or the time to come.
const NAME_HINTS: [&str; 7] = [
    "elapsed",
    "residual",
    "remaining",
    "since",
    "until",
    "left",
    "so_far",
];
/// The sum must vary: a coefficient of variation of at least this
/// (a fixed total split in two is a different thing).
const MIN_TOTAL_CV: f64 = 0.2;
/// Pairs checked at most.
const MAX_PAIRS: usize = 200;

fn is_numeric(col: &TypedCol) -> bool {
    matches!(
        col,
        TypedCol::I64 { .. }
            | TypedCol::U64 { .. }
            | TypedCol::F64 { .. }
            | TypedCol::Decimal { .. }
    )
}

/// The Kolmogorov distribution's upper tail, Q(λ) = 2 Σ (-1)^(k-1)
/// exp(-2 k² λ²).
fn kolmogorov_q(lambda: f64) -> f64 {
    if lambda < 0.2 {
        return 1.0;
    }
    let mut s = 0.0;
    for k in 1..=100 {
        let kf = k as f64;
        let term = (-2.0 * kf * kf * lambda * lambda).exp();
        s += if k % 2 == 1 { term } else { -term };
        if term < 1e-12 {
            break;
        }
    }
    (2.0 * s).clamp(0.0, 1.0)
}

/// Two-sample KS distance and its asymptotic p-value (Stephens'
/// small-sample correction).
fn ks_two(a: &[f64], b: &[f64]) -> (f64, f64) {
    let mut a = a.to_vec();
    let mut b = b.to_vec();
    a.sort_by(|x, y| x.total_cmp(y));
    b.sort_by(|x, y| x.total_cmp(y));
    let (na, nb) = (a.len(), b.len());
    let (mut i, mut j, mut d) = (0usize, 0usize, 0.0f64);
    while i < na && j < nb {
        let v = a[i].min(b[j]);
        while i < na && a[i] <= v {
            i += 1;
        }
        while j < nb && b[j] <= v {
            j += 1;
        }
        d = d.max((i as f64 / na as f64 - j as f64 / nb as f64).abs());
    }
    let ne = (na * nb) as f64 / (na + nb) as f64;
    let lambda = (ne.sqrt() + 0.12 + 0.11 / ne.sqrt()) * d;
    (d, kolmogorov_q(lambda))
}

/// One-sample KS distance against the uniform distribution on [0, 1].
fn ks_uniform(u: &[f64]) -> (f64, f64) {
    let mut u = u.to_vec();
    u.sort_by(|x, y| x.total_cmp(y));
    let n = u.len() as f64;
    let mut d = 0.0f64;
    for (k, &v) in u.iter().enumerate() {
        let lo = k as f64 / n;
        let hi = (k + 1) as f64 / n;
        d = d.max((v - lo).abs()).max((hi - v).abs());
    }
    let lambda = (n.sqrt() + 0.12 + 0.11 / n.sqrt()) * d;
    (d, kolmogorov_q(lambda))
}

fn ranks(v: &[f64]) -> Vec<f64> {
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

/// Whether a non-negative column looks exponential: KS distance to the
/// exponential distribution with its own mean.
fn exponential_like(v: &[f64]) -> bool {
    let n = v.len() as f64;
    let m = v.iter().sum::<f64>() / n;
    if m <= 0.0 {
        return false;
    }
    let mut s = v.to_vec();
    s.sort_by(|a, b| a.total_cmp(b));
    let mut d = 0.0f64;
    for (k, &x) in s.iter().enumerate() {
        let f = 1.0 - (-x / m).exp();
        d = d
            .max((f - k as f64 / n).abs())
            .max(((k + 1) as f64 / n - f).abs());
    }
    d <= MAX_EXP_D
}

fn names_suggest(a: &str, b: &str) -> bool {
    let hit = |s: &str| {
        let l = s.to_lowercase();
        NAME_HINTS.iter().any(|h| l.contains(h))
    };
    hit(a) || hit(b)
}

/// Name parts that mark the time already spent, and the time to come.
const SPENT_HINTS: [&str; 4] = ["elapsed", "since", "so_far", "spent"];
const TO_COME_HINTS: [&str; 5] = ["residual", "remaining", "until", "left", "to_go"];

/// Which column is the time spent, when the names say so and agree:
/// `Some(true)` for the first, `Some(false)` for the second. The data
/// cannot tell: the two parts have the same distribution by design.
fn spent_first(a: &str, b: &str) -> Option<bool> {
    let has = |s: &str, hints: &[&str]| {
        let l = s.to_lowercase();
        hints.iter().any(|h| l.contains(h))
    };
    let a_spent = has(a, &SPENT_HINTS) && !has(a, &TO_COME_HINTS);
    let b_spent = has(b, &SPENT_HINTS) && !has(b, &TO_COME_HINTS);
    let a_come = has(a, &TO_COME_HINTS) && !has(a, &SPENT_HINTS);
    let b_come = has(b, &TO_COME_HINTS) && !has(b, &SPENT_HINTS);
    if (a_spent || b_come) && !(b_spent || a_come) {
        Some(true)
    } else if (b_spent || a_come) && !(a_spent || b_come) {
        Some(false)
    } else {
        None
    }
}

fn median(v: &[f64]) -> f64 {
    let mut s = v.to_vec();
    s.sort_by(|a, b| a.total_cmp(b));
    let n = s.len();
    if n % 2 == 1 {
        s[n / 2]
    } else {
        (s[n / 2 - 1] + s[n / 2]) / 2.0
    }
}

fn distinct(v: &[f64]) -> usize {
    let mut s = v.to_vec();
    s.sort_by(|a, b| a.total_cmp(b));
    s.dedup();
    s.len()
}

/// Checks the pairs of non-negative columns and returns one statement
/// for each that has the signature of spells observed in progress,
/// with a coverage clause.
pub fn prevalent_spells(table: &TypedTable, excluded: &[usize]) -> (Vec<Finding>, String) {
    let cols: Vec<usize> = (0..table.cols.len())
        .filter(|&i| !excluded.contains(&i) && is_numeric(&table.cols[i]))
        .filter(|&i| {
            let v: Vec<f64> = (0..table.n)
                .filter_map(|r| table.cols[i].numeric_at(r))
                .collect();
            !v.is_empty()
                && v.iter().filter(|x| **x >= 0.0).count() as f64 >= 0.99 * v.len() as f64
                && distinct(&v) >= MIN_DISTINCT
        })
        .collect();
    let mut out = Vec::new();
    let mut checked = 0usize;
    'outer: for (k, &ai) in cols.iter().enumerate() {
        for &bi in &cols[k + 1..] {
            if checked >= MAX_PAIRS {
                break 'outer;
            }
            checked += 1;
            let (a, b): (Vec<f64>, Vec<f64>) = (0..table.n)
                .filter_map(|r| {
                    Some((table.cols[ai].numeric_at(r)?, table.cols[bi].numeric_at(r)?))
                })
                .filter(|(x, y)| x.is_finite() && y.is_finite() && *x >= 0.0 && *y >= 0.0)
                .unzip();
            if a.len() < MIN_ROWS {
                continue;
            }
            let (dm, pm) = ks_two(&a, &b);
            if dm > MAX_MARGIN_D || pm < MIN_MARGIN_P {
                continue;
            }
            let n = a.len() as f64;
            // Two independent columns with exponential distributions
            // have exactly this signature (the share of their sum is
            // uniform and unrelated to the sum), and so do spells of
            // gamma-distributed length caught under way: the data cannot
            // tell them apart. With exponential-looking columns that are
            // uncorrelated, the pair is stated only when a name says
            // which it is.
            let r = pearson(&a, &b);
            if exponential_like(&a)
                && exponential_like(&b)
                && r.abs() <= 4.0 / n.sqrt()
                && !names_suggest(&table.names[ai], &table.names[bi])
            {
                continue;
            }
            let total: Vec<f64> = a.iter().zip(&b).map(|(x, y)| x + y).collect();
            let tm = total.iter().sum::<f64>() / n;
            let tsd = (total.iter().map(|v| (v - tm) * (v - tm)).sum::<f64>() / (n - 1.0)).sqrt();
            if tm <= 0.0 || tsd / tm < MIN_TOTAL_CV {
                continue;
            }
            let share: Vec<f64> = a
                .iter()
                .zip(&total)
                .filter(|(_, t)| **t > 0.0)
                .map(|(x, t)| x / t)
                .collect();
            let (du, pu) = ks_uniform(&share);
            if du > MAX_SHARE_D || pu < MIN_SHARE_P {
                continue;
            }
            // Under the in-progress design the share is independent of
            // the spell's length. Two independent columns with a
            // matching skewed shape (lognormal with a log-scale spread
            // near 1.2) also give a near-uniform share, but there a
            // large sum comes from one large part, so the share's
            // distance from one half grows with the sum.
            let pos: Vec<(f64, f64)> = a
                .iter()
                .zip(&total)
                .filter(|(_, t)| **t > 0.0)
                .map(|(x, t)| ((x / t - 0.5).abs(), *t))
                .collect();
            let (ext, tot): (Vec<f64>, Vec<f64>) = pos.into_iter().unzip();
            let dependence = pearson(&ranks(&ext), &ranks(&tot));
            if dependence.abs() > MAX_SHARE_DEPENDENCE.max(3.0 / n.sqrt()) {
                continue;
            }
            let positive: Vec<f64> = total.iter().copied().filter(|t| *t > 0.0).collect();
            let harmonic = positive.len() as f64 / positive.iter().map(|t| 1.0 / t).sum::<f64>();
            let (an, bn) = (&table.names[ai], &table.names[bi]);
            let f = crate::fmt_float;
            // Roles come from the names; with no names to go by the
            // claim does not say which column is which.
            let roles = match spent_first(an, bn) {
                Some(true) => format!("{an} looks like the time already spent and {bn} the time still to come"),
                Some(false) => format!("{bn} looks like the time already spent and {an} the time still to come"),
                None => format!("{an} and {bn} look like the time already spent and the time still to come (the data cannot say which is which)"),
            };
            let claim = format!(
                "{roles} in spells observed while under way: their distributions match (medians {} and {}), and {an}'s share of their sum is spread evenly from 0 to 1, whatever the sum. Spells caught under way over-represent long ones, so the mean of the sum ({}) overstates the typical spell; weighting each row by 1/({an} + {bn}) gives {}, the mean of spells as they start",
                f(median(&a)),
                f(median(&b)),
                f(tm),
                f(harmonic),
            );
            let metrics = BTreeMap::from([
                ("rows".to_string(), json!(a.len())),
                ("median_a".to_string(), json!(median(&a))),
                ("median_b".to_string(), json!(median(&b))),
                ("margin_ks_d".to_string(), json!(dm)),
                ("margin_ks_p".to_string(), json!(pm)),
                ("share_uniform_ks_d".to_string(), json!(du)),
                ("share_uniform_ks_p".to_string(), json!(pu)),
                (
                    "spearman".to_string(),
                    json!(pearson(&ranks(&a), &ranks(&b))),
                ),
                ("pearson".to_string(), json!(r)),
                ("share_length_dependence".to_string(), json!(dependence)),
                ("mean_total".to_string(), json!(tm)),
                ("length_weighted_mean_total".to_string(), json!(harmonic)),
            ]);
            let mut finding = Finding::new(
                Pattern::StatisticalAssociation,
                BTreeMap::from([("columns".to_string(), json!([an, bn]))]),
                claim,
                EvidenceBasis::Measured,
                0.8,
                metrics,
                Some(format!(
                    "treat the rows as spells sampled while under way: weight by 1/({an} + {bn}) before summarizing spell lengths"
                )),
                Method::new(
                    "prevalent_spells",
                    "equal_margins_uniform_share",
                    "pairs of non-negative numeric columns with at least 50 distinct values and 200 complete rows: stated when a two-sample Kolmogorov-Smirnov test finds the two distributions alike (D at most 0.05, p at least 0.01), the first column's share of the sum is uniform on [0, 1] by a one-sample test (D at most 0.04, p at least 0.01), the rank correlation between the share's distance from one half and the sum is at most 0.1 (or 3/sqrt(n)), the sum's coefficient of variation is at least 0.2, and, when both columns are within KS distance 0.03 of an exponential with their mean and their Pearson correlation is within 4/sqrt(n) of zero (independent exponential columns have the same signature), a column name says elapsed, residual, remaining, since, until, left or so_far; the length-weighted mean is the harmonic mean of the sum (onceover v0.1)",
                ),
            );
            finding.specification.form = Some("in_progress_spells".into());
            out.push(finding);
        }
    }
    let detail = format!(
        "{checked} non-negative column pair(s) checked for spells observed while under way; {} stated",
        out.len()
    );
    (out, detail)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ks_tests_behave() {
        let u: Vec<f64> = (0..1000).map(|i| (i as f64 + 0.5) / 1000.0).collect();
        let (d, p) = ks_uniform(&u);
        assert!(d < 0.002 && p > 0.99);
        let sq: Vec<f64> = u.iter().map(|v| v * v).collect();
        let (d2, p2) = ks_uniform(&sq);
        assert!(d2 > 0.2 && p2 < 1e-6);
        let (d3, _) = ks_two(&u, &u);
        assert_eq!(d3, 0.0);
    }
}
