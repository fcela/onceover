//! Shared drift behind a predictability statement.
//!
//! The predictability screen scores each target on a random holdout
//! of rows. When the rows are ordered along a declared axis (months,
//! a sequence number) and both the target and its driver drift along
//! that axis, neighbouring rows sit on both sides of the split and
//! the holdout score measures the shared drift: two independent
//! random walks predict each other with a holdout R² near 0.85. The
//! check here sorts the rows along the axis and compares the two
//! series' changes from one row to the next. When both series are
//! strongly autocorrelated and their changes are unrelated, the
//! statement is rewritten to say that the score reflects the shared
//! drift, and its interest is lowered. Association and dependence
//! statements about such a pair of columns (a correlation, a fitted
//! curve) say the same thing and carry the same qualification.

use std::collections::BTreeMap;

use onceover_core::{TypedCol, TypedTable};
use onceover_report::{Category, Finding};
use serde_json::{json, Value};

/// Minimum rows with the axis, the target and the driver present.
const MIN_ROWS: usize = 30;
/// Lag-1 autocorrelation each series must reach to count as drifting.
const MIN_AUTOCORRELATION: f64 = 0.9;
/// The upper end of the 95% interval for the correlation of the
/// changes must stay below this for the changes to count as unrelated.
const MAX_CHANGE_CORRELATION: f64 = 0.3;
/// Interest a rewritten statement keeps at most.
const QUALIFIED_INTEREST: f64 = 0.45;

/// The axis value of each row as a sortable number: numeric columns
/// as they are, dates as days, datetimes as microseconds, and string
/// columns by their position in a declared level order.
fn axis_keys(
    table: &TypedTable,
    axis: usize,
    level_order: &BTreeMap<String, Vec<String>>,
) -> Vec<Option<f64>> {
    let col = &table.cols[axis];
    match col {
        TypedCol::Date { vals } => vals.iter().map(|v| v.map(f64::from)).collect(),
        TypedCol::Datetime { .. } => (0..table.n)
            .map(|r| col.datetime_micros(r).map(|m| m as f64))
            .collect(),
        TypedCol::Str { .. } | TypedCol::StrOwned { .. } => {
            let Some(levels) = level_order.get(&table.names[axis]) else {
                return vec![None; table.n];
            };
            let cells: Vec<Option<String>> = match col {
                TypedCol::Str { vals } => vals.iter().map(|v| v.map(str::to_string)).collect(),
                TypedCol::StrOwned { vals } => vals.clone(),
                _ => unreachable!(),
            };
            cells
                .iter()
                .map(|c| {
                    let name = c.as_ref()?;
                    levels.iter().position(|l| l == name).map(|p| p as f64)
                })
                .collect()
        }
        _ => (0..table.n).map(|r| col.numeric_at(r)).collect(),
    }
}

fn pearson(a: &[f64], b: &[f64]) -> Option<f64> {
    let n = a.len();
    if n < 3 || b.len() != n {
        return None;
    }
    let ma = a.iter().sum::<f64>() / n as f64;
    let mb = b.iter().sum::<f64>() / n as f64;
    let (mut sab, mut saa, mut sbb) = (0.0, 0.0, 0.0);
    for (x, y) in a.iter().zip(b) {
        sab += (x - ma) * (y - mb);
        saa += (x - ma) * (x - ma);
        sbb += (y - mb) * (y - mb);
    }
    if saa <= 0.0 || sbb <= 0.0 {
        return None;
    }
    Some(sab / (saa * sbb).sqrt())
}

fn lag1(v: &[f64]) -> Option<f64> {
    pearson(&v[..v.len() - 1], &v[1..])
}

fn diffs(v: &[f64]) -> Vec<f64> {
    v.windows(2).map(|w| w[1] - w[0]).collect()
}

/// The two series ordered along the axis, for the rows where the
/// axis and both columns are present. `None` when the axis repeats a
/// value (panel rows, where a change from one row to the next mixes
/// entities) or too few rows remain.
fn ordered_pair(keys: &[Option<f64>], t: &TypedCol, d: &TypedCol) -> Option<(Vec<f64>, Vec<f64>)> {
    let mut rows: Vec<(f64, f64, f64)> = keys
        .iter()
        .enumerate()
        .filter_map(|(r, k)| Some(((*k)?, t.numeric_at(r)?, d.numeric_at(r)?)))
        .filter(|(k, a, b)| k.is_finite() && a.is_finite() && b.is_finite())
        .collect();
    if rows.len() < MIN_ROWS {
        return None;
    }
    rows.sort_by(|a, b| a.0.total_cmp(&b.0));
    if rows.windows(2).any(|w| w[0].0 == w[1].0) {
        return None;
    }
    Some((
        rows.iter().map(|r| r.1).collect(),
        rows.iter().map(|r| r.2).collect(),
    ))
}

/// What the check measured for one driver.
#[derive(Clone)]
struct DriverDrift {
    name: String,
    n: usize,
    target_autocorrelation: f64,
    driver_autocorrelation: f64,
    level_correlation: f64,
    change_correlation: f64,
    change_upper: f64,
}

fn driver_drift(
    table: &TypedTable,
    keys: &[Option<f64>],
    target: usize,
    driver: usize,
) -> Option<DriverDrift> {
    let (t, d) = ordered_pair(keys, &table.cols[target], &table.cols[driver])?;
    let ta = lag1(&t)?;
    let da = lag1(&d)?;
    let rl = pearson(&t, &d)?;
    let (dt, dd) = (diffs(&t), diffs(&d));
    let rc = pearson(&dt, &dd)?;
    // 95% interval for the correlation of the changes, Fisher z.
    let se = 1.0 / ((dt.len() as f64) - 3.0).sqrt();
    let upper = (rc.abs().min(0.999_999).atanh() + 1.96 * se).tanh();
    Some(DriverDrift {
        name: table.names[driver].clone(),
        n: t.len(),
        target_autocorrelation: ta,
        driver_autocorrelation: da,
        level_correlation: rl,
        change_correlation: rc,
        change_upper: upper,
    })
}

fn drifts_apart(d: &DriverDrift) -> bool {
    d.target_autocorrelation >= MIN_AUTOCORRELATION
        && d.driver_autocorrelation >= MIN_AUTOCORRELATION
        && d.change_upper < MAX_CHANGE_CORRELATION
}

fn and_list(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [a] => a.clone(),
        [a, b] => format!("{a} and {b}"),
        _ => format!(
            "{} and {}",
            names[..names.len() - 1].join(", "),
            names[names.len() - 1]
        ),
    }
}

fn json_drift(m: &DriverDrift) -> Value {
    json!({
        "driver": m.name,
        "rows": m.n,
        "target_lag1_autocorrelation": m.target_autocorrelation,
        "driver_lag1_autocorrelation": m.driver_autocorrelation,
        "level_correlation": m.level_correlation,
        "change_correlation": m.change_correlation,
        "change_correlation_upper_95": m.change_upper,
    })
}

fn record(f: &mut Finding, axis: &str, measured: &[DriverDrift], target: &str) {
    f.interestingness = f.interestingness.min(QUALIFIED_INTEREST);
    let detail: Vec<Value> = measured.iter().map(json_drift).collect();
    if let Some(ev) = f.evidence.first_mut() {
        ev.metrics.insert(
            "shared_drift".into(),
            json!({ "axis": axis, "target": target, "drivers": detail }),
        );
    }
    let names: Vec<String> = measured.iter().map(|m| m.name.clone()).collect();
    f.interpretation = Some(format!(
        "the rows are ordered along {axis}; compare the changes between neighbouring rows, not the levels, before treating {target} as depending on {}",
        and_list(&names)
    ));
}

/// Qualifies the statements in `findings` that relate columns which
/// only share a drift along `axis`. Returns how many were changed.
///
/// Two columns share only a drift when both have lag-1
/// autocorrelation of at least 0.9 along the axis and the upper end
/// of the 95% interval for the correlation of their changes between
/// neighbouring rows is below 0.3. Rows with a repeated axis value
/// (panels) are not checked.
///
/// A numeric predictability statement is rewritten when it has at
/// least one driver other than the axis and every such driver shares
/// only a drift with the target; the axis itself as a driver is a
/// trend statement and is left as it is. An association or
/// dependence statement whose subject is two numeric columns other
/// than the axis keeps its wording and gains a clause saying the
/// relation is the shared drift.
pub fn qualify_shared_trend(
    table: &TypedTable,
    axis: &str,
    level_order: &BTreeMap<String, Vec<String>>,
    findings: &mut [Finding],
) -> usize {
    let Some(axis_idx) = table.names.iter().position(|n| n == axis) else {
        return 0;
    };
    let keys = axis_keys(table, axis_idx, level_order);
    if keys.iter().all(Option::is_none) {
        return 0;
    }
    let col_of = |name: &str| table.names.iter().position(|n| n == name);
    let numeric = |i: usize| {
        matches!(
            table.cols[i],
            TypedCol::I64 { .. }
                | TypedCol::U64 { .. }
                | TypedCol::F64 { .. }
                | TypedCol::Decimal { .. }
        )
    };
    let mut cache: BTreeMap<(usize, usize), Option<DriverDrift>> = BTreeMap::new();
    let mut drift = |t: usize, d: usize| -> Option<DriverDrift> {
        cache
            .entry((t, d))
            .or_insert_with(|| driver_drift(table, &keys, t, d).filter(drifts_apart))
            .clone()
    };
    let mut changed = 0;
    for f in findings.iter_mut() {
        let Some(ev) = f.evidence.first() else {
            continue;
        };
        let task = ev.metrics.get("task").and_then(Value::as_str);
        if task == Some("regression") && f.subject.target.is_some() {
            let target_name = f.subject.target.clone().unwrap_or_default();
            let Some(target) = col_of(&target_name) else {
                continue;
            };
            let drivers: Vec<String> = ev
                .metrics
                .get("drivers")
                .and_then(Value::as_array)
                .map(|v| {
                    v.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            let others: Vec<&String> = drivers.iter().filter(|d| d.as_str() != axis).collect();
            if others.is_empty() {
                continue;
            }
            let mut measured = Vec::new();
            for d in &others {
                match col_of(d).and_then(|di| drift(target, di)) {
                    Some(m) => measured.push(m),
                    None => {
                        measured.clear();
                        break;
                    }
                }
            }
            if measured.is_empty() {
                continue;
            }
            let metric = ev
                .metrics
                .get("metric")
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            let names: Vec<String> = measured.iter().map(|m| m.name.clone()).collect();
            let listed = and_list(&names);
            let autos = measured
                .iter()
                .map(|m| format!("{:.2}", m.driver_autocorrelation))
                .collect::<Vec<_>>()
                .join(", ");
            let changes = measured
                .iter()
                .map(|m| format!("{:.2}", m.change_correlation))
                .collect::<Vec<_>>()
                .join(", ");
            let both = if names.len() == 1 { "both" } else { "all" };
            f.claim = format!(
                "{target_name} and {listed} {both} drift along {axis} (lag-1 autocorrelation {:.2} for {target_name}, {autos} for {listed}), and their changes between neighbouring {axis} values are unrelated (correlation {changes}), so the holdout R² = {metric:.2} for predicting {target_name} from {listed} reflects the shared drift rather than a dependence of {target_name} on {listed}",
                measured[0].target_autocorrelation,
            );
            record(f, axis, &measured, &target_name);
            changed += 1;
            continue;
        }
        if !matches!(f.category, Category::Associations | Category::Dependencies) {
            continue;
        }
        if task.is_some() {
            continue;
        }
        let pair: Vec<usize> = f
            .subject
            .columns
            .iter()
            .filter(|c| c.as_str() != axis)
            .filter_map(|c| col_of(c))
            .collect();
        if pair.len() != 2 || f.subject.columns.len() > 3 || !pair.iter().all(|&i| numeric(i)) {
            continue;
        }
        let (a, b) = match f.subject.target.as_deref().and_then(col_of) {
            Some(t) if t == pair[1] => (pair[1], pair[0]),
            _ => (pair[0], pair[1]),
        };
        let Some(m) = drift(a, b) else {
            continue;
        };
        let (an, bn) = (&table.names[a], &table.names[b]);
        f.claim = format!(
            "{}; but {an} and {bn} both drift along {axis} (lag-1 autocorrelation {:.2} and {:.2}) and their changes between neighbouring {axis} values are unrelated (correlation {:.2}), so the relation reflects the shared drift rather than a dependence",
            f.claim.trim_end_matches('.'),
            m.target_autocorrelation,
            m.driver_autocorrelation,
            m.change_correlation,
        );
        let target = an.clone();
        record(f, axis, &[m], &target);
        changed += 1;
    }
    changed
}
