use serde_json::{json, Value};

use crate::dep::quantile_sorted;
use crate::partition_scagnostics::benchmark::Rng;

pub(super) const FEATURES: usize = 64;

pub(super) fn mean(values: &[f64]) -> f64 {
    values.iter().sum::<f64>() / values.len() as f64
}

pub(super) fn centered(curves: &[Vec<f64>]) -> Vec<Vec<f64>> {
    curves
        .iter()
        .map(|curve| {
            let level = mean(curve);
            curve.iter().map(|v| v - level).collect()
        })
        .collect()
}

/// Fit the width to pooled curves before searching rules. Positive distances
/// handle tied/discrete trajectories.
pub(super) fn embed(
    curves: &[Vec<f64>],
    seed: u64,
    deadline: crate::deadline::Deadline,
) -> Option<(Vec<Vec<f64>>, f64)> {
    let mut rng = Rng(seed);
    let mut distances = Vec::with_capacity(512);
    for _ in 0..512 {
        let a = rng.below(curves.len());
        let b = rng.below(curves.len());
        let distance = curves[a]
            .iter()
            .zip(&curves[b])
            .fold(0.0_f64, |norm, (x, y)| norm.hypot(x - y));
        if distance > 0.0 {
            distances.push(distance);
        }
    }
    if distances.is_empty() {
        return None;
    }
    distances.sort_unstable_by(f64::total_cmp);
    let width = quantile_sorted(&distances, 0.5);
    let frequencies: Vec<_> = (0..FEATURES)
        .map(|_| {
            let phase = std::f64::consts::TAU * rng.uniform();
            let weights = (0..curves[0].len())
                .map(|_| {
                    let u = (1.0 - rng.uniform()).ln();
                    let v = std::f64::consts::TAU * rng.uniform();
                    (-2.0 * u).sqrt() * v.cos()
                })
                .collect::<Vec<_>>();
            (phase, weights)
        })
        .collect();
    let mut features = Vec::with_capacity(curves.len());
    for curve in curves {
        if deadline.exceeded() {
            return None;
        }
        features.push(
            frequencies
                .iter()
                .map(|(phase, weights)| {
                    let dot: f64 = weights
                        .iter()
                        .zip(curve)
                        .map(|(weight, value)| weight * (value / width).clamp(-1e12, 1e12))
                        .sum();
                    (phase + dot).cos()
                })
                .collect(),
        );
    }
    Some((features, width))
}

pub(super) struct Split {
    pub inside: Vec<usize>,
    pub outside: Vec<usize>,
}

impl Split {
    pub fn small_first(&self) -> (&[usize], &[usize]) {
        if self.inside.len() <= self.outside.len() {
            (&self.inside, &self.outside)
        } else {
            (&self.outside, &self.inside)
        }
    }

    pub fn signature(&self) -> (Vec<usize>, Vec<usize>) {
        if self.inside < self.outside {
            (self.inside.clone(), self.outside.clone())
        } else {
            (self.outside.clone(), self.inside.clone())
        }
    }

    pub fn balance(&self) -> f64 {
        let share = self.inside.len() as f64 / (self.inside.len() + self.outside.len()) as f64;
        share * (1.0 - share)
    }

    pub fn supported(&self, floor: usize) -> bool {
        self.inside.len() >= floor && self.outside.len() >= floor
    }
}

pub(super) struct FourierKernel {
    features: Vec<Vec<f64>>,
    total: Box<[f64; FEATURES]>,
    pub width: f64,
}

impl FourierKernel {
    pub fn from_curves(curves: &[Vec<f64>], deadline: crate::deadline::Deadline) -> Option<Self> {
        let (features, width) = embed(curves, 0x8143_83ae_0977, deadline)?;
        let mut total = [0.0; FEATURES];
        for row in &features {
            for (sum, &value) in total.iter_mut().zip(row) {
                *sum += value;
            }
        }
        Some(Self {
            features,
            total: Box::new(total),
            width,
        })
    }

    pub fn score(&self, split: &Split, perm: &[usize]) -> f64 {
        let (a, b) = split.small_first();
        let sum = |members: &[usize]| {
            let mut totals = [0.0; FEATURES];
            for &member in members {
                for (sum, &value) in totals.iter_mut().zip(&self.features[perm[member]]) {
                    *sum += value;
                }
            }
            totals
        };
        let a_sum = sum(a);
        let b_sum = if a.len() + b.len() == perm.len() {
            std::array::from_fn(|i| self.total[i] - a_sum[i])
        } else {
            sum(b)
        };
        a_sum
            .iter()
            .zip(b_sum)
            .map(|(&x, y)| (x / a.len() as f64 - y / b.len() as f64).powi(2))
            .sum::<f64>()
            * (2.0 / FEATURES as f64)
    }
}

pub(super) struct Contrast {
    pub kind: &'static str,
    pub label: String,
    pub values: Vec<f64>,
    pub proportion: bool,
}

impl Contrast {
    pub fn means(&self, split: &Split) -> Option<(f64, f64)> {
        let side = |rows: &[usize]| {
            let sum: f64 = rows.iter().map(|&i| self.values[i]).sum();
            sum / rows.len() as f64
        };
        let a = side(&split.inside);
        let b = side(&split.outside);
        (a.is_finite() && b.is_finite()).then_some((a, b))
    }

    pub fn effect(&self, split: &Split) -> Option<f64> {
        let (a, b) = self.means(split)?;
        let gap = (a - b).abs();
        if gap <= 1e-12 {
            return None;
        }
        let variance = split
            .inside
            .iter()
            .chain(&split.outside)
            .map(|&i| {
                let value = self.values[i];
                (value - (a + b) * 0.5).powi(2)
            })
            .sum::<f64>()
            / (split.inside.len() + split.outside.len()) as f64;
        // Give an appreciable difference in the measured curves more weight
        // than a tiny gap during an otherwise quiet period.
        (variance > 0.0).then(|| gap * (gap / variance).sqrt())
    }

    pub fn display_value(&self, value: f64, scale: f64) -> String {
        if self.proportion {
            format!("{:.1}%", 100.0 * value)
        } else {
            significant(value * scale)
        }
    }
}

/// Four significant digits for claim text; evidence metrics keep full precision.
pub(super) fn significant(value: f64) -> String {
    if !value.is_finite() || value == 0.0 {
        return crate::fmt_float(value);
    }
    let magnitude = value.abs().log10().floor() as i32;
    let decimals = (3 - magnitude).clamp(0, 6) as usize;
    let text = format!("{value:.decimals$}");
    let text = if text.contains('.') {
        text.trim_end_matches('0').trim_end_matches('.')
    } else {
        &text
    };
    if text == "-0" {
        "0".into()
    } else {
        text.into()
    }
}

fn monthly_quarters(labels: &[String], calendar: bool) -> Option<Vec<usize>> {
    if !calendar {
        return None;
    }
    let months = labels
        .iter()
        .map(|label| {
            let year: i32 = label.get(..4)?.parse().ok()?;
            let month: i32 = label.get(5..7)?.parse().ok()?;
            (1..=12).contains(&month).then_some(year * 12 + month - 1)
        })
        .collect::<Option<Vec<_>>>()?;
    if !months.windows(2).all(|pair| pair[1] == pair[0] + 1) {
        return None;
    }
    let quarters: Vec<_> = months
        .iter()
        .enumerate()
        .filter_map(|(i, month)| (i >= 2 && month.rem_euclid(3) == 2).then_some(i))
        .collect();
    (quarters.len() >= 3).then_some(quarters)
}

pub(super) fn explanations(
    curves: &[Vec<f64>],
    labels: &[String],
    axis: &str,
    centered: bool,
) -> Vec<Contrast> {
    let mut result = Vec::new();
    let n = labels.len();
    let window = |start: usize, stop: usize| -> String {
        if start + 1 == stop {
            return format!("value at {axis} {}", labels[start]);
        }
        format!(
            "mean value from {axis} {} to {}",
            labels[start],
            labels[stop - 1]
        )
    };
    let add_window = |result: &mut Vec<Contrast>, start, stop| {
        let label = window(start, stop);
        result.push(Contrast {
            kind: "period_window",
            label: if centered {
                format!("{label} relative to each entity's window mean")
            } else {
                label
            },
            values: curves.iter().map(|c| mean(&c[start..stop])).collect(),
            proportion: false,
        });
    };
    if !centered {
        add_window(&mut result, 0, n);
    }
    for i in 0..n {
        add_window(&mut result, i, i + 1);
    }
    for i in 0..n - 2 {
        add_window(&mut result, i, i + 3);
    }
    for (i, j) in [
        (0, n / 2),
        (n / 2, n),
        (0, n / 3),
        (n / 3, 2 * n / 3),
        (2 * n / 3, n),
    ] {
        add_window(&mut result, i, j);
    }
    result.push(Contrast {
        kind: "end_to_start_change",
        label: "change from the first third to the last third of the window".into(),
        values: curves
            .iter()
            .map(|c| mean(&c[2 * n / 3..]) - mean(&c[..n / 3]))
            .collect(),
        proportion: false,
    });
    result.push(Contrast {
        kind: "successive_variation",
        label: "mean absolute change between consecutive observed periods".into(),
        values: curves
            .iter()
            .map(|c| {
                c.windows(2)
                    .map(|pair| (pair[1] - pair[0]).abs())
                    .sum::<f64>()
                    / (n - 1) as f64
            })
            .collect(),
        proportion: false,
    });
    let change = &result[result.len() - 2].values;
    let mut pooled = change.to_vec();
    pooled.sort_unstable_by(f64::total_cmp);
    let high = quantile_sorted(&pooled, 0.9);
    let low = quantile_sorted(&pooled, 0.1);
    if high > low {
        result.push(Contrast {
            kind: "upper_tail_change",
            label: "share of entities above the pooled 90th percentile for end-to-start change"
                .into(),
            values: change
                .iter()
                .map(|&value| if value > high { 1.0 } else { 0.0 })
                .collect(),
            proportion: true,
        });
    }
    result
}

pub(super) fn persistence_contrast(curves: &[Vec<f64>]) -> Contrast {
    let n = curves[0].len();
    let centers = (0..n)
        .map(|i| curves.iter().map(|c| c[i]).sum::<f64>() / curves.len() as f64)
        .collect::<Vec<_>>();
    Contrast {
        kind: "successive_persistence",
        label: "share of consecutive periods on the same side of their pooled period means".into(),
        values: curves
            .iter()
            .map(|c| {
                let count = (1..n)
                    .filter(|&i| (c[i - 1] > centers[i - 1]) == (c[i] > centers[i]))
                    .count();
                count as f64 / (n - 1) as f64
            })
            .collect(),
        proportion: true,
    }
}

pub(super) fn quarter_end_contrast(
    curves: &[Vec<f64>],
    labels: &[String],
    calendar: bool,
) -> Option<Contrast> {
    let quarters = monthly_quarters(labels, calendar)?;
    Some(Contrast {
        kind: "quarter_end_share",
        label: "share of quarterly value occurring in the final month, averaged across complete quarters".into(),
        values: curves.iter().map(|curve| {
            let fractions = quarters.iter().map(|&i| {
                let quarter = &curve[i - 2..=i];
                let total: f64 = quarter.iter().sum();
                (total > 0.0 && quarter.iter().all(|&v| v >= 0.0)).then(|| curve[i] / total)
            }).collect::<Option<Vec<_>>>();
            fractions.as_deref().map(mean).unwrap_or(f64::NAN)
        }).collect(),
        proportion: true,
    })
}

pub(super) fn display_curves(
    curves: &[Vec<f64>],
    inside: &[usize],
    outside: &[usize],
    scale: f64,
) -> (Vec<usize>, Vec<Value>, Vec<Value>) {
    const MAX_POINTS: usize = 96;
    let n_periods = curves[0].len();
    let count = n_periods.min(MAX_POINTS);
    let points = (0..count)
        .map(|i| i * (n_periods - 1) / (count - 1))
        .collect::<Vec<_>>();
    let summary = |rows: &[usize]| {
        points
            .iter()
            .map(|&i| {
                let mut values = rows.iter().map(|&row| curves[row][i]).collect::<Vec<_>>();
                values.sort_unstable_by(f64::total_cmp);
                json!({
                    "mean": mean(&values) * scale,
                    "p10": quantile_sorted(&values, 0.1) * scale,
                    "median": quantile_sorted(&values, 0.5) * scale,
                    "p90": quantile_sorted(&values, 0.9) * scale,
                })
            })
            .collect::<Vec<_>>()
    };
    let inside = summary(inside);
    let outside = summary(outside);
    (points, inside, outside)
}
