//! An outcome observed only on a selected part of the rows.
//!
//! The outcome account states the designated outcome's level shares,
//! or its centre and spread, over the rows where it is recorded. When
//! whether it is recorded depends on another column (disease status
//! checked for every test-positive and one test-negative in ten),
//! those figures describe the selected rows, not the file: the share
//! of disease over the checked rows is 32.8% where it is 10% in all.
//! The missingness detector measures the pattern; this pass carries
//! it into the outcome account so the figures are read as what they
//! are.

use onceover_core::TypedTable;
use onceover_report::Finding;
use serde_json::{json, Value};
use std::collections::BTreeMap;

/// The observed rates on the two sides of the pattern must differ by
/// at least this much for the account to be qualified.
const MIN_OBSERVED_GAP: f64 = 0.2;

fn num(m: &BTreeMap<String, Value>, key: &str) -> Option<f64> {
    m.get(key).and_then(Value::as_f64)
}

/// The selection a missing-values statement's evidence names, under
/// the given key prefix ("" or "secondary_"): the column, the
/// condition in words, and the share of rows observed on each side.
struct Selection {
    column: String,
    /// The pattern's side as a test on a row's value.
    side: Side,
    inside: String,
    outside: String,
    observed_inside: f64,
    observed_outside: f64,
}

enum Side {
    Level(String),
    Above(f64),
    AtMost(f64),
}

fn selection(m: &BTreeMap<String, Value>, prefix: &str) -> Option<Selection> {
    let key = |k: &str| format!("{prefix}{k}");
    let kind = m.get(&key("pattern")).and_then(Value::as_str)?;
    let column = m
        .get(&key("pattern_column"))
        .and_then(Value::as_str)?
        .to_string();
    let rows = num(m, &key("pattern_rows"))?;
    let missing = num(m, &key("pattern_missing_rows"))?;
    let other_rows = num(m, &key("other_rows"))?;
    let other_missing = num(m, &key("other_missing_rows"))?;
    if rows <= 0.0 || other_rows <= 0.0 {
        return None;
    }
    let (inside, outside, side) = match kind {
        "level" => {
            let level = m.get(&key("pattern_level"))?;
            let level = level
                .as_str()
                .map_or_else(|| level.to_string(), str::to_string);
            (
                format!("{column} = {level}"),
                "other rows".to_string(),
                Side::Level(level),
            )
        }
        "threshold" => {
            let cut_v = m.get(&key("pattern_cut"))?;
            let cut = cut_v.as_f64()?;
            let above = m
                .get(&key("pattern_missing_above"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let (near, far) = if above { (">", "<=") } else { ("<=", ">") };
            (
                format!("{column} {near} {cut_v}"),
                format!("rows where {column} {far} {cut_v}"),
                if above {
                    Side::Above(cut)
                } else {
                    Side::AtMost(cut)
                },
            )
        }
        // A gap that opens along the time axis is follow-up, which the
        // incomplete follow-up pass describes.
        _ => return None,
    };
    Some(Selection {
        column,
        side,
        inside,
        outside,
        observed_inside: 1.0 - missing / rows,
        observed_outside: 1.0 - other_missing / other_rows,
    })
}

/// Whether the pattern is an exact marker of the gaps (a `verified`
/// flag beside the outcome it flags): every row on its side missing
/// and no row elsewhere. Such a column restates the gap.
fn is_exact_marker(s: &Selection) -> bool {
    s.observed_inside <= 0.0 && s.observed_outside >= 1.0
        || s.observed_inside >= 1.0 && s.observed_outside <= 0.0
}

fn pct(x: f64) -> String {
    format!("{:.0}%", 100.0 * x)
}

/// The outcome's shares (or its mean) once each recorded row is
/// weighted by the inverse of its side's recorded share: the shares
/// within each side of the pattern, combined by the sides' sizes.
/// Valid when being recorded depends on the pattern's column alone.
/// `None` when a side has no recorded row or the column is missing.
fn reweighted(table: &TypedTable, target: &str, sel: &Selection, levels: bool) -> Option<String> {
    let tci = table.names.iter().position(|n| n == target)?;
    let sci = table.names.iter().position(|n| n == &sel.column)?;
    let scol = &table.cols[sci];
    let side_of = |r: usize| -> Option<usize> {
        if scol.is_null_at(r) {
            return None;
        }
        let inside = match &sel.side {
            Side::Level(l) => scol.render_cell(r) == *l,
            Side::Above(c) => scol.numeric_at(r)? > *c,
            Side::AtMost(c) => scol.numeric_at(r)? <= *c,
        };
        Some(usize::from(!inside))
    };
    let mut size = [0usize; 2];
    if levels {
        let (codes, labels) = crate::levels::code_levels(table, tci)?;
        let mut counts = vec![[0usize; 2]; labels.len()];
        let mut recorded = [0usize; 2];
        for (r, code) in codes.iter().enumerate() {
            let Some(s) = side_of(r) else { continue };
            size[s] += 1;
            if let Some(c) = code {
                counts[*c as usize][s] += 1;
                recorded[s] += 1;
            }
        }
        if recorded.contains(&0) {
            return None;
        }
        let total = (size[0] + size[1]) as f64;
        let mut shares: Vec<(String, f64)> = labels
            .iter()
            .zip(&counts)
            .map(|(l, c)| {
                let w = (0..2)
                    .map(|s| size[s] as f64 / total * c[s] as f64 / recorded[s] as f64)
                    .sum::<f64>();
                (l.clone(), w)
            })
            .collect();
        shares.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        let parts: Vec<String> = shares
            .iter()
            .take(8)
            .map(|(l, w)| format!("'{l}' {:.1}%", 100.0 * w))
            .collect();
        Some(format!("the shares are {}", parts.join(", ")))
    } else {
        let col = &table.cols[tci];
        let mut sum = [0.0f64; 2];
        let mut recorded = [0usize; 2];
        for r in 0..table.n {
            let Some(s) = side_of(r) else { continue };
            size[s] += 1;
            if let Some(v) = col.numeric_at(r).filter(|v| v.is_finite()) {
                sum[s] += v;
                recorded[s] += 1;
            }
        }
        if recorded.contains(&0) {
            return None;
        }
        let total = (size[0] + size[1]) as f64;
        let mean: f64 = (0..2)
            .map(|s| size[s] as f64 / total * sum[s] / recorded[s] as f64)
            .sum();
        Some(format!("the mean is {}", crate::fmt_float(mean)))
    }
}

/// Qualifies the outcome account of `target` when the missing-values
/// statement on it names a column that selects which rows are
/// observed. The pattern used is the one that is not an exact marker
/// of the gaps: the statement's own, or the secondary one it states
/// beside a marker. Returns whether the account was changed.
pub fn qualify_selected_outcome(
    table: &TypedTable,
    target: &str,
    findings: &mut [Finding],
) -> bool {
    let Some(sel) = findings.iter().find_map(|f| {
        if f.finding_type.as_deref() != Some("missing_values")
            || !f.subject.columns.iter().any(|c| c == target)
        {
            return None;
        }
        let m = &f.evidence.first()?.metrics;
        let primary = selection(m, "");
        match primary {
            Some(p) if !is_exact_marker(&p) => Some(p),
            _ => selection(m, "secondary_").filter(|s| !is_exact_marker(s)),
        }
    }) else {
        return false;
    };
    if (sel.observed_inside - sel.observed_outside).abs() < MIN_OBSERVED_GAP {
        return false;
    }
    let Some(account) = findings.iter_mut().find(|f| {
        f.evidence
            .first()
            .is_some_and(|e| e.method.detector == "outcome_account")
            && f.subject.columns.iter().any(|c| c == target)
    }) else {
        return false;
    };
    let levels = account
        .evidence
        .first()
        .and_then(|e| e.metrics.get("form"))
        .and_then(Value::as_str)
        == Some("level_shares");
    let figures = if levels {
        "These shares are"
    } else {
        "These figures are"
    };
    let weighted = reweighted(table, target, &sel, levels);
    account.claim = format!(
        "{} {figures} over the rows where {target} is recorded, and whether it is recorded depends on {}: on {} of rows where {}, against {} of {}. They describe all rows only after each recorded row is weighted by how likely it was to be recorded{}",
        account.claim.trim_end(),
        sel.column,
        pct(sel.observed_inside),
        sel.inside,
        pct(sel.observed_outside),
        sel.outside,
        match &weighted {
            Some(w) => format!(
                "; weighted that way, and if being recorded depends on {} alone, {w}.",
                sel.column
            ),
            None => ".".to_string(),
        },
    );
    if let Some(ev) = account.evidence.first_mut() {
        ev.metrics.insert(
            "selected_observation".into(),
            json!({
                "column": sel.column,
                "condition": sel.inside,
                "observed_share_inside": sel.observed_inside,
                "observed_share_outside": sel.observed_outside,
                "reweighted": weighted,
            }),
        );
    }
    account.interpretation = Some(format!(
        "the recorded rows are a selected part of the file; weight by the chance of being recorded given {} before reading these figures as the file's",
        sel.column
    ));
    true
}
