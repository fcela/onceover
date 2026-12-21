//! A change inside every level of a grouping that the pooled table
//! does not show.
//!
//! When the rows that count as each level of a grouping change between
//! two contrast groups (a stage cut on a severity score that moves
//! between two eras), the target can rise inside every level while the
//! pooled target stays flat: rows near the cut move from the better
//! level to the worse one and raise the average of both (the Will
//! Rogers effect, stage migration). A reader who quotes the
//! within-level numbers reports an improvement that did not happen.
//!
//! The check takes each two-level column as the contrast and each
//! categorical column with 2 to 8 levels as the grouping. It is stated
//! when the contrast's difference in the numeric target has the same
//! sign in every level of the grouping, their inverse-variance pooled
//! value is material and clear of zero, the pooled-table difference is
//! at most half of it, and the grouping's level shares differ between
//! the two contrast groups. When the grouping has two levels and one
//! numeric column separates them by a single cut inside each contrast
//! group, the cuts are given: a cut that moves is the usual cause.

use std::collections::BTreeMap;

use onceover_core::{TypedCol, TypedTable};
use onceover_report::{EvidenceBasis, Finding, Method, Pattern};
use serde_json::{json, Value};

const MAX_GROUP_LEVELS: usize = 8;
/// Rows each contrast side needs inside a grouping level.
const MIN_CELL: usize = 10;
/// The levels that count must hold this share of the rows.
const MIN_COVERED: f64 = 0.8;
/// The pooled within-level difference must clear zero by this many
/// standard errors.
const MIN_WITHIN_Z: f64 = 4.0;
/// ... and be at least this many standard deviations of the target.
const MIN_WITHIN_SD: f64 = 0.2;
/// The pooled-table difference is at most this share of the
/// within-level one.
const MAX_POOLED_SHARE: f64 = 0.5;
/// A level's share must move by at least this much between the
/// contrast groups, at a chi-square p of at most 1e-6.
const MIN_SHARE_MOVE: f64 = 0.1;
const MAX_SHARE_P: f64 = 1e-6;
/// A single cut on a numeric column must classify the grouping this
/// well inside each contrast group to be reported.
const MIN_CUT_ACCURACY: f64 = 0.98;
/// The cut must move by this many standard deviations of its column
/// between the groups for the claim to read the change as rows moving
/// across it.
const MIN_CUT_MOVE_SD: f64 = 0.25;
/// Column pairs checked at most.
const MAX_PAIRS: usize = 200;

fn level_at(col: &TypedCol, r: usize) -> Option<String> {
    match col {
        TypedCol::Bool { vals } => vals[r].map(|b| b.to_string()),
        TypedCol::Str { .. } | TypedCol::StrOwned { .. } => col.str_at(r).map(str::to_string),
        TypedCol::I64 { .. } | TypedCol::U64 { .. } => col.numeric_at(r).map(crate::fmt_float),
        _ => None,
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

/// The levels of a column with at most `max` of them, sorted, and each
/// row's level index.
fn levels(col: &TypedCol, n: usize, max: usize) -> Option<(Vec<String>, Vec<Option<usize>>)> {
    let raw: Vec<Option<String>> = (0..n).map(|r| level_at(col, r)).collect();
    let mut names: Vec<String> = raw.iter().flatten().cloned().collect();
    names.sort();
    names.dedup();
    if names.len() < 2 || names.len() > max {
        return None;
    }
    let idx = raw
        .iter()
        .map(|v| v.as_ref().and_then(|s| names.binary_search(s).ok()))
        .collect();
    Some((names, idx))
}

fn mean_var(v: &[f64]) -> (f64, f64) {
    let n = v.len() as f64;
    let m = v.iter().sum::<f64>() / n;
    let var = if v.len() > 1 {
        v.iter().map(|x| (x - m) * (x - m)).sum::<f64>() / (n - 1.0)
    } else {
        0.0
    };
    (m, var)
}

fn chi_sf(x: f64, df: f64) -> f64 {
    crate::dep::gamma_q(df / 2.0, x / 2.0)
}

/// A single cut on `x` that best separates two levels, its accuracy,
/// and which level lies above it.
fn best_cut(x: &[f64], lev: &[usize]) -> Option<(f64, f64, usize)> {
    let n = x.len();
    if n < 2 * MIN_CELL {
        return None;
    }
    let mut idx: Vec<usize> = (0..n).collect();
    idx.sort_by(|&a, &b| x[a].total_cmp(&x[b]));
    let total1 = lev.iter().filter(|&&l| l == 1).count();
    // below[k] = rows of level 1 among the first k.
    let mut ones_below = 0usize;
    let mut best: Option<(f64, f64, usize)> = None;
    for k in 1..n {
        ones_below += usize::from(lev[idx[k - 1]] == 1);
        if x[idx[k]] == x[idx[k - 1]] {
            continue;
        }
        // Level 1 above the cut: correct = zeros below + ones above.
        let zeros_below = k - ones_below;
        let ones_above = total1 - ones_below;
        let acc_up = (zeros_below + ones_above) as f64 / n as f64;
        let acc_down = 1.0 - acc_up;
        let cut = (x[idx[k - 1]] + x[idx[k]]) / 2.0;
        let cand = if acc_up >= acc_down {
            (cut, acc_up, 1)
        } else {
            (cut, acc_down, 0)
        };
        if best.is_none_or(|b| cand.1 > b.1) {
            best = Some(cand);
        }
    }
    best
}

/// A cut rounded to a step of about a hundredth of the column's
/// spread, without a negative zero.
fn nice(v: f64, step: f64) -> f64 {
    if step <= 0.0 || !step.is_finite() {
        return v;
    }
    let r = (v / step).round() * step;
    if r == 0.0 {
        0.0
    } else {
        r
    }
}

/// A share as a whole percent, rounded down so it never overstates.
fn pct_floor(x: f64) -> String {
    format!("{:.0}%", (100.0 * x).floor())
}

fn signed(v: f64) -> String {
    if v >= 0.0 {
        format!("+{}", crate::fmt_float(v))
    } else {
        crate::fmt_float(v)
    }
}

struct Hit {
    a: usize,
    b: usize,
    a_levels: Vec<String>,
    b_levels: Vec<String>,
    pooled: [f64; 2],
    cells: Vec<Option<([f64; 2], [usize; 2])>>,
    shares: [Vec<f64>; 2],
    within: f64,
    within_z: f64,
    cuts: Option<(String, [f64; 2], f64, usize)>,
    /// Rounding step for the cuts.
    cut_step: f64,
    /// Standard deviation of the cut column.
    cut_sd: f64,
}

/// Checks the column pairs and returns one statement for each change
/// that holds inside every level of a grouping while the pooled table
/// barely shows it, with a coverage clause.
pub fn reclassification(
    table: &TypedTable,
    target: &str,
    excluded: &[usize],
) -> (Vec<Finding>, String) {
    let Some(ti) = table.names.iter().position(|n| n == target) else {
        return (Vec::new(), "no numeric target".into());
    };
    if !is_numeric(&table.cols[ti]) {
        return (Vec::new(), "no numeric target".into());
    }
    let y: Vec<Option<f64>> = (0..table.n)
        .map(|r| table.cols[ti].numeric_at(r).filter(|v| v.is_finite()))
        .collect();
    let ys: Vec<f64> = y.iter().flatten().copied().collect();
    if ys.len() < 4 * MIN_CELL {
        return (Vec::new(), "too few target values".into());
    }
    let sd_y = mean_var(&ys).1.sqrt();
    let usable = |i: usize| i != ti && !excluded.contains(&i);
    let cat: Vec<(usize, Vec<String>, Vec<Option<usize>>)> = (0..table.cols.len())
        .filter(|&i| usable(i))
        .filter_map(|i| {
            let (names, idx) = levels(&table.cols[i], table.n, MAX_GROUP_LEVELS)?;
            Some((i, names, idx))
        })
        .collect();
    let mut hits: Vec<Hit> = Vec::new();
    let mut checked = 0usize;
    'pairs: for (a, a_names, a_idx) in cat.iter().filter(|c| c.1.len() == 2) {
        for (b, b_names, b_idx) in &cat {
            if a == b {
                continue;
            }
            if checked >= MAX_PAIRS {
                break 'pairs;
            }
            checked += 1;
            let k = b_names.len();
            let mut cell: Vec<[Vec<f64>; 2]> = (0..k).map(|_| [Vec::new(), Vec::new()]).collect();
            let mut side: [Vec<f64>; 2] = [Vec::new(), Vec::new()];
            for r in 0..table.n {
                let (Some(av), Some(bv), Some(yv)) = (a_idx[r], b_idx[r], y[r]) else {
                    continue;
                };
                cell[bv][av].push(yv);
                side[av].push(yv);
            }
            if side[0].len() < MIN_CELL || side[1].len() < MIN_CELL {
                continue;
            }
            let pooled = [mean_var(&side[0]).0, mean_var(&side[1]).0];
            let total = (side[0].len() + side[1].len()) as f64;
            let (mut sw, mut swd, mut covered) = (0.0, 0.0, 0usize);
            let mut signs = (0usize, 0usize);
            let mut cells = Vec::with_capacity(k);
            for c in &cell {
                if c[0].len() < MIN_CELL || c[1].len() < MIN_CELL {
                    cells.push(None);
                    continue;
                }
                let (m0, v0) = mean_var(&c[0]);
                let (m1, v1) = mean_var(&c[1]);
                let var = v0 / c[0].len() as f64 + v1 / c[1].len() as f64;
                // A level whose difference has no variance to weigh it
                // is not checked, and is not listed as checked.
                if var <= 0.0 {
                    cells.push(None);
                    continue;
                }
                cells.push(Some(([m0, m1], [c[0].len(), c[1].len()])));
                sw += 1.0 / var;
                swd += (m1 - m0) / var;
                covered += c[0].len() + c[1].len();
                if m1 > m0 {
                    signs.0 += 1;
                } else {
                    signs.1 += 1;
                }
            }
            if sw <= 0.0 || (covered as f64) < MIN_COVERED * total || signs.0.min(signs.1) > 0 {
                continue;
            }
            if signs.0 + signs.1 < 2 {
                continue;
            }
            let within = swd / sw;
            let within_z = within * sw.sqrt();
            let d = pooled[1] - pooled[0];
            if within_z.abs() < MIN_WITHIN_Z
                || within.abs() < MIN_WITHIN_SD * sd_y
                || d.abs() > MAX_POOLED_SHARE * within.abs()
            {
                continue;
            }
            // The grouping's level shares in each contrast group.
            let mut counts = [vec![0.0f64; k], vec![0.0f64; k]];
            for r in 0..table.n {
                if let (Some(av), Some(bv)) = (a_idx[r], b_idx[r]) {
                    counts[av][bv] += 1.0;
                }
            }
            let tot = [counts[0].iter().sum::<f64>(), counts[1].iter().sum::<f64>()];
            let shares = [
                counts[0].iter().map(|c| c / tot[0]).collect::<Vec<_>>(),
                counts[1].iter().map(|c| c / tot[1]).collect::<Vec<_>>(),
            ];
            let n = tot[0] + tot[1];
            let mut chi = 0.0;
            for (c0, c1) in counts[0].iter().zip(&counts[1]) {
                let col = c0 + c1;
                for (obs, t) in [(c0, tot[0]), (c1, tot[1])] {
                    let e = t * col / n;
                    if e > 0.0 {
                        chi += (obs - e).powi(2) / e;
                    }
                }
            }
            let moved = (0..k)
                .map(|j| (shares[1][j] - shares[0][j]).abs())
                .fold(0.0, f64::max);
            if moved < MIN_SHARE_MOVE || chi_sf(chi, (k - 1) as f64) > MAX_SHARE_P {
                continue;
            }
            // A numeric column that the grouping cuts at one value
            // inside each contrast group.
            let mut cuts = None;
            if k == 2 {
                for xi in (0..table.cols.len()).filter(|&i| usable(i) && i != *a && i != *b) {
                    if !is_numeric(&table.cols[xi]) {
                        continue;
                    }
                    let mut per = [0.0f64; 2];
                    let mut worst = 1.0f64;
                    let mut upper = [0usize; 2];
                    let mut ok = true;
                    for s in 0..2 {
                        let (xs, ls): (Vec<f64>, Vec<usize>) = (0..table.n)
                            .filter(|&r| a_idx[r] == Some(s))
                            .filter_map(|r| Some((table.cols[xi].numeric_at(r)?, b_idx[r]?)))
                            .filter(|(x, _)| x.is_finite())
                            .unzip();
                        match best_cut(&xs, &ls) {
                            Some((c, acc, up)) => {
                                per[s] = c;
                                worst = worst.min(acc);
                                upper[s] = up;
                            }
                            None => ok = false,
                        }
                    }
                    if ok && upper[0] == upper[1] && worst >= MIN_CUT_ACCURACY {
                        let better = cuts.as_ref().is_none_or(
                            |(_, _, acc, _): &(String, [f64; 2], f64, usize)| worst > *acc,
                        );
                        if better {
                            cuts = Some((table.names[xi].clone(), per, worst, upper[0]));
                        }
                    }
                }
            }
            let cut_sd = cuts
                .as_ref()
                .and_then(|(xn, _, _, _)| {
                    let xi = table.names.iter().position(|n| n == xn)?;
                    let xs: Vec<f64> = (0..table.n)
                        .filter_map(|r| table.cols[xi].numeric_at(r))
                        .filter(|v| v.is_finite())
                        .collect();
                    Some(mean_var(&xs).1.sqrt())
                })
                .unwrap_or(0.0);
            let cut_step = if cut_sd > 0.0 {
                10f64.powf((cut_sd / 100.0).log10().round())
            } else {
                0.0
            };
            hits.push(Hit {
                cut_step,
                cut_sd,
                a: *a,
                b: *b,
                a_levels: a_names.clone(),
                b_levels: b_names.clone(),
                pooled,
                cells,
                shares,
                within,
                within_z,
                cuts,
            });
        }
    }
    let mut out = Vec::new();
    for h in &hits {
        let (an, bn) = (&table.names[h.a], &table.names[h.b]);
        let f = crate::fmt_float;
        let pct = |x: f64| format!("{:.0}%", 100.0 * x);
        let (a0, a1) = (&h.a_levels[0], &h.a_levels[1]);
        let d = h.pooled[1] - h.pooled[0];
        let within_parts: Vec<String> = h
            .cells
            .iter()
            .enumerate()
            .filter_map(|(j, c)| {
                let (m, _) = (*c)?;
                Some(format!(
                    "{} {} ({} to {})",
                    h.b_levels[j],
                    signed(m[1] - m[0]),
                    f(m[0]),
                    f(m[1])
                ))
            })
            .collect();
        // The level whose share moves most, the one that grows on a tie.
        let moved = (0..h.b_levels.len())
            .max_by(|&x, &y| {
                let (dx, dy) = (
                    h.shares[1][x] - h.shares[0][x],
                    h.shares[1][y] - h.shares[0][y],
                );
                let r = |v: f64| (v.abs() * 1e9).round();
                r(dx).total_cmp(&r(dy)).then(dx.total_cmp(&dy))
            })
            .unwrap_or(0);
        let direction = if h.within > 0.0 { "rises" } else { "falls" };
        // "Every level" only when every level was checked; otherwise
        // the claim names the levels it covers.
        let checked = h.cells.iter().filter(|c| c.is_some()).count();
        let scope = if checked == h.b_levels.len() {
            format!("inside every level of {bn}")
        } else {
            format!(
                "inside each of the {checked} levels of {bn} with at least {MIN_CELL} rows on each side ({} levels are not compared)",
                h.b_levels.len() - checked
            )
        };
        let mut claim = format!(
            "{target} barely moves between {an} = {a0} and {an} = {a1} ({} against {}, {}), yet it {direction} {scope}: {}; the levels of {bn} hold different rows in each group ('{}' is {} of the rows at {an} = {a0} and {} at {an} = {a1})",
            f(h.pooled[0]),
            f(h.pooled[1]),
            signed(d),
            within_parts.join(", "),
            h.b_levels[moved],
            pct(h.shares[0][moved]),
            pct(h.shares[1][moved]),
        );
        // The causal reading needs a cut that moves by a material amount
        // (a quarter of the column's standard deviation); it is worded
        // as what the moving cut can explain, at the accuracy measured.
        let moving = h
            .cuts
            .as_ref()
            .filter(|(_, cut, _, _)| (cut[1] - cut[0]).abs() >= MIN_CUT_MOVE_SD * h.cut_sd);
        match moving {
            Some((xn, cut, acc, up)) => claim.push_str(&format!(
                ". {bn} = '{}' matches {xn} above about {} at {an} = {a0} and above about {} at {an} = {a1} (one cut classifies at least {} of the rows in each group), so rows moving between the levels as the cut moves can produce the change inside them with no change in {target}: compare the groups at one cut of {xn}, or adjust for {xn} itself",
                h.b_levels[*up],
                f(nice(cut[0], h.cut_step)),
                f(nice(cut[1], h.cut_step)),
                pct_floor(*acc),
            )),
            None => claim.push_str(&format!(
                ", so the differences inside the levels of {bn} mix the change between the groups with the shift in which rows each level holds"
            )),
        }
        let cells_json: Vec<Value> = h
            .cells
            .iter()
            .enumerate()
            .map(|(j, c)| match c {
                Some((m, n)) => json!({"level": h.b_levels[j], "mean": m, "rows": n, "share": [h.shares[0][j], h.shares[1][j]]}),
                None => json!({"level": h.b_levels[j], "mean": null, "rows": null, "share": [h.shares[0][j], h.shares[1][j]]}),
            })
            .collect();
        let mut columns = vec![target.to_string(), an.clone(), bn.clone()];
        let mut metrics = BTreeMap::from([
            ("target".to_string(), json!(target)),
            ("contrast_column".to_string(), json!(an)),
            ("contrast_levels".to_string(), json!(h.a_levels)),
            ("grouping_column".to_string(), json!(bn)),
            ("pooled_means".to_string(), json!(h.pooled)),
            ("pooled_difference".to_string(), json!(d)),
            ("within_difference".to_string(), json!(h.within)),
            ("within_z".to_string(), json!(h.within_z)),
            ("levels".to_string(), Value::Array(cells_json)),
        ]);
        if let Some((xn, cut, acc, up)) = &h.cuts {
            columns.push(xn.clone());
            metrics.insert(
                "cut".to_string(),
                json!({"column": xn, "cuts": cut, "accuracy": acc, "upper_level": h.b_levels[*up]}),
            );
        }
        let mut finding = Finding::new(
            Pattern::ConditionedAssociation,
            BTreeMap::from([("columns".to_string(), json!(columns))]),
            claim,
            EvidenceBasis::Measured,
            0.85,
            metrics,
            Some(format!(
                "do not read the differences inside the levels of {bn} as a change in {target} between the groups of {an}"
            )),
            Method::new(
                "reclassification",
                "within_level_vs_pooled_difference",
                "for each two-level column and each categorical column with 2 to 8 levels: the target's difference between the two groups inside every level with at least 10 rows on each side (levels covering at least 80% of the rows), pooled with inverse-variance weights; stated when every level's difference has the same sign, the pooled within-level difference is at least 4 standard errors and 0.2 target standard deviations from zero, the pooled-table difference is at most half of it, and a level's share moves by at least 0.10 between the groups (chi-square p at most 1e-6); for a two-level grouping, a numeric column that a single cut separates at 98% accuracy inside each group is reported with its cuts, and the change is read as rows moving across the cut only when the cut moves by at least 0.25 of the column's standard deviation; levels below 10 rows on a side or with no variance in the target are not compared and the claim then names the levels it covers (onceover v0.1)",
            ),
        );
        finding.specification.form = Some("composition".into());
        out.push(finding);
    }
    let detail = format!(
        "{checked} contrast-by-grouping pair(s) checked for a change inside every level that the pooled target does not show; {} stated",
        out.len()
    );
    (out, detail)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn best_cut_finds_a_clean_split() {
        let x: Vec<f64> = (0..100).map(|i| i as f64).collect();
        let l: Vec<usize> = x.iter().map(|&v| usize::from(v >= 60.0)).collect();
        let (c, acc, up) = best_cut(&x, &l).unwrap();
        assert!((c - 59.5).abs() < 1e-9);
        assert_eq!(acc, 1.0);
        assert_eq!(up, 1);
    }
}
