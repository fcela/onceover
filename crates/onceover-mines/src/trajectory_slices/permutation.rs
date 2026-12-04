//! One full-panel permutation null shared by the searched rules and curve views.

use serde_json::json;

use crate::deadline::Deadline;
use crate::dep::quantile_sorted;
use crate::partition_scagnostics::benchmark::Rng;

use super::statistics::{self, centered, FourierKernel};
use super::{
    comparison_finding, explanation, membership, rule_pairs, Candidate, Coverage, Draft, Job,
    Limits, Split,
};

pub(super) const MIN_SIDE: usize = 4;
const EXACT_ENTITIES: usize = 64;
const MIN_DRAWS: usize = 255;

struct Kernel {
    values: Vec<Vec<f64>>,
    row_sums: Vec<f64>,
    total: f64,
    width: f64,
}

impl Kernel {
    fn from_curves(curves: &[Vec<f64>], deadline: Deadline) -> Option<Self> {
        let n = curves.len();
        let mut values = vec![vec![0.0; n]; n];
        let mut positive = Vec::with_capacity(n * (n - 1) / 2);
        for i in 0..n {
            if deadline.exceeded() {
                return None;
            }
            for j in 0..i {
                let distance = curves[i]
                    .iter()
                    .zip(&curves[j])
                    .fold(0.0_f64, |norm, (a, b)| norm.hypot(a - b));
                values[i][j] = distance;
                values[j][i] = distance;
                if distance > 0.0 {
                    positive.push(distance);
                }
            }
        }
        if positive.is_empty() {
            return None;
        }
        positive.sort_unstable_by(f64::total_cmp);
        let width = quantile_sorted(&positive, 0.5);
        for row in &mut values {
            for value in row {
                *value = (-0.5 * (*value / width).powi(2)).exp();
            }
        }
        let row_sums: Vec<f64> = values.iter().map(|row| row.iter().sum()).collect();
        let total = row_sums.iter().sum();
        Some(Self {
            values,
            row_sums,
            total,
            width,
        })
    }

    fn score(&self, split: &Split, perm: &[usize]) -> f64 {
        let (a, b) = split.small_first();
        let n = a.len() + b.len();
        let ka = a
            .iter()
            .enumerate()
            .map(|(i, &a_i)| {
                1.0 + 2.0
                    * a[..i]
                        .iter()
                        .map(|&a_j| self.values[perm[a_i]][perm[a_j]])
                        .sum::<f64>()
            })
            .sum::<f64>();
        let (kb, kab) = if n == perm.len() {
            let sum_a: f64 = a.iter().map(|&i| self.row_sums[perm[i]]).sum();
            (self.total - 2.0 * sum_a + ka, sum_a - ka)
        } else {
            let kb = b
                .iter()
                .enumerate()
                .map(|(i, &b_i)| {
                    1.0 + 2.0
                        * b[..i]
                            .iter()
                            .map(|&b_j| self.values[perm[b_i]][perm[b_j]])
                            .sum::<f64>()
                })
                .sum();
            let kab = a
                .iter()
                .map(|&a_i| {
                    b.iter()
                        .map(|&b_i| self.values[perm[a_i]][perm[b_i]])
                        .sum::<f64>()
                })
                .sum();
            (kb, kab)
        };
        let a = a.len() as f64;
        let b = b.len() as f64;
        (ka / (a * a) + kb / (b * b) - 2.0 * kab / (a * b)).max(0.0)
    }
}

enum Scorer {
    Exact(Kernel),
    Fourier(FourierKernel),
}

impl Scorer {
    fn score(&self, split: &Split, perm: &[usize]) -> f64 {
        match self {
            Self::Exact(kernel) => kernel.score(split, perm),
            Self::Fourier(kernel) => kernel.score(split, perm),
        }
    }

    fn width(&self) -> f64 {
        match self {
            Self::Exact(kernel) => kernel.width,
            Self::Fourier(kernel) => kernel.width,
        }
    }

    fn work(&self, split: &Split, n: usize) -> usize {
        let (small, large) = split.small_first();
        let complete = small.len() + large.len() == n;
        match self {
            Self::Exact(_) if complete => small.len() * (small.len() + 2),
            Self::Exact(_) => n * n,
            Self::Fourier(_) if complete => (small.len() + 1) * statistics::FEATURES,
            Self::Fourier(_) => (small.len() + large.len() + 1) * statistics::FEATURES,
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn run(
    job: &Job,
    curves: Vec<Vec<f64>>,
    scale: f64,
    candidates: &[Candidate],
    limits: &Limits,
    coverage: &mut Coverage,
    deadline: Deadline,
    drafts: &mut Vec<Draft>,
) {
    if candidates.is_empty() {
        return;
    }
    let n = curves.len();
    let exact = n <= EXACT_ENTITIES;
    let width_cost = if exact { n } else { statistics::FEATURES };
    if !coverage.spend(2 * n * width_cost * job.grid.keys.len(), limits, deadline) {
        return;
    }
    let persistence = statistics::persistence_contrast(&curves);
    let quarter_end =
        statistics::quarter_end_contrast(&curves, &job.grid.labels, job.grid.calendar);
    let centered = centered(&curves);
    let views: Vec<_> = [("aligned", curves), ("entity_centered", centered)]
        .into_iter()
        .filter_map(|(name, curves)| {
            let scorer = if exact {
                Scorer::Exact(Kernel::from_curves(&curves, deadline)?)
            } else {
                Scorer::Fourier(FourierKernel::from_curves(&curves, deadline)?)
            };
            Some((name, curves, scorer))
        })
        .collect();
    if views.is_empty() {
        coverage.capped |= deadline.exceeded();
        return;
    }

    let mut rules = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    let mut per_draw = n;
    for (a, b) in rule_pairs(candidates) {
        if coverage.work + n + per_draw * (MIN_DRAWS + 1) > limits.work {
            coverage.capped = true;
            break;
        }
        if !coverage.spend(n, limits, deadline) {
            break;
        }
        coverage.rules += 1;
        let (known, inside) = a.intersect(b);
        let split = membership(&inside, &known, 0..n);
        if !split.supported(MIN_SIDE) || !seen.insert(split.signature()) {
            continue;
        }
        let trial_work = views
            .iter()
            .map(|(_, _, scorer)| scorer.work(&split, n))
            .sum::<usize>();
        if (per_draw + trial_work) * (MIN_DRAWS + 1) > limits.work - coverage.work {
            coverage.capped = true;
            continue;
        }
        per_draw += trial_work;
        rules.push((a.rule_with(b), split));
    }
    if rules.is_empty() || deadline.exceeded() {
        coverage.capped |= deadline.exceeded();
        return;
    }
    let draw_limit = if exact {
        limits.draws * 4 + 3
    } else {
        limits.draws
    };
    let affordable = ((limits.work - coverage.work) / per_draw).saturating_sub(1);
    let draws = draw_limit.min(affordable);
    coverage.capped |= draws < draw_limit;
    if draws < MIN_DRAWS || !coverage.spend((draws + 1) * per_draw, limits, deadline) {
        return;
    }

    let family = rules.len() * views.len();
    let mut perm: Vec<_> = (0..n).collect();
    let mut observed = Vec::with_capacity(family);
    for (rule, (_, split)) in rules.iter().enumerate() {
        let balance = split.balance();
        for (view, (_, _, scorer)) in views.iter().enumerate() {
            let mmd = scorer.score(split, &perm);
            observed.push((rule, view, balance, mmd));
        }
    }
    let mut exceed = vec![1_usize; family];
    let mut null = Vec::with_capacity(draws);
    let mut rng = Rng(0x794e_53f9_c0ab_1433);
    for i in 0..draws {
        if i % 16 == 0 && deadline.exceeded() {
            coverage.capped = true;
            return;
        }
        rng.shuffle(&mut perm);
        let max = observed
            .iter()
            .map(|&(r, v, balance, _)| balance * views[v].2.score(&rules[r].1, &perm))
            .fold(0.0, f64::max);
        null.push(max);
        for (&(_, _, balance, score), hits) in observed.iter().zip(&mut exceed) {
            *hits += usize::from(max >= score * balance - 1e-14);
        }
    }
    coverage.families += 1;
    coverage.comparisons += family;
    coverage.jobs.push(format!(
        "{} tested {family} rule × view comparisons with {draws} permutations",
        job.table.names[job.measure]
    ));

    let null_histogram = histogram(&null);
    let explanations = views
        .iter()
        .map(|(name, curves, _)| {
            statistics::explanations(
                curves,
                &job.grid.labels,
                &job.table.names[job.axis],
                *name == "entity_centered",
            )
        })
        .collect::<Vec<_>>();
    let mut best = vec![None; rules.len()];
    for (&(rule, view, _, mmd), hits) in observed.iter().zip(exceed) {
        let p = hits as f64 / (draws + 1) as f64;
        if p <= 0.05 && best[rule].is_none_or(|(_, _, prev)| mmd > prev) {
            best[rule] = Some((view, p, mmd));
        }
    }
    for ((rule, split), winner) in rules.iter().zip(best) {
        let Some((view, joint_p, mmd)) = winner else {
            continue;
        };
        let (name, curves, scorer) = &views[view];
        let (points, inside_curve, outside_curve) =
            statistics::display_curves(curves, &split.inside, &split.outside, scale);
        let result = json!({
            "inside_entities": split.inside.len(),
            "outside_entities": split.outside.len(),
            "mmd_squared": mmd,
            "search_score": split.balance() * mmd,
            "max_null_histogram": null_histogram,
            "permutations": draws,
            "p_search_adjusted": joint_p,
            "curve_periods": points.iter().map(|&i| &job.grid.labels[i]).collect::<Vec<_>>(),
            "inside_curve": inside_curve,
            "outside_curve": outside_curve,
        });
        let contrast = explanation(
            explanations[view]
                .iter()
                .chain(std::iter::once(&persistence))
                .chain(quarter_end.iter()),
            split,
        );
        let mut finding = comparison_finding(
            job,
            rule,
            split,
            name,
            scorer.width(),
            scale,
            mmd,
            result,
            exact,
            family,
        );
        if let Some(display) =
            contrast.and_then(|contrast| contrast.means(split).map(|means| (contrast, means)))
        {
            super::add_descriptive_contrast(&mut finding, scale, rule, split, job, display);
        }
        drafts.push(Draft { finding, joint_p });
    }
}

fn histogram(values: &[f64]) -> serde_json::Value {
    const BINS: usize = 24;
    let maximum = values.iter().copied().fold(0.0, f64::max);
    if maximum == 0.0 {
        return json!([{ "start": 0.0, "end": 0.0, "count": values.len() }]);
    }
    let width = maximum / BINS as f64;
    let mut count = [0_usize; BINS];
    for &value in values {
        let bin = ((value / width) as usize).min(BINS - 1);
        count[bin] += 1;
    }
    json!((0..BINS)
        .map(|i| json!({
            "start": i as f64 * width, "end": (i + 1) as f64 * width, "count": count[i],
        }))
        .collect::<Vec<_>>())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kernel_score_matches_signed_quadratic_form() {
        let curves = (0..7)
            .map(|i| vec![i as f64, (i * i) as f64])
            .collect::<Vec<_>>();
        let kernel = Kernel::from_curves(&curves, Deadline::none()).unwrap();
        let permutation = [4, 5, 1, 3, 0, 6, 2];

        for outside in [vec![1, 3, 4, 5, 6], vec![1, 3, 5, 6]] {
            let split = Split {
                inside: vec![0, 2],
                outside,
            };
            let mut weight = [0.0; 7];
            for &i in &split.inside {
                weight[permutation[i]] = 1.0 / split.inside.len() as f64;
            }
            for &i in &split.outside {
                weight[permutation[i]] = -1.0 / split.outside.len() as f64;
            }
            let reference = (0..7)
                .flat_map(|i| (0..7).map(move |j| (i, j)))
                .map(|(i, j)| weight[i] * weight[j] * kernel.values[i][j])
                .sum::<f64>();
            assert!((kernel.score(&split, &permutation) - reference).abs() < 1e-13);
        }
    }

    #[test]
    fn claim_numbers_use_four_significant_digits() {
        use statistics::significant;
        assert_eq!(significant(1935.530534), "1936");
        assert_eq!(significant(557.903718), "557.9");
        assert_eq!(significant(-255.647277), "-255.6");
        assert_eq!(significant(0.0123456), "0.01235");
        assert_eq!(significant(12.0), "12");
        assert_eq!(significant(0.0), "0");
        assert_eq!(significant(125_000.4), "125000");
    }
}
