//! Pairs of columns that the data follow beyond an additive model.
//!
//! The distillation reads pairs off Kumo's predictions, for the columns Kumo
//! reacts to most. A product of two columns without main effects can be small
//! there, or missing. This check uses the data alone. An additive model in
//! binned columns, with the pairs known so far, is fitted by backfitting on
//! four fifths of the rows; its errors on the other fifth are the residuals.
//! Every pair is then scored by the squared error that its cell means remove
//! from held-out residuals, beyond what the two columns remove additively.
//! The strongest pair joins the model and the check repeats.

use std::collections::{BTreeMap, HashMap};

const FOLDS: usize = 5;
const BLOCKS: usize = 50;
const MAIN_BINS: usize = 16;
const PAIR_BINS: usize = 6;
const MAX_LEVELS: usize = 12;
/// Standard errors a held-out gain must reach.
const THRESHOLD: f64 = 4.0;

pub(super) enum Values {
    Number(Vec<f64>),
    Label(Vec<String>),
}

#[derive(Clone, Debug)]
pub(super) struct FoundPair {
    pub left: usize,
    pub right: usize,
    /// Held-out squared error removed, as a share of the target's variance.
    pub share: f64,
}

pub(super) struct PairCheck {
    pub found: Vec<FoundPair>,
    /// Held-out R² of the binned model with the known and found pairs.
    pub r2: f64,
}

struct Codes {
    of: Vec<usize>,
    count: usize,
    score: Vec<f64>,
}

fn label_codes(values: &[String]) -> Codes {
    let mut map: BTreeMap<&str, usize> = BTreeMap::new();
    values.iter().for_each(|v| {
        map.insert(v, 0);
    });
    map.values_mut().enumerate().for_each(|(k, v)| *v = k);
    Codes {
        of: values.iter().map(|v| map[v.as_str()]).collect(),
        count: map.len(),
        score: vec![0.0; map.len()],
    }
}

/// Quantile bins, with a value held by a fifth of the rows in its own bin.
fn number_codes(x: &[f64], bins: usize) -> Codes {
    let mut sorted = x.to_vec();
    sorted.sort_by(f64::total_cmp);
    let n = sorted.len();
    let mut distinct = sorted.clone();
    distinct.dedup();
    let uppers = if distinct.len() <= bins {
        distinct
    } else {
        let heavy: Vec<f64> = (0..n)
            .step_by((n / 5).max(1))
            .filter(|&i| {
                let v = sorted[i];
                let size = sorted.partition_point(|s| *s <= v) - sorted.partition_point(|s| *s < v);
                size * 5 >= n
            })
            .map(|i| sorted[i])
            .collect();
        let rest: Vec<f64> = sorted
            .iter()
            .copied()
            .filter(|v| !heavy.contains(v))
            .collect();
        let mut uppers = vec![sorted[n - 1]];
        for &v in &heavy {
            uppers.push(v);
            let below = sorted.partition_point(|s| *s < v);
            if below > 0 {
                uppers.push(sorted[below - 1]);
            }
        }
        if !rest.is_empty() {
            let parts = bins - usize::from(!heavy.is_empty());
            uppers.extend((1..parts).map(|k| rest[(k * rest.len() / parts).max(1) - 1]));
        }
        uppers.sort_by(f64::total_cmp);
        uppers.dedup();
        uppers
    };
    let of: Vec<usize> = x
        .iter()
        .map(|v| uppers.partition_point(|u| u < v))
        .collect();
    let mean = x.iter().sum::<f64>() / n as f64;
    let sd = (x.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / n as f64).sqrt();
    let (mut score, mut size) = (vec![0.0; uppers.len()], vec![0.0f64; uppers.len()]);
    for (v, &c) in x.iter().zip(&of) {
        score[c] += (v - mean) / sd.max(1e-300);
        size[c] += 1.0;
    }
    score
        .iter_mut()
        .zip(&size)
        .for_each(|(s, n)| *s /= n.max(1.0));
    Codes {
        of,
        count: uppers.len(),
        score,
    }
}

/// Cell means shrunk by the variance between them that exceeds noise.
fn shrunk(n: &[f64], s: &[f64], noise: f64, used: f64) -> Vec<f64> {
    let spread: f64 = n
        .iter()
        .zip(s)
        .filter(|(n, _)| **n > 0.0)
        .map(|(n, s)| s * s / n)
        .sum();
    let filled = n.iter().filter(|v| **v > 0.0).count() as f64;
    let between = (spread - (filled - used).max(1.0) * noise).max(0.0) / n.iter().sum::<f64>();
    n.iter()
        .zip(s)
        .map(|(n, s)| {
            if *n > 0.0 && between > 0.0 {
                s / n * between / (between + noise / n)
            } else {
                0.0
            }
        })
        .collect()
}

/// Out-of-fold residuals of an additive model in the given terms.
fn held_out_residuals(y: &[f64], terms: &[(Vec<usize>, usize)], fold: &[usize]) -> Vec<f64> {
    let mut out = vec![0.0; y.len()];
    for f in 0..FOLDS {
        let train: Vec<usize> = (0..y.len()).filter(|&i| fold[i] != f).collect();
        let mean = train.iter().map(|&i| y[i]).sum::<f64>() / train.len() as f64;
        let mut left: Vec<f64> = y.iter().map(|v| v - mean).collect();
        let mut effects: Vec<Vec<f64>> = terms.iter().map(|t| vec![0.0; t.1]).collect();
        for _ in 0..12 {
            for ((code, count), effect) in terms.iter().zip(effects.iter_mut()) {
                let (mut n, mut s) = (vec![0.0; *count], vec![0.0; *count]);
                let mut noise = 0.0;
                for &i in &train {
                    n[code[i]] += 1.0;
                    s[code[i]] += left[i] + effect[code[i]];
                    noise += left[i] * left[i];
                }
                let new = shrunk(&n, &s, noise / train.len() as f64, 1.0);
                for (v, &c) in left.iter_mut().zip(code) {
                    *v += effect[c] - new[c];
                }
                *effect = new;
            }
        }
        for i in (0..y.len()).filter(|&i| fold[i] == f) {
            out[i] = left[i];
        }
    }
    out
}

/// Additive fit of a two-way table by alternating means.
fn additive(n: &[f64], s: &[f64], width: usize) -> Vec<f64> {
    let rows = n.len() / width;
    let (mut a, mut b) = (vec![0.0; rows], vec![0.0; width]);
    for _ in 0..25 {
        for i in 0..rows {
            let size: f64 = n[i * width..(i + 1) * width].iter().sum();
            let sum: f64 = (0..width)
                .map(|j| s[i * width + j] - n[i * width + j] * b[j])
                .sum();
            a[i] = if size > 0.0 { sum / size } else { 0.0 };
        }
        for j in 0..width {
            let size: f64 = (0..rows).map(|i| n[i * width + j]).sum();
            let sum: f64 = (0..rows)
                .map(|i| s[i * width + j] - n[i * width + j] * a[i])
                .sum();
            b[j] = if size > 0.0 { sum / size } else { 0.0 };
        }
    }
    (0..n.len()).map(|c| a[c / width] + b[c % width]).collect()
}

/// Held-out gain per row and its ratio to its standard error, for the better
/// of a product and a free table.
fn pair_gain(r: &[f64], left: &Codes, right: &Codes, block: &[usize], product: bool) -> (f64, f64) {
    let width = right.count;
    let cells = left.count * width;
    let (mut n, mut s) = (vec![0.0; BLOCKS * cells], vec![0.0; BLOCKS * cells]);
    for i in 0..r.len() {
        let at = block[i] * cells + left.of[i] * width + right.of[i];
        n[at] += 1.0;
        s[at] += r[i];
    }
    let noise = r.iter().map(|v| v * v).sum::<f64>() / r.len() as f64;
    let mut falls = [vec![0.0; BLOCKS], vec![0.0; BLOCKS]];
    for f in 0..FOLDS {
        let (mut tn, mut ts) = (vec![0.0; cells], vec![0.0; cells]);
        for b in (0..BLOCKS).filter(|b| b % FOLDS != f) {
            for c in 0..cells {
                tn[c] += n[b * cells + c];
                ts[c] += s[b * cells + c];
            }
        }
        let base = additive(&tn, &ts, width);
        let rest: Vec<f64> = (0..cells).map(|c| ts[c] - tn[c] * base[c]).collect();
        let used = (left.count + width - 1) as f64;
        let table = shrunk(&tn, &rest, noise, used);
        let line = if product {
            let raw: Vec<f64> = (0..cells)
                .map(|c| left.score[c / width] * right.score[c % width])
                .collect();
            let weighted: Vec<f64> = raw.iter().zip(&tn).map(|(v, n)| v * n).collect();
            let inside = additive(&tn, &weighted, width);
            let d: Vec<f64> = raw.iter().zip(&inside).map(|(v, i)| v - i).collect();
            let low: f64 = d.iter().zip(&tn).map(|(d, n)| d * d * n).sum();
            let top: f64 = d.iter().zip(&rest).map(|(d, s)| d * s).sum();
            let slope = if low > 0.0 { top / low } else { 0.0 };
            d.iter().map(|d| slope * d).collect()
        } else {
            vec![0.0; cells]
        };
        for b in (f..BLOCKS).step_by(FOLDS) {
            for (extra, fall) in [&table, &line].into_iter().zip(falls.iter_mut()) {
                fall[b] = (0..cells)
                    .map(|c| {
                        let (n, s) = (n[b * cells + c], s[b * cells + c]);
                        2.0 * (s - n * base[c]) * extra[c] - n * extra[c] * extra[c]
                    })
                    .sum();
            }
        }
    }
    falls
        .iter()
        .map(|fall| {
            let total: f64 = fall.iter().sum();
            let mean = total / BLOCKS as f64;
            let var = fall.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / (BLOCKS as f64 - 1.0);
            let se = (var * BLOCKS as f64).sqrt();
            let gain = total / r.len() as f64;
            if gain > 1e-9 * noise && se > 0.0 {
                (gain, total / se)
            } else {
                (0.0, 0.0)
            }
        })
        .max_by(|a, b| a.0.total_cmp(&b.0))
        .unwrap_or((0.0, 0.0))
}

/// Pairs the data support beyond the additive model and the `known` pairs.
pub(super) fn check_pairs(
    y: &[f64],
    columns: &[Values],
    known: &[(usize, usize)],
    order: &[usize],
    max_new: usize,
) -> PairCheck {
    let rows = y.len();
    let main: Vec<Codes> = columns
        .iter()
        .map(|c| match c {
            Values::Number(x) => number_codes(x, MAIN_BINS),
            Values::Label(x) => label_codes(x),
        })
        .collect();
    let pair: Vec<Codes> = columns
        .iter()
        .map(|c| match c {
            Values::Number(x) => number_codes(x, PAIR_BINS),
            Values::Label(x) => label_codes(x),
        })
        .collect();
    let mut block = vec![0usize; rows];
    for (k, &i) in order.iter().enumerate() {
        block[i] = k % BLOCKS;
    }
    let fold: Vec<usize> = block.iter().map(|b| b % FOLDS).collect();
    let mut terms: Vec<(Vec<usize>, usize)> = main.into_iter().map(|c| (c.of, c.count)).collect();
    let table = |a: usize, b: usize| {
        let width = pair[b].count;
        let code = pair[a]
            .of
            .iter()
            .zip(&pair[b].of)
            .map(|(i, j)| i * width + j)
            .collect();
        (code, pair[a].count * width)
    };
    let small = |j: usize| pair[j].count >= 2 && pair[j].count <= MAX_LEVELS;
    let mut taken: HashMap<(usize, usize), ()> = HashMap::new();
    for &(a, b) in known {
        taken.insert((a.min(b), a.max(b)), ());
        // A pair with a many-level label would be a very large table.
        if small(a) && small(b) {
            terms.push(table(a, b));
        }
    }
    let mean = y.iter().sum::<f64>() / rows as f64;
    let variance = y.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / rows as f64;
    let mut found = Vec::new();
    loop {
        let r = held_out_residuals(y, &terms, &fold);
        let left = r.iter().map(|v| v * v).sum::<f64>() / rows as f64;
        let r2 = 1.0 - left / variance.max(1e-300);
        let mut best: Option<(f64, usize, usize)> = None;
        if found.len() < max_new && rows >= 10 * BLOCKS {
            for a in 0..columns.len() {
                for b in a + 1..columns.len() {
                    if !small(a) || !small(b) || taken.contains_key(&(a, b)) {
                        continue;
                    }
                    let product = matches!(
                        (&columns[a], &columns[b]),
                        (Values::Number(_), Values::Number(_))
                    );
                    let (gain, z) = pair_gain(&r, &pair[a], &pair[b], &block, product);
                    if z >= THRESHOLD && best.is_none_or(|v| gain > v.0) {
                        best = Some((gain, a, b));
                    }
                }
            }
        }
        let Some((gain, a, b)) = best else {
            return PairCheck { found, r2 };
        };
        taken.insert((a, b), ());
        terms.push(table(a, b));
        found.push(FoundPair {
            left: a,
            right: b,
            share: gain / variance.max(1e-300),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::{RngExt, SeedableRng, seq::SliceRandom};
    use rand_chacha::ChaCha8Rng;

    fn normal(rng: &mut ChaCha8Rng) -> f64 {
        (0..12).map(|_| rng.random::<f64>()).sum::<f64>() - 6.0
    }

    fn data(product: f64, table: f64, seed: u64) -> (Vec<f64>, Vec<Values>, Vec<usize>) {
        let mut rng = ChaCha8Rng::seed_from_u64(seed);
        let n = 3000;
        let x: Vec<Vec<f64>> = (0..4)
            .map(|_| (0..n).map(|_| normal(&mut rng)).collect())
            .collect();
        let day: Vec<usize> = (0..n).map(|_| rng.random_range(0..7)).collect();
        let mall: Vec<usize> = (0..n).map(|_| rng.random_range(0..2)).collect();
        let y = (0..n)
            .map(|i| {
                0.2 * x[2][i]
                    + 0.1 * day[i] as f64
                    + product * x[0][i] * x[1][i]
                    + if day[i] >= 5 && mall[i] == 1 {
                        table
                    } else {
                        0.0
                    }
                    + 0.1 * normal(&mut rng)
            })
            .collect();
        let mut columns: Vec<Values> = x.into_iter().map(Values::Number).collect();
        columns.push(Values::Label(day.iter().map(|d| d.to_string()).collect()));
        columns.push(Values::Label(mall.iter().map(|d| d.to_string()).collect()));
        let mut order: Vec<usize> = (0..n).collect();
        order.shuffle(&mut rng);
        (y, columns, order)
    }

    #[test]
    fn finds_a_product_without_main_effects_and_a_label_pair() {
        let (y, columns, order) = data(0.05, 0.16, 1);
        let check = check_pairs(&y, &columns, &[], &order, 5);
        let mut pairs: Vec<_> = check.found.iter().map(|p| (p.left, p.right)).collect();
        pairs.sort_unstable();
        assert_eq!(pairs, vec![(0, 1), (4, 5)]);
        // Known pairs are in the model and are not reported again.
        assert!(
            check_pairs(&y, &columns, &[(1, 0), (4, 5)], &order, 5)
                .found
                .is_empty()
        );
    }

    #[test]
    fn additive_data_give_no_pairs() {
        for seed in 0..10 {
            let (y, columns, order) = data(0.0, 0.0, seed);
            assert!(check_pairs(&y, &columns, &[], &order, 5).found.is_empty());
        }
    }
}
