//! Pure-Rust One-at-a-Time (OAT) / ICE sensitivity and factorial intervention engine.

use std::collections::BTreeSet;

use paddock_models::kumo::recipe::Cell;
use polars::prelude::*;
use pyo3::PyResult;
use pyo3::exceptions::PyValueError;

use crate::causal::graph::{SensitivityCurveRow, SensitivityReportData, SensitivitySummaryRow};
use crate::causal::stats::{classify_shape, quantile_grid, spearman_corr, std_dev};
use crate::fitted::KumoFitted;
use crate::prediction::{cells, level_index};
use crate::scoring::polars_error;

pub(crate) const DEFAULT_OAT_PROBS: &[f64] = &[0.1, 0.25, 0.5, 0.75, 0.9];
pub(crate) const DEFAULT_INTERVENE_PROBS: &[f64] = &[0.05, 0.5, 0.95];

#[derive(Clone, Debug)]
pub(crate) enum FactorGrid {
    Categorical(Vec<Option<String>>),
    Numeric { values: Vec<f64>, probs: Vec<f64> },
}

impl FactorGrid {
    pub(crate) fn len(&self) -> usize {
        match self {
            Self::Categorical(levels) => levels.len(),
            Self::Numeric { values, .. } => values.len(),
        }
    }

    pub(crate) fn is_categorical(&self) -> bool {
        matches!(self, Self::Categorical(_))
    }

    pub(crate) fn cell_at(&self, idx: usize) -> Cell {
        match self {
            Self::Categorical(levels) => match &levels[idx] {
                Some(s) => Cell::Text(s.clone()),
                None => Cell::Missing,
            },
            Self::Numeric { values, .. } => {
                let v = values[idx];
                if v.is_finite() {
                    Cell::Number(v)
                } else {
                    Cell::Missing
                }
            }
        }
    }

    pub(crate) fn label_at(&self, idx: usize) -> String {
        match self {
            Self::Categorical(levels) => match &levels[idx] {
                Some(s) => s.clone(),
                None => "None".to_string(),
            },
            Self::Numeric { values, .. } => format!("{}", values[idx]),
        }
    }

    pub(crate) fn quantile_at(&self, idx: usize) -> Option<f64> {
        match self {
            Self::Categorical(_) => None,
            Self::Numeric { probs, .. } => Some(probs[idx]),
        }
    }
}

/// A single intervened value preserving both its Kumo cell and its output Polars scalar type.
#[derive(Clone, Debug)]
pub(crate) enum InterventionValue {
    Float(f64),
    Int(i64),
    Bool(bool),
    Str(String),
    Null,
}

impl InterventionValue {
    pub(crate) fn to_cell(&self, is_label: bool) -> PyResult<Cell> {
        if is_label {
            Ok(match self {
                Self::Str(s) => Cell::Text(s.clone()),
                Self::Bool(b) => Cell::Text(if *b { "true" } else { "false" }.to_string()),
                Self::Int(i) => Cell::Text(i.to_string()),
                Self::Float(f) if f.is_finite() => Cell::Text(f.to_string()),
                Self::Float(_) | Self::Null => Cell::Missing,
            })
        } else {
            match self {
                Self::Float(f) if f.is_finite() => Ok(Cell::Number(*f)),
                Self::Float(_) | Self::Null => Ok(Cell::Missing),
                Self::Int(i) => Ok(Cell::Number(*i as f64)),
                Self::Bool(b) => Ok(Cell::Number(if *b { 1.0 } else { 0.0 })),
                Self::Str(s) => s.parse::<f64>().map(Cell::Number).map_err(|_| {
                    PyValueError::new_err(format!(
                        "cannot apply non-numeric intervention value {s:?} to a numeric feature"
                    ))
                }),
            }
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct InterventionFactor {
    pub name: String,
    pub values: Vec<InterventionValue>,
}

/// Build the batched OAT query rows directly as `Vec<Vec<Cell>>`.
pub(crate) fn build_oat_query_rows(
    base_rows: &[Vec<Cell>],
    specs: &[(usize, FactorGrid)],
) -> Vec<Vec<Cell>> {
    let total: usize = specs.iter().map(|(_, g)| base_rows.len() * g.len()).sum();
    let mut out = Vec::with_capacity(total);
    for (feat_idx, grid) in specs {
        let k = grid.len();
        for base_row in base_rows {
            for g in 0..k {
                let mut row = base_row.clone();
                row[*feat_idx] = grid.cell_at(g);
                out.push(row);
            }
        }
    }
    out
}

/// Compute OAT / ICE sensitivity summary and partial-dependence curves from regression predictions.
pub(crate) fn summarize_oat_regression(
    target: &str,
    specs: &[(String, FactorGrid)],
    n_base: usize,
    y_scale: f64,
    q_probs: &[f64],
    means_all: &[f64],
    quants_all: &[Vec<f64>],
) -> SensitivityReportData {
    let scale = if y_scale.is_finite() && y_scale > 1e-12 {
        y_scale
    } else {
        1.0
    };
    let mut summary = Vec::with_capacity(specs.len());
    let mut curves = Vec::new();
    let mut offset = 0usize;

    let idx_lo = q_probs
        .iter()
        .position(|&p| (p - 0.1).abs() < 1e-9)
        .unwrap_or(0);
    let idx_md = q_probs
        .iter()
        .position(|&p| (p - 0.5).abs() < 1e-9)
        .unwrap_or(q_probs.len() / 2);
    let idx_hi = q_probs
        .iter()
        .position(|&p| (p - 0.9).abs() < 1e-9)
        .unwrap_or(q_probs.len().saturating_sub(1));

    for (feat, grid) in specs {
        let k = grid.len();
        let sz = n_base * k;
        let m_slice = &means_all[offset..offset + sz];
        let q_slices: Vec<&[f64]> = quants_all
            .iter()
            .map(|col| &col[offset..offset + sz])
            .collect();
        offset += sz;

        let mut centered_rows = Vec::with_capacity(n_base);
        let mut rms_acc = 0.0;
        for r in 0..n_base {
            let row_vals = &m_slice[r * k..(r + 1) * k];
            let row_mean = row_vals.iter().sum::<f64>() / k.max(1) as f64;
            let mut centered = Vec::with_capacity(k);
            for &v in row_vals {
                let c = v - row_mean;
                centered.push(c);
                rms_acc += c * c;
            }
            centered_rows.push(centered);
        }
        let oat_mean_rms = (rms_acc / (n_base * k).max(1) as f64).sqrt() / scale;

        let oat_q_rms = if q_slices.is_empty() {
            0.0
        } else {
            let mut q_rms_acc = 0.0;
            for q_col in &q_slices {
                for r in 0..n_base {
                    let row_vals = &q_col[r * k..(r + 1) * k];
                    let row_mean = row_vals.iter().sum::<f64>() / k.max(1) as f64;
                    for &v in row_vals {
                        let d = v - row_mean;
                        q_rms_acc += d * d;
                    }
                }
            }
            (q_rms_acc / (n_base * k * q_slices.len()).max(1) as f64).sqrt() / scale
        };
        let sensitivity = oat_mean_rms.max(oat_q_rms);

        let mut pdp_centered = vec![0.0; k];
        for g in 0..k {
            let mut sum = 0.0;
            for row in &centered_rows {
                sum += row[g];
            }
            pdp_centered[g] = sum / n_base.max(1) as f64;
        }
        let mut inter_acc = 0.0;
        for row in &centered_rows {
            for (g, &c) in row.iter().enumerate() {
                let d = c - pdp_centered[g];
                inter_acc += d * d;
            }
        }
        let ice_interaction = (inter_acc / (n_base * k).max(1) as f64).sqrt() / scale;

        let mut pdp_mean = vec![0.0; k];
        for (g, slot) in pdp_mean.iter_mut().enumerate() {
            let mut sum = 0.0;
            for r in 0..n_base {
                sum += m_slice[r * k + g];
            }
            *slot = sum / n_base.max(1) as f64;
        }

        let mono = match grid {
            FactorGrid::Numeric { values, .. } if k >= 3 => Some(spearman_corr(values, &pdp_mean)),
            _ => None,
        };
        let (shape, sign) = classify_shape(grid.is_categorical(), sensitivity, mono);
        summary.push(SensitivitySummaryRow {
            feature: feat.clone(),
            oat_sensitivity: sensitivity,
            oat_mean_rms,
            oat_quantile_rms: oat_q_rms,
            ice_interaction,
            monotonicity: mono,
            shape: shape.to_string(),
            sign: sign.to_string(),
        });

        for (g, &pm) in pdp_mean.iter().enumerate() {
            let g_means: Vec<f64> = (0..n_base).map(|r| m_slice[r * k + g]).collect();
            let q_avg = |idx: usize| -> f64 {
                if q_slices.is_empty() {
                    pm
                } else {
                    let s = q_slices[idx];
                    (0..n_base).map(|r| s[r * k + g]).sum::<f64>() / n_base.max(1) as f64
                }
            };
            curves.push(SensitivityCurveRow {
                feature: feat.clone(),
                grid_value: grid.label_at(g),
                grid_quantile: grid.quantile_at(g),
                predicted_mean: pm,
                predicted_q10: q_avg(idx_lo),
                predicted_q50: q_avg(idx_md),
                predicted_q90: q_avg(idx_hi),
                ice_std: std_dev(&g_means),
            });
        }
    }

    summary.sort_by(|a, b| b.oat_sensitivity.total_cmp(&a.oat_sensitivity));
    SensitivityReportData {
        target: target.to_string(),
        baseline_rows: n_base,
        summary,
        curves,
    }
}

/// Compute OAT / ICE sensitivity and interaction scores from classification probability columns.
pub(crate) fn summarize_oat_classification(
    specs: &[(String, usize)],
    n_base: usize,
    prob_cols: &[Vec<f64>],
) -> Vec<(String, f64, f64)> {
    let mut out = Vec::with_capacity(specs.len());
    let mut offset = 0usize;
    for (feat, k) in specs {
        let k = *k;
        let sz = n_base * k;
        let mut centered_by_cls: Vec<Vec<Vec<f64>>> = Vec::with_capacity(prob_cols.len());
        let mut acc = 0.0;
        for p_col in prob_cols {
            let sl = &p_col[offset..offset + sz];
            let mut rows_c = Vec::with_capacity(n_base);
            for r in 0..n_base {
                let rv = &sl[r * k..(r + 1) * k];
                let rm = rv.iter().sum::<f64>() / k.max(1) as f64;
                let mut c_row = Vec::with_capacity(k);
                for &v in rv {
                    let c = v - rm;
                    c_row.push(c);
                    acc += c * c;
                }
                rows_c.push(c_row);
            }
            centered_by_cls.push(rows_c);
        }
        offset += sz;
        let score = (acc / (n_base * k).max(1) as f64).sqrt();
        let mut i_acc = 0.0;
        for rows_c in &centered_by_cls {
            let mut pdp = vec![0.0; k];
            for g in 0..k {
                pdp[g] = rows_c.iter().map(|row| row[g]).sum::<f64>() / n_base.max(1) as f64;
            }
            for row in rows_c {
                for (g, &c) in row.iter().enumerate() {
                    let d = c - pdp[g];
                    i_acc += d * d;
                }
            }
        }
        let ice_i = (i_acc / (n_base * k).max(1) as f64).sqrt();
        out.push((feat.clone(), score, ice_i));
    }
    out
}

/// Run an OAT / ICE sensitivity design on a `KumoFitted` model using Polars DataFrames.
pub(crate) fn inspect_fitted_frame(
    fitted: &KumoFitted,
    baseline: &DataFrame,
    context: Option<&DataFrame>,
    grid_size: usize,
    quantiles: &[f64],
) -> PyResult<SensitivityReportData> {
    if baseline.height() == 0 {
        return Err(PyValueError::new_err(
            "baseline must contain at least one row",
        ));
    }
    if grid_size < 2 {
        return Err(PyValueError::new_err("grid_size must be at least 2"));
    }
    let levels = quantiles
        .iter()
        .map(|&q| level_index(q))
        .collect::<PyResult<Vec<_>>>()?;

    let ref_df = context.unwrap_or(baseline);
    let target = fitted.target_name();
    let features = fitted.feature_names();
    let labels = fitted.label_flags();

    let mut y_scale = 1.0;
    if let Ok(col) = ref_df.column(target)
        && col.dtype().is_primitive_numeric()
    {
        let casted = col.cast(&DataType::Float64).map_err(polars_error)?;
        let vals: Vec<f64> = casted
            .f64()
            .map_err(polars_error)?
            .iter()
            .flatten()
            .filter(|v| v.is_finite())
            .collect();
        let sd = std_dev(&vals);
        if sd > 1e-12 {
            y_scale = sd;
        }
    }

    let mut named_specs: Vec<(String, FactorGrid)> = Vec::with_capacity(features.len());
    let mut indexed_specs: Vec<(usize, FactorGrid)> = Vec::with_capacity(features.len());
    for (idx, (feat, &is_label)) in features.iter().zip(labels).enumerate() {
        let col = ref_df.column(feat).map_err(polars_error)?;
        let grid = if is_label {
            let casted = col.cast(&DataType::String).map_err(polars_error)?;
            let uniq: BTreeSet<String> = casted
                .str()
                .map_err(polars_error)?
                .iter()
                .flatten()
                .map(str::to_owned)
                .collect();
            let mut levels_vec: Vec<Option<String>> =
                uniq.into_iter().take(grid_size).map(Some).collect();
            if levels_vec.is_empty() {
                levels_vec.push(None);
            }
            FactorGrid::Categorical(levels_vec)
        } else {
            let casted = col.cast(&DataType::Float64).map_err(polars_error)?;
            let vals: Vec<f64> = casted
                .f64()
                .map_err(polars_error)?
                .iter()
                .flatten()
                .filter(|v| v.is_finite())
                .collect();
            let (values, probs) = quantile_grid(&vals, grid_size);
            FactorGrid::Numeric { values, probs }
        };
        named_specs.push((feat.clone(), grid.clone()));
        indexed_specs.push((idx, grid));
    }

    let base_rows = cells(baseline, features, labels)?;
    let n_base = base_rows.len();
    let doe_rows = build_oat_query_rows(&base_rows, &indexed_specs);
    let mut columns = fitted.query(doe_rows, &levels)?;
    let means_all = columns.remove(0);
    Ok(summarize_oat_regression(
        target,
        &named_specs,
        n_base,
        y_scale,
        quantiles,
        &means_all,
        &columns,
    ))
}

/// Evaluate a 1-factor or multi-factor factorial intervention design on a `KumoFitted` model.
pub(crate) fn intervene_fitted_frame(
    fitted: &KumoFitted,
    baseline: &DataFrame,
    factors: Vec<InterventionFactor>,
    quantiles: &[f64],
) -> PyResult<DataFrame> {
    if baseline.height() == 0 {
        return Err(PyValueError::new_err(
            "baseline must contain at least one row",
        ));
    }
    if factors.is_empty() {
        return Err(PyValueError::new_err(
            "interventions must be a non-empty mapping of feature -> values",
        ));
    }
    let levels = quantiles
        .iter()
        .map(|&q| level_index(q))
        .collect::<PyResult<Vec<_>>>()?;

    let features = fitted.feature_names();
    let labels = fitted.label_flags();

    // Map each intervened factor to its feature column index and convert values to Cells.
    let mut factor_indices = Vec::with_capacity(factors.len());
    let mut factor_cells: Vec<Vec<Cell>> = Vec::with_capacity(factors.len());
    for factor in &factors {
        let Some(pos) = features.iter().position(|f| f == &factor.name) else {
            return Err(PyValueError::new_err(format!(
                "intervened feature {:?} is not in fitted features {:?}",
                factor.name, features
            )));
        };
        if factor.values.is_empty() {
            return Err(PyValueError::new_err(format!(
                "interventions[{:?}] must not be empty",
                factor.name
            )));
        }
        let converted = factor
            .values
            .iter()
            .map(|v| v.to_cell(labels[pos]))
            .collect::<PyResult<Vec<_>>>()?;
        factor_indices.push(pos);
        factor_cells.push(converted);
    }

    // Build Cartesian product of value indices across factors.
    let mut combos: Vec<Vec<usize>> = vec![Vec::with_capacity(factors.len())];
    for factor in &factors {
        let mut next = Vec::with_capacity(combos.len() * factor.values.len());
        for prefix in &combos {
            for val_idx in 0..factor.values.len() {
                let mut entry = prefix.clone();
                entry.push(val_idx);
                next.push(entry);
            }
        }
        combos = next;
    }

    let base_rows = cells(baseline, features, labels)?;
    let n_base = base_rows.len();
    let mut doe_rows = Vec::with_capacity(combos.len() * n_base);
    for combo in &combos {
        for base_row in &base_rows {
            let mut row = base_row.clone();
            for (f_i, &val_idx) in combo.iter().enumerate() {
                row[factor_indices[f_i]] = factor_cells[f_i][val_idx].clone();
            }
            doe_rows.push(row);
        }
    }

    let mut pred_cols = fitted.query(doe_rows, &levels)?;
    let means_all = pred_cols.remove(0);

    let n_combos = combos.len();
    let mut out_cols: Vec<Column> = Vec::with_capacity(factors.len() + quantiles.len() + 3);

    for (f_i, factor) in factors.iter().enumerate() {
        let col_vals: Vec<&InterventionValue> = combos
            .iter()
            .map(|combo| &factor.values[combo[f_i]])
            .collect();
        out_cols.push(intervention_column(&factor.name, &col_vals));
    }

    let mut mean_out = Vec::with_capacity(n_combos);
    let mut ice_std_out = Vec::with_capacity(n_combos);
    let mut q_outs: Vec<Vec<f64>> = (0..quantiles.len())
        .map(|_| Vec::with_capacity(n_combos))
        .collect();
    let base_counts = vec![n_base as i64; n_combos];

    for idx in 0..n_combos {
        let start = idx * n_base;
        let end = start + n_base;
        let m_chunk = &means_all[start..end];
        mean_out.push(m_chunk.iter().sum::<f64>() / n_base as f64);
        ice_std_out.push(std_dev(m_chunk));
        for (q_i, q_col) in pred_cols.iter().enumerate() {
            let q_chunk = &q_col[start..end];
            q_outs[q_i].push(q_chunk.iter().sum::<f64>() / n_base as f64);
        }
    }

    out_cols.push(Column::new("mean".into(), mean_out));
    for (level, values) in quantiles.iter().zip(q_outs) {
        out_cols.push(Column::new(format!("q{level}").into(), values));
    }
    out_cols.push(Column::new("ice_std".into(), ice_std_out));
    out_cols.push(Column::new("baseline_rows".into(), base_counts));

    DataFrame::new_infer_height(out_cols).map_err(polars_error)
}

fn intervention_column(name: &str, values: &[&InterventionValue]) -> Column {
    let all_int = values
        .iter()
        .all(|v| matches!(v, InterventionValue::Int(_) | InterventionValue::Null));
    let any_int = values
        .iter()
        .any(|v| matches!(v, InterventionValue::Int(_)));
    if all_int && any_int {
        let col: Vec<Option<i64>> = values
            .iter()
            .map(|v| match v {
                InterventionValue::Int(i) => Some(*i),
                _ => None,
            })
            .collect();
        return Column::new(name.into(), col);
    }

    let all_num = values.iter().all(|v| {
        matches!(
            v,
            InterventionValue::Float(_) | InterventionValue::Int(_) | InterventionValue::Null
        )
    });
    let any_float = values
        .iter()
        .any(|v| matches!(v, InterventionValue::Float(_)));
    if all_num && any_float {
        let col: Vec<Option<f64>> = values
            .iter()
            .map(|v| match v {
                InterventionValue::Float(f) => Some(*f),
                InterventionValue::Int(i) => Some(*i as f64),
                _ => None,
            })
            .collect();
        return Column::new(name.into(), col);
    }

    let all_bool = values
        .iter()
        .all(|v| matches!(v, InterventionValue::Bool(_) | InterventionValue::Null));
    let any_bool = values
        .iter()
        .any(|v| matches!(v, InterventionValue::Bool(_)));
    if all_bool && any_bool {
        let col: Vec<Option<bool>> = values
            .iter()
            .map(|v| match v {
                InterventionValue::Bool(b) => Some(*b),
                _ => None,
            })
            .collect();
        return Column::new(name.into(), col);
    }

    let col: Vec<Option<String>> = values
        .iter()
        .map(|v| match v {
            InterventionValue::Str(s) => Some(s.clone()),
            InterventionValue::Bool(b) => Some(if *b { "true" } else { "false" }.to_string()),
            InterventionValue::Int(i) => Some(i.to_string()),
            InterventionValue::Float(f) => Some(f.to_string()),
            InterventionValue::Null => None,
        })
        .collect();
    Column::new(name.into(), col)
}
