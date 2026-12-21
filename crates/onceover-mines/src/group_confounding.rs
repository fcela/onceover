//! A declared group contrast mixed with another grouping.
//!
//! When the declared group is spread unevenly over another categorical
//! column (most treated samples in batch 2, most controls in batch 1)
//! and that column shifts the measures too, the group contrast repeats
//! the other column's effect: every measure batch moves shows up as a
//! difference between treated and control. The check here looks for
//! such a column among the categorical columns with 2 to 8 levels,
//! recomputes each contrasted measure's difference within its levels
//! (an inverse-variance weighted mean of the within-level
//! differences), and says which measures still differ once it is held
//! fixed and which do not. The contrast statements on those measures
//! are qualified in place as unadjusted, with the within-level
//! difference.

use std::collections::BTreeMap;

use onceover_core::{TypedCol, TypedTable};
use onceover_report::{Category, EvidenceBasis, Finding, GroupContrast, Method, Pattern};
use serde_json::{json, Value};

/// Levels a stratifying column may have.
const MIN_LEVELS: usize = 2;
const MAX_LEVELS: usize = 8;
/// Cramér's V between the group and the stratifier for the group to
/// count as unevenly spread; above the upper bound the stratifier is a
/// second encoding of the group and holding it fixed leaves nothing.
const MIN_V: f64 = 0.2;
const MAX_V: f64 = 0.95;
/// Chi-square tail probability of the group-by-stratifier table.
const MAX_CHI_P: f64 = 1e-3;
/// Rows each side needs within a level for that level to count.
const MIN_CELL: usize = 3;
/// The levels that count must hold this share of the measure's rows.
const MIN_COVERED: f64 = 0.5;
/// Within-level z at which a difference still holds, and below which
/// it is gone.
const HOLDS_Z: f64 = 3.0;
const GONE_Z: f64 = 2.0;
/// Names listed in the claim before "and N more".
const LIST_MAX: usize = 8;

fn membership(table: &TypedTable, gi: usize, value: Option<&Value>) -> Vec<Option<bool>> {
    let col = &table.cols[gi];
    match (col, value) {
        (TypedCol::Bool { vals }, v) => {
            let want = v.and_then(Value::as_bool).unwrap_or(true);
            vals.iter().map(|x| x.map(|b| b == want)).collect()
        }
        (
            TypedCol::I64 { .. }
            | TypedCol::U64 { .. }
            | TypedCol::F64 { .. }
            | TypedCol::Decimal { .. },
            Some(Value::Number(x)),
        ) => {
            let x = x.as_f64().unwrap_or(f64::NAN);
            (0..table.n)
                .map(|r| col.numeric_at(r).map(|v| v == x))
                .collect()
        }
        (TypedCol::Str { .. } | TypedCol::StrOwned { .. }, Some(Value::String(s))) => (0..table.n)
            .map(|r| col.str_at(r).map(|v| v == s.as_str()))
            .collect(),
        _ => vec![None; table.n],
    }
}

/// The level of a row in a categorical column, as text.
fn level_at(col: &TypedCol, r: usize) -> Option<String> {
    match col {
        TypedCol::Bool { vals } => vals[r].map(|b| b.to_string()),
        TypedCol::Str { .. } | TypedCol::StrOwned { .. } => col.str_at(r).map(str::to_string),
        TypedCol::I64 { .. } | TypedCol::U64 { .. } => col.numeric_at(r).map(crate::fmt_float),
        // A float-coded grouping (batch 1.0 / 2.0): the shortest text
        // that round-trips, so two values never share a level.
        TypedCol::F64 { .. } | TypedCol::Decimal { .. } => col.numeric_at(r).map(|v| v.to_string()),
        _ => None,
    }
}

/// Whether a column has at most `max` distinct values, stopping at the
/// first value past the cap, so a continuous column is rejected
/// without building a level for every row.
fn few_values(col: &TypedCol, n: usize, max: usize) -> bool {
    match col {
        TypedCol::I64 { .. }
        | TypedCol::U64 { .. }
        | TypedCol::F64 { .. }
        | TypedCol::Decimal { .. } => {
            let mut seen: Vec<u64> = Vec::with_capacity(max + 1);
            for r in 0..n {
                if let Some(v) = col.numeric_at(r) {
                    let bits = v.to_bits();
                    if !seen.contains(&bits) {
                        seen.push(bits);
                        if seen.len() > max {
                            return false;
                        }
                    }
                }
            }
            true
        }
        TypedCol::Str { .. } | TypedCol::StrOwned { .. } => {
            let mut seen: Vec<&str> = Vec::with_capacity(max + 1);
            for r in 0..n {
                if let Some(v) = col.str_at(r) {
                    if !seen.contains(&v) {
                        seen.push(v);
                        if seen.len() > max {
                            return false;
                        }
                    }
                }
            }
            true
        }
        TypedCol::Bool { .. } => true,
        _ => false,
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

/// Upper tail of a chi-square variable with `df` degrees of freedom.
fn chi_sf(x: f64, df: f64) -> f64 {
    crate::dep::gamma_q(df / 2.0, x / 2.0)
}

/// Cramér's V and its chi-square tail probability for the group
/// against a stratifier's levels.
fn cramers_v(group: &[Option<bool>], levels: &[Option<usize>], k: usize) -> (f64, f64) {
    let mut t = vec![[0.0f64; 2]; k];
    for (g, l) in group.iter().zip(levels) {
        if let (Some(g), Some(l)) = (g, l) {
            t[*l][usize::from(*g)] += 1.0;
        }
    }
    let n: f64 = t.iter().map(|r| r[0] + r[1]).sum();
    let cols = [
        t.iter().map(|r| r[0]).sum::<f64>(),
        t.iter().map(|r| r[1]).sum::<f64>(),
    ];
    let mut chi = 0.0;
    let mut used = 0;
    for row in &t {
        let rs = row[0] + row[1];
        if rs <= 0.0 {
            continue;
        }
        used += 1;
        for j in 0..2 {
            let e = rs * cols[j] / n;
            if e > 0.0 {
                chi += (row[j] - e).powi(2) / e;
            }
        }
    }
    if n <= 0.0 || used < 2 || cols[0] <= 0.0 || cols[1] <= 0.0 {
        return (0.0, 1.0);
    }
    let v = (chi / n).sqrt();
    (v, chi_sf(chi, (used - 1) as f64))
}

struct Adjusted {
    raw: f64,
    adjusted: f64,
    se: f64,
    /// Chi-square tail probability that the stratifier shifts the
    /// measure once the group difference is removed.
    shift_p: f64,
}

fn mean_var(v: &[f64]) -> (f64, f64) {
    let n = v.len() as f64;
    let m = v.iter().sum::<f64>() / n;
    let var = v.iter().map(|x| (x - m) * (x - m)).sum::<f64>() / (n - 1.0);
    (m, var)
}

/// The group-minus-rest difference of a measure, raw and pooled over
/// the stratifier's levels with inverse-variance weights.
fn adjusted_difference(
    x: &TypedCol,
    group: &[Option<bool>],
    levels: &[Option<usize>],
    k: usize,
) -> Option<Adjusted> {
    let mut cells: Vec<[Vec<f64>; 2]> = (0..k).map(|_| [Vec::new(), Vec::new()]).collect();
    let mut all: [Vec<f64>; 2] = [Vec::new(), Vec::new()];
    for r in 0..group.len() {
        let (Some(g), Some(l), Some(v)) = (group[r], levels[r], x.numeric_at(r)) else {
            continue;
        };
        if !v.is_finite() {
            continue;
        }
        cells[l][usize::from(g)].push(v);
        all[usize::from(g)].push(v);
    }
    if all[0].len() < 2 || all[1].len() < 2 {
        return None;
    }
    let raw = mean_var(&all[1]).0 - mean_var(&all[0]).0;
    let total = (all[0].len() + all[1].len()) as f64;
    let (mut sw, mut swd, mut covered) = (0.0, 0.0, 0usize);
    for c in &cells {
        if c[0].len() < MIN_CELL || c[1].len() < MIN_CELL {
            continue;
        }
        let (m1, v1) = mean_var(&c[1]);
        let (m0, v0) = mean_var(&c[0]);
        let var = v1 / c[1].len() as f64 + v0 / c[0].len() as f64;
        if var <= 0.0 {
            continue;
        }
        sw += 1.0 / var;
        swd += (m1 - m0) / var;
        covered += c[0].len() + c[1].len();
    }
    if sw <= 0.0 || (covered as f64) < MIN_COVERED * total {
        return None;
    }
    // Does the stratifier shift the measure? Remove each side's mean,
    // then compare the levels' means of what is left (between-level
    // sum of squares over the within-level mean square, chi-square on
    // k - 1 degrees of freedom).
    let side_mean = [mean_var(&all[0]).0, mean_var(&all[1]).0];
    let mut by_level: Vec<Vec<f64>> = vec![Vec::new(); k];
    for (l, c) in cells.iter().enumerate() {
        for side in 0..2 {
            by_level[l].extend(c[side].iter().map(|v| v - side_mean[side]));
        }
    }
    let used: Vec<&Vec<f64>> = by_level.iter().filter(|v| v.len() >= 2).collect();
    let grand = used.iter().flat_map(|v| v.iter()).sum::<f64>()
        / used.iter().map(|v| v.len()).sum::<usize>() as f64;
    let (mut ssb, mut ssw, mut nw) = (0.0, 0.0, 0usize);
    for v in &used {
        let (m, var) = mean_var(v);
        ssb += v.len() as f64 * (m - grand).powi(2);
        ssw += var * (v.len() - 1) as f64;
        nw += v.len() - 1;
    }
    let shift_p = if used.len() >= 2 && ssw > 0.0 && nw > 0 {
        chi_sf(ssb / (ssw / nw as f64), (used.len() - 1) as f64)
    } else {
        1.0
    };
    Some(Adjusted {
        raw,
        adjusted: swd / sw,
        se: 1.0 / sw.sqrt(),
        shift_p,
    })
}

#[derive(Clone, Copy, PartialEq)]
enum Verdict {
    Holds,
    /// Compatible with zero once the stratifier is held fixed.
    Gone,
    /// Same sign and clear of zero, but smaller than half its raw size
    /// (whether or not the stratifier shifts the measure), or neither
    /// clear of zero nor compatible with it on a measure the
    /// stratifier shifts.
    Weakened,
    /// Clear of zero inside the levels with the opposite sign.
    Reverses,
    /// The difference is no longer clear of zero, but the stratifier
    /// does not shift the measure, so the fading is not laid to it.
    NotAttributable,
}

/// The stratifier must shift a measure at this probability for a
/// difference that is no longer clear of zero to be laid to it.
const MAX_SHIFT_P: f64 = 1e-3;

fn verdict(a: &Adjusted) -> Verdict {
    let z = a.adjusted / a.se;
    let same_sign = a.adjusted.signum() == a.raw.signum();
    // A difference clear of zero is read from z alone: it holds,
    // reverses or has shrunk, whatever the column does to the
    // measure. The shift test only decides whether a difference
    // that is no longer clear is laid to the column.
    if z.abs() >= HOLDS_Z {
        if !same_sign {
            Verdict::Reverses
        } else if a.adjusted.abs() >= 0.5 * a.raw.abs() {
            Verdict::Holds
        } else {
            Verdict::Weakened
        }
    } else if a.shift_p > MAX_SHIFT_P {
        Verdict::NotAttributable
    } else if z.abs() < GONE_Z {
        Verdict::Gone
    } else {
        Verdict::Weakened
    }
}

/// One measure's raw and within-level difference and its verdict.
type MeasureRow = (String, Adjusted, Verdict);
/// A stratifier: its name, Cramér's V with the group, its levels and
/// the measures checked against it.
type Candidate = (String, f64, Vec<String>, Vec<MeasureRow>);

fn list(names: &[String]) -> String {
    if names.len() <= LIST_MAX {
        names.join(", ")
    } else {
        format!(
            "{} and {} more",
            names[..LIST_MAX].join(", "),
            names.len() - LIST_MAX
        )
    }
}

/// Measures a contrast statement names, with the statement's index.
fn contrasted_measures(
    findings: &[Finding],
    gcol: &str,
    glevel: &str,
) -> BTreeMap<String, Vec<usize>> {
    let mut out: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (i, f) in findings.iter().enumerate() {
        let Some(ev) = f.evidence.first() else {
            continue;
        };
        let m = &ev.metrics;
        if ev.method.detector == "group_contrast" {
            if m.get("group_column").and_then(Value::as_str) != Some(gcol)
                || m.get("kind").and_then(Value::as_str) != Some("numeric")
            {
                continue;
            }
            if let Some(c) = m.get("column").and_then(Value::as_str) {
                out.entry(c.to_string()).or_default().push(i);
            }
        } else if m.get("form").and_then(Value::as_str) == Some("across_measures")
            && m.get("grouping_column").and_then(Value::as_str) == Some(gcol)
            && m.get("level").and_then(Value::as_str) == Some(glevel)
        {
            for row in m
                .get("measures")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                if let Some(c) = row.get("measure").and_then(Value::as_str) {
                    out.entry(c.to_string()).or_default().push(i);
                }
            }
        }
    }
    out
}

/// Checks the declared contrast for a grouping it is mixed with,
/// qualifies the contrast statements in `findings` in place, and
/// returns the new statement (if any) with a coverage line.
pub fn group_confounding(
    table: &TypedTable,
    spec: &GroupContrast,
    target: Option<&str>,
    excluded: &[usize],
    findings: &mut [Finding],
) -> (Vec<Finding>, String) {
    let Some(gi) = table.names.iter().position(|n| n == &spec.column) else {
        return (Vec::new(), "contrast column not found".into());
    };
    let group = membership(table, gi, spec.value.as_ref());
    // The level label the level-contrast pass uses for the group.
    let glevel = match spec.value.as_ref() {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(x)) => crate::fmt_float(x.as_f64().unwrap_or(f64::NAN)),
        Some(Value::Bool(b)) => b.to_string(),
        _ => "true".into(),
    };
    let gname = &spec.column;
    let measures = contrasted_measures(findings, gname, &glevel);
    let numeric_measures: Vec<(String, usize)> = measures
        .keys()
        .filter_map(|m| {
            let i = table.names.iter().position(|n| n == m)?;
            // A numeric column with a handful of values is a grouping
            // candidate, not a measure to adjust.
            let distinct = {
                let mut v: Vec<f64> = (0..table.n)
                    .filter_map(|r| table.cols[i].numeric_at(r))
                    .collect();
                v.sort_by(|a, b| a.total_cmp(b));
                v.dedup();
                v.len()
            };
            (is_numeric(&table.cols[i]) && distinct > MAX_LEVELS).then(|| (m.clone(), i))
        })
        .collect();
    if numeric_measures.is_empty() {
        return (
            Vec::new(),
            "no numeric contrast statements to check for a mixed grouping".into(),
        );
    }
    // Stratifier candidates.
    let mut best: Option<Candidate> = None;
    let mut checked = 0usize;
    for si in 0..table.cols.len() {
        if si == gi
            || excluded.contains(&si)
            || target == Some(table.names[si].as_str())
            || numeric_measures.iter().any(|(_, i)| *i == si)
        {
            continue;
        }
        let col = &table.cols[si];
        if !few_values(col, table.n, MAX_LEVELS) {
            continue;
        }
        let raw: Vec<Option<String>> = (0..table.n).map(|r| level_at(col, r)).collect();
        let mut names: Vec<String> = raw.iter().flatten().cloned().collect();
        names.sort();
        names.dedup();
        if names.len() < MIN_LEVELS || names.len() > MAX_LEVELS {
            continue;
        }
        let levels: Vec<Option<usize>> = raw
            .iter()
            .map(|v| v.as_ref().and_then(|s| names.iter().position(|n| n == s)))
            .collect();
        let (v, p) = cramers_v(&group, &levels, names.len());
        if !(MIN_V..=MAX_V).contains(&v) || p > MAX_CHI_P {
            continue;
        }
        checked += 1;
        let mut rows = Vec::new();
        for (m, mi) in &numeric_measures {
            if let Some(a) = adjusted_difference(&table.cols[*mi], &group, &levels, names.len()) {
                let vd = verdict(&a);
                rows.push((m.clone(), a, vd));
            }
        }
        let gone = rows.iter().filter(|r| r.2 == Verdict::Gone).count();
        if gone == 0 {
            continue;
        }
        let better = best
            .as_ref()
            .is_none_or(|b| gone > b.3.iter().filter(|r| r.2 == Verdict::Gone).count());
        if better {
            best = Some((table.names[si].clone(), v, names, rows));
        }
    }
    let Some((sname, v, levels, rows)) = best else {
        return (
            Vec::new(),
            format!("{checked} grouping column(s) unevenly spread over the contrast checked; none carries a contrasted measure"),
        );
    };
    // Shares of the group in each stratifier level, for the claim.
    let si = table.names.iter().position(|n| n == &sname).unwrap_or(0);
    let mut share = Vec::new();
    for lv in &levels {
        let (mut ing, mut tot) = (0usize, 0usize);
        for (r, g) in group.iter().enumerate() {
            if let Some(g) = g {
                if level_at(&table.cols[si], r).as_deref() == Some(lv.as_str()) {
                    tot += 1;
                    ing += usize::from(*g);
                }
            }
        }
        if tot > 0 {
            share.push((lv.clone(), ing as f64 / tot as f64, tot));
        }
    }
    share.sort_by(|a, b| a.1.total_cmp(&b.1));
    let pct = |x: f64| format!("{:.0}%", 100.0 * x);
    let spread = if share.len() >= 2 {
        let (lo, hi) = (&share[0], &share[share.len() - 1]);
        format!(
            "the group is {} of the rows where {sname} = '{}' and {} where {sname} = '{}'",
            pct(lo.1),
            lo.0,
            pct(hi.1),
            hi.0
        )
    } else {
        String::new()
    };
    let names_of = |v: Verdict| -> Vec<String> {
        rows.iter()
            .filter(|r| r.2 == v)
            .map(|r| r.0.clone())
            .collect()
    };
    let holds = names_of(Verdict::Holds);
    let gone = names_of(Verdict::Gone);
    let weak = names_of(Verdict::Weakened);
    let reversed = names_of(Verdict::Reverses);
    let unmoved = names_of(Verdict::NotAttributable);
    let gtext = format!("{gname} = '{glevel}'");
    let verb = |k: usize, one: &str, many: &str| {
        if k == 1 {
            one.to_string()
        } else {
            many.to_string()
        }
    };
    // Every measure checked is in exactly one of these clauses.
    let mut parts: Vec<String> = Vec::new();
    if !holds.is_empty() {
        parts.push(format!(
            "{} {} at least half of {} difference ({})",
            holds.len(),
            verb(holds.len(), "keeps", "keep"),
            verb(holds.len(), "its", "their"),
            list(&holds)
        ));
    }
    if !weak.is_empty() {
        parts.push(format!(
            "{} still {} but by less than half as much, or not clearly ({})",
            weak.len(),
            verb(weak.len(), "differs", "differ"),
            list(&weak)
        ));
    }
    if !reversed.is_empty() {
        parts.push(format!(
            "{} {} the other way ({})",
            reversed.len(),
            verb(reversed.len(), "differs", "differ"),
            list(&reversed)
        ));
    }
    parts.push(format!(
        "{} no longer {} ({}), so {} unadjusted {} from {sname}, not from the group",
        gone.len(),
        verb(gone.len(), "differs", "differ"),
        list(&gone),
        verb(gone.len(), "its", "their"),
        verb(gone.len(), "difference comes", "differences come")
    ));
    if !unmoved.is_empty() {
        parts.push(format!(
            "{} {} clearly within {sname}, though {sname} does not move {} ({})",
            unmoved.len(),
            verb(unmoved.len(), "no longer differs", "no longer differ"),
            verb(unmoved.len(), "it", "them"),
            list(&unmoved)
        ));
    }
    let claim = format!(
        "the contrast of {gtext} against the rest is mixed with {sname}: {spread}, and {sname} shifts the measures as well. Holding {sname} fixed, of the {} contrasted measures checked, {}",
        rows.len(),
        parts.join("; ")
    );
    let table_rows: Vec<Value> = rows
        .iter()
        .map(|(m, a, vd)| {
            json!({
                "measure": m,
                "difference": a.raw,
                "adjusted_difference": a.adjusted,
                "adjusted_se": a.se,
                "verdict": match vd { Verdict::Holds => "holds", Verdict::Gone => "gone", Verdict::Weakened => "weakened", Verdict::Reverses => "reverses", Verdict::NotAttributable => "not_attributable" },
                "stratifier_shift_p": a.shift_p,
            })
        })
        .collect();
    // Qualify the contrast statements in place.
    for (m, a, vd) in &rows {
        for &i in measures.get(m).into_iter().flatten() {
            let f = &mut findings[i];
            let Some(ev) = f.evidence.first_mut() else {
                continue;
            };
            if ev.method.detector == "group_contrast" {
                let z = (a.adjusted / a.se).abs();
                let tail = match vd {
                    Verdict::Holds => format!(
                        "; unadjusted, and within {sname} it holds at {} ({z:.1} standard errors)",
                        crate::fmt_float(a.adjusted)
                    ),
                    Verdict::Gone => format!(
                        "; unadjusted: within {sname} the difference is {} ({z:.1} standard errors), so {sname} carries it",
                        crate::fmt_float(a.adjusted)
                    ),
                    Verdict::Weakened => format!(
                        "; unadjusted: within {sname} it shrinks to {} ({z:.1} standard errors)",
                        crate::fmt_float(a.adjusted)
                    ),
                    Verdict::Reverses => format!(
                        "; unadjusted: within {sname} it reverses to {} ({z:.1} standard errors)",
                        crate::fmt_float(a.adjusted)
                    ),
                    Verdict::NotAttributable => continue,
                };
                f.claim.push_str(&tail);
                ev.metrics.insert("adjusted_for".into(), json!(sname));
                ev.metrics
                    .insert("adjusted_difference".into(), json!(a.adjusted));
                ev.metrics.insert("adjusted_se".into(), json!(a.se));
            }
        }
    }
    let across: Vec<usize> = measures
        .values()
        .flatten()
        .copied()
        .filter(|&i| {
            findings[i].evidence.first().is_some_and(|e| {
                e.metrics.get("form").and_then(Value::as_str) == Some("across_measures")
            })
        })
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    for i in across {
        let f = &mut findings[i];
        let still: Vec<String> = holds.iter().chain(&weak).cloned().collect();
        let mut tail = if still.is_empty() {
            format!("; unadjusted: within {sname} none of these differ the same way")
        } else {
            format!(
                "; unadjusted: within {sname} only {} still differ the same way",
                list(&still)
            )
        };
        if !reversed.is_empty() {
            tail.push_str(&format!(" and {} differ the other way", list(&reversed)));
        }
        f.claim.push_str(&tail);
        if let Some(ev) = f.evidence.first_mut() {
            ev.metrics.insert("adjusted_for".into(), json!(sname));
        }
    }
    let mut columns = vec![gname.clone(), sname.clone()];
    columns.extend(rows.iter().map(|r| r.0.clone()));
    let metrics = BTreeMap::from([
        ("group_column".to_string(), json!(gname)),
        ("group_value".to_string(), json!(glevel)),
        ("stratifier".to_string(), json!(sname)),
        ("cramers_v".to_string(), json!(v)),
        (
            "group_share_by_level".to_string(),
            json!(share
                .iter()
                .map(|(l, s, n)| json!({"level": l, "group_share": s, "rows": n}))
                .collect::<Vec<_>>()),
        ),
        ("measures".to_string(), Value::Array(table_rows)),
        ("held".to_string(), json!(holds.len())),
        ("gone".to_string(), json!(gone.len())),
        ("weakened".to_string(), json!(weak.len())),
        ("reversed".to_string(), json!(reversed.len())),
        ("not_attributable".to_string(), json!(unmoved.len())),
    ]);
    let mut finding = Finding::new(
        Pattern::GroupContrast,
        BTreeMap::from([("columns".to_string(), json!(columns))]),
        claim,
        EvidenceBasis::Measured,
        0.85,
        metrics,
        Some(format!(
            "compare {gtext} with the rest within each level of {sname}, not over the whole table"
        )),
        Method::new(
            "group_contrast",
            "stratified_contrast",
            "for each categorical column with 2 to 8 levels whose Cramér's V with the group is between 0.2 and 0.95 (chi-square p at most 1e-3), each contrasted numeric measure's group-minus-rest difference is recomputed within its levels and pooled with inverse-variance weights over the levels where each side has at least 3 rows, covering at least half the rows; a difference holds at |z| >= 3 keeping its sign and at least half its size, reverses at |z| >= 3 with the opposite sign, is weakened at |z| >= 3 keeping its sign but under half its size, is gone at |z| < 2 and is weakened between; a difference under 3 standard errors is laid to the column, as gone or weakened, only when the column shifts the measure once the group difference is removed (chi-square p at most 1e-3); the column that removes the most differences is named (onceover v0.1)",
        ),
    );
    finding.category = Category::Associations;
    finding.specification.form = Some("mixed_grouping".into());
    let detail = format!(
        "{checked} grouping column(s) unevenly spread over the contrast checked; {sname} carries {} of {} contrasted measure(s)",
        gone.len(),
        rows.len()
    );
    (vec![finding], detail)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cramers_v_of_a_lopsided_split() {
        // 12 of 60 in level 0, 48 of 60 in level 1.
        let mut g = Vec::new();
        let mut l = Vec::new();
        for i in 0..60 {
            g.push(Some(i < 12));
            l.push(Some(0));
        }
        for i in 0..60 {
            g.push(Some(i < 48));
            l.push(Some(1));
        }
        let (v, p) = cramers_v(&g, &l, 2);
        assert!((v - 0.6).abs() < 1e-9);
        assert!(p < 1e-9);
    }

    fn adj(raw: f64, adjusted: f64, se: f64, shift_p: f64) -> Adjusted {
        Adjusted {
            raw,
            adjusted,
            se,
            shift_p,
        }
    }

    #[test]
    fn a_shrunk_but_clear_difference_is_weakened_whatever_the_shift_test_says() {
        // Clear of zero (4 standard errors), same sign, under half the
        // raw difference, on a measure the stratifier does not shift.
        assert!(verdict(&adj(1.0, 0.4, 0.1, 0.5)) == Verdict::Weakened);
        // The same with a significant shift.
        assert!(verdict(&adj(1.0, 0.4, 0.1, 1e-6)) == Verdict::Weakened);
    }

    #[test]
    fn only_a_difference_no_longer_clear_turns_on_the_shift_test() {
        assert!(verdict(&adj(1.0, 0.1, 0.1, 0.5)) == Verdict::NotAttributable);
        assert!(verdict(&adj(1.0, 0.1, 0.1, 1e-6)) == Verdict::Gone);
        assert!(verdict(&adj(1.0, 0.25, 0.1, 1e-6)) == Verdict::Weakened);
        assert!(verdict(&adj(1.0, 0.8, 0.1, 0.5)) == Verdict::Holds);
        assert!(verdict(&adj(1.0, -0.5, 0.1, 0.5)) == Verdict::Reverses);
    }
}
