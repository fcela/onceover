//! Power-law upper tails.
//!
//! The outlier scan treats its largest values as candidates for
//! contamination: an isolated cluster far beyond the bulk is reported
//! for checking at the source. A loss column drawn from a Pareto law
//! with tail index 1.8 has such a cluster in every sample: its largest
//! values are expected draws, and trimming them removes exactly the
//! observations that set a reserve. The Hill estimator measures the
//! tail index from the top order statistics; when it is small and
//! stable over the top 1% to 5% of values, and the outlier scan's
//! cluster is not improbable under the fitted tail, the cluster is
//! restated as the tail.

/// The shares of the positive values the Hill estimate is read over.
const TAIL_SHARES: [f64; 3] = [0.01, 0.025, 0.05];
/// The smallest number of order statistics an estimate uses.
const MIN_TAIL_POINTS: usize = 20;
/// Positive values needed for a fit.
const MIN_POSITIVE: usize = 500;
/// The estimates over the three shares must agree within this ratio.
const MAX_ALPHA_RATIO: f64 = 1.3;
/// A tail counts as heavy at or below this index.
pub const HEAVY_ALPHA: f64 = 2.5;

/// A Hill fit of a column's upper tail.
#[derive(Clone, Debug)]
pub struct TailFit {
    /// The estimate over the middle share (2.5%).
    pub alpha: f64,
    /// The estimates over 1%, 2.5% and 5% of the positive values.
    pub alphas: [f64; 3],
    pub points: [usize; 3],
    /// The order statistic the middle estimate is anchored on.
    pub threshold: f64,
}

impl TailFit {
    /// Whether the tail is heavy and the estimate is stable.
    pub fn heavy(&self) -> bool {
        let lo = self.alphas.iter().copied().fold(f64::INFINITY, f64::min);
        let hi = self.alphas.iter().copied().fold(0.0, f64::max);
        self.alpha <= HEAVY_ALPHA && lo > 0.0 && hi / lo <= MAX_ALPHA_RATIO
    }

    /// Values at or above `v` the fitted tail expects in the sample.
    pub fn expected_at_least(&self, v: f64) -> f64 {
        if v <= self.threshold {
            return self.points[1] as f64;
        }
        self.points[1] as f64 * (v / self.threshold).powf(-self.alpha)
    }
}

impl TailFit {
    /// The tail in words for a claim: the index, its range over the
    /// three shares, and what it means for the variance.
    pub fn describe(&self) -> String {
        let lo = self.alphas.iter().copied().fold(f64::INFINITY, f64::min);
        let hi = self.alphas.iter().copied().fold(0.0, f64::max);
        let variance = if self.alpha < 2.0 {
            "; a power law with an index below 2 has no finite variance, so the sample standard deviation and normal-theory limits are unstable"
        } else if lo < 2.0 {
            "; a power law with an index this close to 2 may have no finite variance, so the sample standard deviation and normal-theory limits are unstable"
        } else {
            ""
        };
        format!(
            "the Hill tail index is {:.2} over the top 2.5% of positive values ({lo:.2} to {hi:.2} over the top 1% to 5%){variance}",
            self.alpha
        )
    }
}

/// The Hill fit of the positive values' upper tail; `None` with too
/// few positive values.
pub fn upper_tail(values: &[f64]) -> Option<TailFit> {
    let mut pos: Vec<f64> = values
        .iter()
        .copied()
        .filter(|v| v.is_finite() && *v > 0.0)
        .collect();
    if pos.len() < MIN_POSITIVE {
        return None;
    }
    pos.sort_by(|a, b| b.total_cmp(a));
    let n = pos.len();
    let mut alphas = [0.0; 3];
    let mut points = [0usize; 3];
    for (j, share) in TAIL_SHARES.iter().enumerate() {
        let k = ((share * n as f64).round() as usize).max(MIN_TAIL_POINTS);
        if k + 1 >= n {
            return None;
        }
        let anchor = pos[k].ln();
        let h = pos[..k].iter().map(|v| v.ln() - anchor).sum::<f64>() / k as f64;
        if h <= 0.0 {
            return None;
        }
        alphas[j] = 1.0 / h;
        points[j] = k;
    }
    Some(TailFit {
        alpha: alphas[1],
        alphas,
        points,
        threshold: pos[points[1]],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pareto(n: usize, alpha: f64) -> Vec<f64> {
        // Deterministic quantiles of a Pareto law with floor 1.
        (0..n)
            .map(|i| {
                let u = (i as f64 + 0.5) / n as f64;
                (1.0 - u).powf(-1.0 / alpha)
            })
            .collect()
    }

    #[test]
    fn pareto_tail_index_is_recovered() {
        let fit = upper_tail(&pareto(20_000, 1.8)).expect("fit");
        assert!((fit.alpha - 1.8).abs() < 0.15, "{fit:?}");
        assert!(fit.heavy());
    }

    #[test]
    fn uniform_values_are_not_heavy() {
        let v: Vec<f64> = (1..5000).map(|i| i as f64).collect();
        assert!(!upper_tail(&v).expect("fit").heavy());
    }
}
