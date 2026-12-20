//! Within-entity against pooled association on panel data (issue
//! #493).
//!
//! When rows are entity-by-time (stores by week, patients by visit),
//! the pooled association between a predictor and the target mixes
//! two things: how entities with high predictor values differ from
//! entities with low ones, and how the target moves when the
//! predictor moves inside one entity. The two can disagree in sign:
//! expensive stores sell more, and a store that raises its price
//! sells less. A pooled fit then gets the within-entity direction
//! wrong.
//!
//! The candidates for an entity are the two columns of each
//! two-column key the keys pass found (such as `(store_id, week)`),
//! with at least 3 levels and at least 3 rows per level on average.
//! For the designated target and each numeric predictor, the pooled
//! association is Spearman's rho, and the within-entity association
//! is the correlation of the ranks after subtracting each entity
//! level's mean rank from both columns (the fixed-effects form of
//! the same statistic). Its z is Fisher's on `n - k - 2` degrees of
//! freedom for `n` rows in `k` levels.
//!
//! Two outcomes are stated, each only when the pooled rho is at
//! least 0.3 in magnitude:
//!
//! - reversal: the within-entity correlation has the opposite sign,
//!   is at least 0.1 in magnitude, and its z clears a Bonferroni bar
//!   over every predictor-by-entity test at a family alpha of 0.01;
//! - mostly between: the within-entity correlation has the same
//!   sign or none, and the upper end of its 99% interval is below
//!   half the pooled rho, so at least half of the pooled
//!   association is between entity levels.
//!
//! At most 5 statements are kept, strongest pooled rho first.

use std::collections::{BTreeMap, HashMap};

use onceover_core::stats::{midranks, pearson};
use onceover_core::{TypedCol, TypedTable};
use onceover_report::{EvidenceBasis, Finding, Method, Pattern};
use serde_json::json;

/// Smallest pooled rho, in magnitude, worth decomposing.
const MIN_POOLED: f64 = 0.3;
/// Smallest within-entity correlation stated as a reversal.
const MIN_REVERSED: f64 = 0.1;
/// Family alpha of the reversal tests.
const ALPHA: f64 = 0.01;
/// Two-sided 99% normal quantile for the interval.
const Z_99: f64 = 2.575_829_303_548_901;
/// Fewest rows per entity level on average.
const MIN_ROWS_PER_LEVEL: f64 = 3.0;
/// Predictors examined per target.
const MAX_PREDICTORS: usize = 16;
/// Statements kept.
const MAX_FINDINGS: usize = 5;

fn level_of(col: &TypedCol, r: usize) -> Option<String> {
    if col.is_null_at(r) {
        return None;
    }
    Some(col.render_cell(r))
}

fn group_int(v: usize) -> String {
    crate::missingness::group_int(v)
}

struct Entity {
    col: usize,
    level: Vec<Option<usize>>,
    levels: usize,
}

fn entity(table: &TypedTable, c: usize) -> Option<Entity> {
    let col = &table.cols[c];
    if !(col.is_numeric() || matches!(col, TypedCol::StrOwned { .. } | TypedCol::Str { .. })) {
        return None;
    }
    let mut ids: HashMap<String, usize> = HashMap::new();
    let level: Vec<Option<usize>> = (0..table.n)
        .map(|r| {
            level_of(col, r).map(|k| {
                let next = ids.len();
                *ids.entry(k).or_insert(next)
            })
        })
        .collect();
    let levels = ids.len();
    let known = level.iter().flatten().count();
    (levels >= 3 && known as f64 >= MIN_ROWS_PER_LEVEL * levels as f64).then_some(Entity {
        col: c,
        level,
        levels,
    })
}

/// Correlation of `x` and `y` after removing each level's mean.
/// Returns the correlation, the rows used and the levels with rows.
fn within(x: &[f64], y: &[f64], level: &[usize]) -> Option<(f64, usize, usize)> {
    let mut sums: HashMap<usize, (f64, f64, f64)> = HashMap::new();
    for ((&a, &b), &l) in x.iter().zip(y).zip(level) {
        let e = sums.entry(l).or_insert((0.0, 0.0, 0.0));
        e.0 += a;
        e.1 += b;
        e.2 += 1.0;
    }
    let (dx, dy): (Vec<f64>, Vec<f64>) = x
        .iter()
        .zip(y)
        .zip(level)
        .map(|((&a, &b), l)| {
            let (sx, sy, m) = sums[l];
            (a - sx / m, b - sy / m)
        })
        .unzip();
    pearson(&dx, &dy).map(|r| (r, x.len(), sums.len()))
}

/// The scan for one target over the two-column keys found.
pub fn within_entity(
    table: &TypedTable,
    target: &str,
    keys: &[Vec<String>],
    excluded: &[usize],
) -> (Vec<Finding>, String) {
    let n = table.n;
    let Some(ti) = table.names.iter().position(|x| x == target) else {
        return (Vec::new(), "within-entity: no target".into());
    };
    if !table.cols[ti].is_numeric() {
        return (
            Vec::new(),
            "within-entity: the target is not numeric".into(),
        );
    }
    let mut entity_cols: Vec<usize> = Vec::new();
    let mut key_cols: Vec<usize> = Vec::new();
    for key in keys.iter().filter(|k| k.len() == 2) {
        for name in key {
            if let Some(c) = table.names.iter().position(|x| x == name) {
                if !key_cols.contains(&c) {
                    key_cols.push(c);
                }
                if c != ti && !entity_cols.contains(&c) {
                    entity_cols.push(c);
                }
            }
        }
    }
    let entities: Vec<Entity> = entity_cols
        .iter()
        .filter_map(|&c| entity(table, c))
        .collect();
    if entities.is_empty() {
        return (
            Vec::new(),
            "within-entity: no two-column key with a column of at least 3 levels and 3 rows per level".into(),
        );
    }
    // Numeric predictors, strongest pooled rho first.
    let target_vals: Vec<Option<f64>> = (0..n).map(|r| table.cols[ti].numeric_at(r)).collect();
    let mut preds: Vec<(usize, f64)> = (0..table.cols.len())
        .filter(|&c| c != ti && !key_cols.contains(&c) && !excluded.contains(&c))
        .filter(|&c| table.cols[c].is_numeric())
        .filter_map(|c| {
            let (xs, ys): (Vec<f64>, Vec<f64>) = (0..n)
                .filter_map(|r| table.cols[c].numeric_at(r).zip(target_vals[r]))
                .filter(|(a, b)| a.is_finite() && b.is_finite())
                .unzip();
            if xs.len() < 30 {
                return None;
            }
            let rho = pearson(&midranks(&xs), &midranks(&ys))?;
            (rho.abs() >= MIN_POOLED).then_some((c, rho))
        })
        .collect();
    preds.sort_by(|a, b| b.1.abs().total_cmp(&a.1.abs()));
    preds.truncate(MAX_PREDICTORS);
    let family = (preds.len() * entities.len()).max(1) as f64;
    let bar = crate::hotspots::inv_normal_cdf(1.0 - ALPHA / (2.0 * family));
    let mut hits: Vec<(f64, Finding)> = Vec::new();
    let (mut reversed, mut between) = (0usize, 0usize);
    for &(pc, _) in &preds {
        for ent in &entities {
            let rows: Vec<(f64, f64, usize)> = (0..n)
                .filter_map(|r| {
                    let x = table.cols[pc].numeric_at(r)?;
                    let y = target_vals[r]?;
                    let l = ent.level[r]?;
                    (x.is_finite() && y.is_finite()).then_some((x, y, l))
                })
                .collect();
            if rows.len() < 30 {
                continue;
            }
            let xs: Vec<f64> = rows.iter().map(|t| t.0).collect();
            let ys: Vec<f64> = rows.iter().map(|t| t.1).collect();
            let ls: Vec<usize> = rows.iter().map(|t| t.2).collect();
            let (rx, ry) = (midranks(&xs), midranks(&ys));
            let Some(rho) = pearson(&rx, &ry) else {
                continue;
            };
            if rho.abs() < MIN_POOLED {
                continue;
            }
            let Some((w, used, k)) = within(&rx, &ry, &ls) else {
                continue;
            };
            let df = used as f64 - k as f64 - 2.0;
            if df < 10.0 {
                continue;
            }
            let fz = w.clamp(-0.999_999, 0.999_999).atanh();
            let z = fz * df.sqrt();
            let half = Z_99 / df.sqrt();
            let (lo, hi) = ((fz - half).tanh(), (fz + half).tanh());
            let sign = rho.signum();
            let form = if w * sign < 0.0 && w.abs() >= MIN_REVERSED && z.abs() >= bar {
                "reversal"
            } else if (hi * sign).max(lo * sign) < rho.abs() / 2.0 {
                "between"
            } else {
                continue;
            };
            let (xname, yname, ename) = (&table.names[pc], &table.names[ti], &table.names[ent.col]);
            let claim = if form == "reversal" {
                reversed += 1;
                format!(
                    "{xname} and {yname} move in opposite directions within {ename}: pooled over all rows their rank correlation is {rho:+.2}, but within each {ename} it is {w:+.2} (99% interval {lo:+.2} to {hi:+.2}; deviations from each {ename}'s mean rank, {} rows in {} levels). The pooled direction comes from differences between {ename} levels, so a pooled fit of {yname} on {xname} gets the within-{ename} direction wrong",
                    group_int(used),
                    group_int(k),
                )
            } else {
                between += 1;
                format!(
                    "most of the association between {xname} and {yname} is between {ename} levels: pooled over all rows their rank correlation is {rho:+.2}, but within each {ename} it is {w:+.2} (99% interval {lo:+.2} to {hi:+.2}; deviations from each {ename}'s mean rank, {} rows in {} levels)",
                    group_int(used),
                    group_int(k),
                )
            };
            let metrics = BTreeMap::from([
                ("variables".into(), json!([xname, yname])),
                ("entity_column".into(), json!(ename)),
                ("pooled_rho".into(), json!(rho)),
                ("within_r".into(), json!(w)),
                ("within_low".into(), json!(lo)),
                ("within_high".into(), json!(hi)),
                ("within_z".into(), json!(z)),
                ("bar".into(), json!(bar)),
                ("rows".into(), json!(used)),
                ("levels".into(), json!(k)),
                ("outcome".into(), json!(form)),
            ]);
            let score = if form == "reversal" {
                (0.7 + 0.3 * w.abs()).min(0.95)
            } else {
                (0.55 + 0.3 * rho.abs()).min(0.9)
            };
            let mut finding = Finding::new(
                Pattern::ConditionedAssociation,
                BTreeMap::from([
                    ("x".into(), json!(xname)),
                    ("y".into(), json!(yname)),
                    ("columns".into(), json!([xname, yname, ename])),
                ]),
                claim,
                EvidenceBasis::Estimated,
                score,
                metrics,
                Some(format!(
                    "{ename} is one column of a two-column key, so rows repeat each {ename} level; the within correlation compares rows of the same level only, as a fixed-effects fit would. It is descriptive: other columns that vary within {ename} are not held fixed"
                )),
                Method::new(
                    "numeric_dependence",
                    "within_entity_correlation",
                    "Spearman's rho pooled against the correlation of ranks demeaned within each level of a key column; reversal at a Bonferroni bar over predictor-by-entity tests (family alpha 0.01), between-levels when the 99% interval of the within correlation stays below half the pooled rho (onceover v0.1)",
                ),
            );
            finding.specification.form = Some("within_entity".to_string());
            hits.push((
                rho.abs() + if form == "reversal" { 1.0 } else { 0.0 },
                finding,
            ));
        }
    }
    hits.sort_by(|a, b| b.0.total_cmp(&a.0));
    let found = hits.len();
    hits.truncate(MAX_FINDINGS);
    let clause = format!(
        "within-entity: {} predictor(s) with pooled |rho| >= {MIN_POOLED} against {} key column(s) ({}), bar |z| >= {bar:.2}; {reversed} reversal(s), {between} mostly-between, {} reported (cap {MAX_FINDINGS})",
        preds.len(),
        entities.len(),
        entities
            .iter()
            .map(|e| format!("{} with {} levels", table.names[e.col], e.levels))
            .collect::<Vec<_>>()
            .join(", "),
        found.min(MAX_FINDINGS),
    );
    (hits.into_iter().map(|(_, f)| f).collect(), clause)
}
