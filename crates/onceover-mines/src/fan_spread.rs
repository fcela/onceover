//! A relation carried by the spread of one column, not its centre.
//!
//! When half the rows follow y = 4x and half y = -4x, the mean of y
//! does not move with x and every association measure calls the pair
//! weak, though x decides how far from zero y lies and, away from
//! x = 0, y sits in two separate groups. The check here cuts x into
//! ten quantile bins and measures the spread of y in each. The pair
//! is stated when the spread changes by a factor of at least three
//! across the bins and follows x smoothly (it rises with x, falls
//! with x, or grows with the distance from x's median). It also says
//! when y splits into two groups at the ends of x, by Sarle's
//! bimodality coefficient in the outermost bins.

use std::collections::BTreeMap;

use onceover_core::{TypedCol, TypedTable};
use onceover_report::{Category, EvidenceBasis, Finding, Method, Pattern};
use serde_json::json;

const BINS: usize = 10;
/// Rows each bin must hold.
const MIN_BIN_ROWS: usize = 30;
/// The largest bin spread over the smallest.
const MIN_SPREAD_RATIO: f64 = 3.0;
/// The bin spreads must follow x this closely (Spearman over bins).
const MIN_SHAPE_RHO: f64 = 0.8;
/// Sarle's coefficient above which a bin counts as split in two.
const BIMODAL_BC: f64 = 0.6;
/// The pooled linear association must be at most this strong for the
/// statement: a strong association already says the pair is related.
const MAX_POOLED_R: f64 = 0.3;
/// At most this many pairs are checked.
const MAX_PAIRS: usize = 64;

fn is_numeric(col: &TypedCol) -> bool {
    matches!(
        col,
        TypedCol::I64 { .. }
            | TypedCol::U64 { .. }
            | TypedCol::F64 { .. }
            | TypedCol::Decimal { .. }
    )
}

fn sd(v: &[f64]) -> f64 {
    let n = v.len() as f64;
    let m = v.iter().sum::<f64>() / n;
    (v.iter().map(|x| (x - m) * (x - m)).sum::<f64>() / (n - 1.0)).sqrt()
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

fn ranks(v: &[f64]) -> Vec<f64> {
    let mut idx: Vec<usize> = (0..v.len()).collect();
    idx.sort_by(|&a, &b| v[a].total_cmp(&v[b]));
    let mut r = vec![0.0; v.len()];
    for (k, &i) in idx.iter().enumerate() {
        r[i] = k as f64;
    }
    r
}

/// Sarle's bimodality coefficient (sample skewness and excess
/// kurtosis, small-sample form): above about 0.555 a distribution is
/// more bimodal than a uniform one.
fn bimodality(v: &[f64]) -> f64 {
    let n = v.len() as f64;
    let m = v.iter().sum::<f64>() / n;
    let m2 = v.iter().map(|x| (x - m).powi(2)).sum::<f64>() / n;
    if m2 <= 0.0 {
        return 0.0;
    }
    let m3 = v.iter().map(|x| (x - m).powi(3)).sum::<f64>() / n;
    let m4 = v.iter().map(|x| (x - m).powi(4)).sum::<f64>() / n;
    let g1 = m3 / m2.powf(1.5);
    let g2 = m4 / (m2 * m2) - 3.0;
    let skew = g1 * (n * (n - 1.0)).sqrt() / (n - 2.0);
    let kurt = ((n + 1.0) * g2 + 6.0) * (n - 1.0) / ((n - 2.0) * (n - 3.0));
    (skew * skew + 1.0) / (kurt + 3.0 * (n - 1.0).powi(2) / ((n - 2.0) * (n - 3.0)))
}

/// What the check measured for one pair.
struct Fan {
    centres: Vec<f64>,
    spreads: Vec<f64>,
    shape: &'static str,
    rho: f64,
    pooled_r: f64,
    split_ends: bool,
    rows: usize,
}

fn fan(x: &[f64], y: &[f64]) -> Option<Fan> {
    let n = x.len();
    if n < BINS * MIN_BIN_ROWS {
        return None;
    }
    let pooled_r = pearson(x, y);
    if pooled_r.abs() > MAX_POOLED_R {
        return None;
    }
    let mut idx: Vec<usize> = (0..n).collect();
    idx.sort_by(|&a, &b| x[a].total_cmp(&x[b]));
    let mut centres = Vec::with_capacity(BINS);
    let mut spreads = Vec::with_capacity(BINS);
    let mut bins: Vec<Vec<f64>> = Vec::with_capacity(BINS);
    for b in 0..BINS {
        let (lo, hi) = (b * n / BINS, (b + 1) * n / BINS);
        let ys: Vec<f64> = idx[lo..hi].iter().map(|&i| y[i]).collect();
        let xs: Vec<f64> = idx[lo..hi].iter().map(|&i| x[i]).collect();
        centres.push(xs[xs.len() / 2]);
        spreads.push(sd(&ys));
        bins.push(ys);
    }
    let (min, max) = spreads
        .iter()
        .fold((f64::INFINITY, 0.0f64), |(a, b), &s| (a.min(s), b.max(s)));
    if min <= 0.0 || max / min < MIN_SPREAD_RATIO {
        return None;
    }
    let order: Vec<f64> = (0..BINS).map(|b| b as f64).collect();
    let mid = centres[BINS / 2];
    let distance: Vec<f64> = centres.iter().map(|c| (c - mid).abs()).collect();
    let rs = ranks(&spreads);
    let along = pearson(&ranks(&order), &rs);
    let outward = pearson(&ranks(&distance), &rs);
    let (shape, rho) = if outward >= along.abs() {
        ("outward", outward)
    } else if along > 0.0 {
        ("rising", along)
    } else {
        ("falling", along)
    };
    if rho.abs() < MIN_SHAPE_RHO {
        return None;
    }
    let split_ends = bimodality(&bins[0]) > BIMODAL_BC && bimodality(&bins[BINS - 1]) > BIMODAL_BC;
    Some(Fan {
        centres,
        spreads,
        shape,
        rho,
        pooled_r,
        split_ends,
        rows: n,
    })
}

/// Checks the pairs and returns one statement for each whose spread
/// fans out behind a weak pooled association, with a coverage line.
/// With a numeric target, the target is checked against every other
/// numeric column; otherwise (no target, or a target that is not
/// numeric) both directions of each numeric pair that an association
/// statement names. Past [`MAX_PAIRS`], the first pairs in name order
/// are kept and the coverage line says how many were dropped.
pub fn fan_spread(
    table: &TypedTable,
    target: Option<&str>,
    excluded: &[usize],
    findings: &[Finding],
) -> (Vec<Finding>, String) {
    let col_of = |name: &str| table.names.iter().position(|n| n == name);
    let usable = |i: usize| !excluded.contains(&i) && is_numeric(&table.cols[i]);
    let mut pairs: Vec<(usize, usize)> = Vec::new();
    if let Some(t) = target.and_then(col_of).filter(|&t| usable(t)) {
        for x in (0..table.cols.len()).filter(|&i| i != t && usable(i)) {
            pairs.push((t, x));
        }
    } else {
        for f in findings {
            if f.category != Category::Associations {
                continue;
            }
            let cols: Vec<usize> = f.subject.columns.iter().filter_map(|c| col_of(c)).collect();
            if cols.len() == 2 && cols.iter().all(|&i| usable(i)) {
                for p in [(cols[0], cols[1]), (cols[1], cols[0])] {
                    if !pairs.contains(&p) {
                        pairs.push(p);
                    }
                }
            }
        }
    }
    pairs.sort_by(|p, q| {
        (&table.names[p.0], &table.names[p.1]).cmp(&(&table.names[q.0], &table.names[q.1]))
    });
    let candidates = pairs.len();
    pairs.truncate(MAX_PAIRS);
    let mut out = Vec::new();
    for &(yi, xi) in &pairs {
        let (xc, yc) = (&table.cols[xi], &table.cols[yi]);
        let (x, y): (Vec<f64>, Vec<f64>) = (0..table.n)
            .filter_map(|r| Some((xc.numeric_at(r)?, yc.numeric_at(r)?)))
            .filter(|(a, b)| a.is_finite() && b.is_finite())
            .unzip();
        let Some(f) = fan(&x, &y) else { continue };
        let (yn, xn) = (&table.names[yi], &table.names[xi]);
        let lo = (0..BINS)
            .min_by(|&a, &b| f.spreads[a].total_cmp(&f.spreads[b]))
            .unwrap_or(0);
        let hi = (0..BINS)
            .max_by(|&a, &b| f.spreads[a].total_cmp(&f.spreads[b]))
            .unwrap_or(0);
        let how = match f.shape {
            "outward" => format!("grows with the distance of {xn} from its middle"),
            "rising" => format!("grows as {xn} rises"),
            _ => format!("shrinks as {xn} rises"),
        };
        let split = if f.split_ends {
            format!(
                ", and at both ends of {xn} {yn} splits into two separate groups, so the rows look like a mixture of opposite relations"
            )
        } else {
            String::new()
        };
        let claim = format!(
            "the spread of {yn} {how}: its standard deviation is {} where {xn} is near {} and {} where {xn} is near {}{split}; the pooled linear association is only {:.2}, so a weak association here hides how much {xn} tells about {yn}",
            crate::fmt_float(f.spreads[lo]),
            crate::fmt_float(f.centres[lo]),
            crate::fmt_float(f.spreads[hi]),
            crate::fmt_float(f.centres[hi]),
            f.pooled_r,
        );
        let metrics = BTreeMap::from([
            ("bin_centres".to_string(), json!(f.centres)),
            ("bin_sd".to_string(), json!(f.spreads)),
            (
                "spread_ratio".to_string(),
                json!(f.spreads[hi] / f.spreads[lo]),
            ),
            ("shape".to_string(), json!(f.shape)),
            ("shape_rho".to_string(), json!(f.rho)),
            ("pooled_r".to_string(), json!(f.pooled_r)),
            ("bimodal_ends".to_string(), json!(f.split_ends)),
            ("rows".to_string(), json!(f.rows)),
            ("x".to_string(), json!(xn)),
        ]);
        let mut finding = Finding::new(
            Pattern::StatisticalAssociation,
            BTreeMap::from([("columns".to_string(), json!([yn, xn]))]),
            claim,
            EvidenceBasis::Measured,
            0.7,
            metrics,
            Some(format!(
                "model the spread or the mixture of {yn} given {xn}, not only its mean"
            )),
            Method::new(
                "fan_spread",
                "binned_conditional_spread",
                "standard deviation of one column in ten quantile bins of another; stated when the largest bin spread is at least three times the smallest, the bin spreads follow the other column with a Spearman correlation of at least 0.8, and the pooled Pearson correlation is at most 0.3; Sarle's bimodality coefficient above 0.6 in both outermost bins marks a split (onceover v0.1)",
            ),
        );
        // Its own form, so it is a different statement from the
        // pooled association on the same pair.
        finding.specification.form = Some("conditional_spread".into());
        out.push(finding);
    }
    let detail = format!(
        "{} pair(s) checked for a spread that fans out behind a weak association{}; {} stated",
        pairs.len(),
        if candidates > pairs.len() {
            format!(" (the first {} of {candidates} in name order)", pairs.len())
        } else {
            String::new()
        },
        out.len()
    );
    (out, detail)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bimodality_separates_two_groups_from_one() {
        let one: Vec<f64> = (0..200).map(|i| ((i as f64) / 200.0 - 0.5) * 2.0).collect();
        let two: Vec<f64> = (0..200)
            .map(|i| if i % 2 == 0 { -5.0 } else { 5.0 } + (i as f64 % 7.0) * 0.1)
            .collect();
        assert!(bimodality(&two) > BIMODAL_BC);
        assert!(bimodality(&one) < BIMODAL_BC);
    }
}
