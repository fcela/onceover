//! Bunching: excess mass just below a threshold in a numeric column's
//! interior, paired with missing mass just above it (issue #507). It is
//! the shape a notch leaves (a tax bracket, an eligibility cap, a fee
//! that starts at a round amount): people or processes that would have
//! landed above the threshold report or arrange a value just below it.
//! The mass sits in a range rather than at one value, so the cap-pile
//! and heaping readings, which look at single values, do not see it.
//!
//! The reading is a density shape against a smooth counterfactual, the
//! standard bunching estimator. The column's central range (1st to 99th
//! percentile) is binned on a grid of round widths (1, 2 or 5 times a
//! power of ten, about 80 bins), so every bin edge is a round number.
//! For each candidate edge c and each pair of windows (1 to 3 bins
//! below, 1 to 8 above), a cubic is fitted to the bin counts of the
//! 10 bins on either side of the windows (a local counterfactual: a
//! global polynomial misfits real densities with heaps and long tails
//! and reads its own misfit as bunching). The fit must describe those
//! bins (Pearson chi-square per degree of freedom at most 2.5), and no
//! bin outside the hole may be empty (an empty bin is a gap in the value
//! grid, not a density). The excess is the observed count minus
//! the fit over the bins below c, the missing mass the fit minus the
//! observed count over the bins above. A threshold is reported only when
//! both sides clear their bars at once: excess at least 8 and missing
//! mass at least 5 Poisson standard errors of the fitted counts, excess
//! at least 0.5% of the binned values, and the two masses within a
//! factor of 4 of each other, as a shift of values from above to below
//! would leave them. A smooth density, a heap at one value with no hole
//! beside it, and a dip with no spike beside it all stay quiet.
//! Edges within 5 bins of the binned range's ends are not candidates.

use onceover_report::{EvidenceBasis, Finding, Method, Pattern};
use serde_json::json;
use std::collections::BTreeMap;

const MIN_VALUES: usize = 2000;
const MIN_DISTINCT: usize = 100;
const TARGET_BINS: f64 = 80.0;
const MIN_BINS: usize = 40;
const MAX_BINS: usize = 200;
const EDGE_MARGIN: usize = 5;
const MAX_BELOW: usize = 3;
const MAX_ABOVE: usize = 8;
const DEGREE: usize = 3;
/// Bins on each side of the windows that the local fit uses.
const NEIGHBOURHOOD: usize = 10;
/// The local fit must describe the bins it uses: Pearson chi-square per
/// degree of freedom at most this.
const MAX_FIT_CHI2_DF: f64 = 2.5;
const Z_EXCESS: f64 = 8.0;
const Z_MISSING: f64 = 5.0;
const MIN_EXCESS_SHARE: f64 = 0.005;
const MAX_MASS_RATIO: f64 = 4.0;

/// A round bin width near `raw`: 1, 2 or 5 times a power of ten.
fn nice_width(raw: f64) -> f64 {
    let p = 10f64.powf(raw.log10().floor());
    let m = raw / p;
    let k = if m < 1.5 {
        1.0
    } else if m < 3.5 {
        2.0
    } else if m < 7.5 {
        5.0
    } else {
        10.0
    };
    k * p
}

/// Legendre basis P0..P_DEGREE at x in [-1, 1].
fn legendre(x: f64) -> [f64; DEGREE + 1] {
    let mut p = [0.0f64; DEGREE + 1];
    p[0] = 1.0;
    p[1] = x;
    for k in 1..DEGREE {
        p[k + 1] = ((2 * k + 1) as f64 * x * p[k] - k as f64 * p[k - 1]) / (k + 1) as f64;
    }
    p
}

/// Least-squares polynomial fit of `y` on the basis rows `basis`,
/// using only the rows where `keep` is true; returns the fitted value
/// at every row, or None when the system is singular.
fn fit(basis: &[[f64; DEGREE + 1]], y: &[f64], keep: &[bool]) -> Option<Vec<f64>> {
    const K: usize = DEGREE + 1;
    let mut a = [[0.0f64; K + 1]; K];
    for (row, (&yi, &k)) in basis.iter().zip(y.iter().zip(keep)) {
        if !k {
            continue;
        }
        for i in 0..K {
            for j in 0..K {
                a[i][j] += row[i] * row[j];
            }
            a[i][K] += row[i] * yi;
        }
    }
    // Gaussian elimination with partial pivoting.
    for col in 0..K {
        let piv = (col..K).max_by(|&r, &s| a[r][col].abs().total_cmp(&a[s][col].abs()))?;
        if a[piv][col].abs() < 1e-12 {
            return None;
        }
        a.swap(col, piv);
        let pivot_row = a[col];
        for (r, row) in a.iter_mut().enumerate() {
            if r != col {
                let f = row[col] / pivot_row[col];
                for (cell, p) in row.iter_mut().zip(pivot_row.iter()).skip(col) {
                    *cell -= f * p;
                }
            }
        }
    }
    let coef: Vec<f64> = (0..K).map(|i| a[i][K] / a[i][i]).collect();
    Some(
        basis
            .iter()
            .map(|row| row.iter().zip(&coef).map(|(b, c)| b * c).sum())
            .collect(),
    )
}

struct Best {
    edge: usize,
    below: usize,
    above: usize,
    obs_below: f64,
    cf_below: f64,
    obs_above: f64,
    cf_above: f64,
    z_excess: f64,
    z_missing: f64,
}

/// The bunching reading of one numeric column, if it clears the bars.
pub fn bunching(name: &str, values: &[f64], population_rows: usize) -> Option<Finding> {
    if values.len() < MIN_VALUES {
        return None;
    }
    let mut sorted: Vec<f64> = values.iter().copied().filter(|v| v.is_finite()).collect();
    if sorted.len() < MIN_VALUES {
        return None;
    }
    sorted.sort_by(|a, b| a.total_cmp(b));
    let distinct = 1 + sorted.windows(2).filter(|w| w[0] != w[1]).count();
    if distinct < MIN_DISTINCT {
        return None;
    }
    let q = |p: f64| onceover_core::stats::quantile_sorted(&sorted, p);
    let (lo, hi) = (q(0.01), q(0.99));
    if hi.partial_cmp(&lo) != Some(std::cmp::Ordering::Greater) {
        return None;
    }
    let width = nice_width((hi - lo) / TARGET_BINS);
    let start = (lo / width).floor() * width;
    let bins = ((hi - start) / width).ceil() as usize;
    if !(MIN_BINS..=MAX_BINS).contains(&bins) {
        return None;
    }
    let mut counts = vec![0.0f64; bins];
    for &v in &sorted {
        let b = ((v - start) / width).floor();
        if b >= 0.0 && (b as usize) < bins {
            counts[b as usize] += 1.0;
        }
    }
    let binned: f64 = counts.iter().sum();
    let mut best: Option<Best> = None;
    for edge in EDGE_MARGIN..=(bins - EDGE_MARGIN) {
        for below in 1..=MAX_BELOW {
            for above in 1..=MAX_ABOVE {
                if edge < below + NEIGHBOURHOOD / 2 || edge + above + NEIGHBOURHOOD / 2 > bins {
                    continue;
                }
                let lo_b = edge.saturating_sub(below + NEIGHBOURHOOD);
                let hi_b = (edge + above + NEIGHBOURHOOD).min(bins);
                let region: Vec<usize> = (lo_b..hi_b).collect();
                // A bin with no values inside the region is a gap in
                // the value grid or the support, not a smooth density.
                if region
                    .iter()
                    .any(|&b| counts[b] == 0.0 && (b < edge || b >= edge + above))
                {
                    continue;
                }
                let span = (hi_b - lo_b) as f64;
                let basis: Vec<[f64; DEGREE + 1]> = region
                    .iter()
                    .map(|&b| legendre(2.0 * ((b - lo_b) as f64 + 0.5) / span - 1.0))
                    .collect();
                let y: Vec<f64> = region.iter().map(|&b| counts[b]).collect();
                let keep: Vec<bool> = region
                    .iter()
                    .map(|&b| b + below < edge || b >= edge + above)
                    .collect();
                let used = keep.iter().filter(|k| **k).count();
                if used < 2 * (DEGREE + 1) {
                    continue;
                }
                let Some(cf) = fit(&basis, &y, &keep) else {
                    continue;
                };
                // The counterfactual is credible only where it fits the
                // bins it was fitted to.
                let chi2: f64 = keep
                    .iter()
                    .zip(&y)
                    .zip(&cf)
                    .filter(|((k, _), _)| **k)
                    .map(|((_, o), e)| {
                        let e = e.max(1.0);
                        (o - e) * (o - e) / e
                    })
                    .sum();
                if chi2 / (used - (DEGREE + 1)) as f64 > MAX_FIT_CHI2_DF {
                    continue;
                }
                let at_region = |b: usize| cf[b - lo_b].max(0.0);
                let (mut ob, mut cb, mut oa, mut ca) = (0.0, 0.0, 0.0, 0.0);
                for (b, &count) in counts.iter().enumerate().take(edge).skip(edge - below) {
                    ob += count;
                    cb += at_region(b);
                }
                for (b, &count) in counts.iter().enumerate().take(edge + above).skip(edge) {
                    oa += count;
                    ca += at_region(b);
                }
                if cb <= 0.0 || ca <= 0.0 {
                    continue;
                }
                let excess = ob - cb;
                let missing = ca - oa;
                if excess <= 0.0 || missing <= 0.0 {
                    continue;
                }
                let z_excess = excess / cb.sqrt();
                let z_missing = missing / ca.sqrt();
                let ratio = missing / excess;
                if z_excess < Z_EXCESS
                    || z_missing < Z_MISSING
                    || excess < MIN_EXCESS_SHARE * binned
                    || !(1.0 / MAX_MASS_RATIO..=MAX_MASS_RATIO).contains(&ratio)
                {
                    continue;
                }
                let better = best
                    .as_ref()
                    .is_none_or(|b| z_excess.min(z_missing) > b.z_excess.min(b.z_missing));
                if better {
                    best = Some(Best {
                        edge,
                        below,
                        above,
                        obs_below: ob,
                        cf_below: cb,
                        obs_above: oa,
                        cf_above: ca,
                        z_excess,
                        z_missing,
                    });
                }
            }
        }
    }
    let b = best?;
    let at = |k: usize| start + k as f64 * width;
    let threshold = at(b.edge);
    let fmt = |v: f64| crate::boundaries::fmt_num(v);
    let excess = b.obs_below - b.cf_below;
    let missing = b.cf_above - b.obs_above;
    let claim = format!(
        "column {name} bunches just below {}: {} values in [{}, {}) against about {} a smooth fit of the density implies (+{}), and {} in [{}, {}) against about {} (-{}) — the shape a threshold at {} leaves when values that would sit above it are reported or arranged below it",
        fmt(threshold),
        b.obs_below as usize,
        fmt(at(b.edge - b.below)),
        fmt(threshold),
        b.cf_below.round() as i64,
        excess.round() as i64,
        b.obs_above as usize,
        fmt(threshold),
        fmt(at(b.edge + b.above)),
        b.cf_above.round() as i64,
        missing.round() as i64,
        fmt(threshold),
    );
    let metrics = BTreeMap::from([
        ("boundary".into(), json!("bunching")),
        ("threshold".into(), json!(threshold)),
        ("bin_width".into(), json!(width)),
        ("below_from".into(), json!(at(b.edge - b.below))),
        ("above_to".into(), json!(at(b.edge + b.above))),
        ("observed_below".into(), json!(b.obs_below)),
        ("expected_below".into(), json!(b.cf_below)),
        ("observed_above".into(), json!(b.obs_above)),
        ("expected_above".into(), json!(b.cf_above)),
        ("excess".into(), json!(excess)),
        ("missing".into(), json!(missing)),
        ("z_excess".into(), json!(b.z_excess)),
        ("z_missing".into(), json!(b.z_missing)),
        ("n".into(), json!(sorted.len())),
        ("binned".into(), json!(binned)),
        ("population_rows".into(), json!(population_rows)),
        (
            "method".into(),
            json!("bin counts of the 1st-99th percentile range on round-width bins (about 80), a cubic fitted to the 10 bins either side of a window of 1-3 bins below and 1-8 bins above each candidate edge, used only when it fits those bins (chi-square per df <= 2.5) and none of them is empty; reported when the excess below is >= 8 and the missing mass above >= 5 Poisson standard errors of the fitted counts, the excess >= 0.5% of the binned values, and the two masses within a factor of 4"),
        ),
    ]);
    let score = (0.55 + 0.02 * b.z_excess.min(b.z_missing)).min(0.85);
    Some(Finding::new(
        Pattern::BoundaryMass,
        BTreeMap::from([("column".into(), json!(name))]),
        claim,
        EvidenceBasis::Measured,
        score,
        metrics,
        Some(format!(
            "a density spike below {} next to a hole above it: consistent with a notch or cap at that value (a bracket, an eligibility limit, a fee). Shares and means near {} describe the reporting response, not the underlying quantity; the excess and missing masses estimate how many values moved",
            fmt(threshold),
            fmt(threshold),
        )),
        Method::new(
            "boundary_mass",
            "bunching_scan",
            "binned density against a local cubic counterfactual with excluded windows (onceover v0.1)",
        ),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nice_widths_are_round() {
        assert_eq!(nice_width(1600.0), 2000.0);
        assert_eq!(nice_width(0.031), 0.02);
        assert_eq!(nice_width(7.9), 10.0);
    }
}
