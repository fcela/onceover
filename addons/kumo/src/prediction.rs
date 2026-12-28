//! Predictive distributions for query rows given a context table.
//!
//! The context rows (features and a numeric target) are fitted once; the
//! query rows are then predicted in batches that keep the context and one
//! batch within Paddock's cell limit. Each query row's 999 predicted quantiles
//! are reduced to their mean and to any requested quantile levels, so a large
//! query set never holds the full quantile matrix.

use paddock_engine::tabular::{Operation, Tabular};
use paddock_models::kumo::recipe::{Cell, MAX_ESTIMATORS, RawTable};
use polars::prelude::*;
use pyo3::PyResult;
use pyo3::exceptions::{PyRuntimeError, PyValueError};

use crate::cpu::{CpuKumo, recipe::QUANTILES};
use crate::scoring::polars_error;

pub(crate) const MAX_CONTEXT: usize = 4096;
pub(crate) const MAX_QUERY: usize = 1024;
pub(crate) const MAX_CELLS: usize = 131_072;
const CONTEXT_ID: &str = "onceover-predict";

pub(crate) struct Prepared {
    pub(crate) context: RawTable,
    pub(crate) query: Vec<Vec<Cell>>,
    pub(crate) batch_rows: usize,
    /// Indices into the 999 quantiles, one per requested level.
    pub(crate) levels: Vec<usize>,
}

/// Whether each feature is read as labels, from its dtype in `frame`.
pub(crate) fn label_columns(frame: &DataFrame, features: &[String]) -> PyResult<Vec<bool>> {
    features
        .iter()
        .map(|name| {
            let column = frame.column(name).map_err(polars_error)?;
            match column.dtype() {
                DataType::Boolean | DataType::String | DataType::Categorical(..) | DataType::Enum(..) => Ok(true),
                dtype if dtype.is_primitive_numeric() || *dtype == DataType::Null => Ok(false),
                dtype => Err(PyValueError::new_err(format!(
                    "feature {name:?} has unsupported dtype {dtype}; use numeric, boolean or categorical values"
                ))),
            }
        })
        .collect()
}

/// The feature cells of every row of `frame`, reading each feature as labels
/// or numbers as `labels` says (the context's reading, so a query column with a
/// different dtype is converted rather than reinterpreted).
pub(crate) fn cells(
    frame: &DataFrame,
    features: &[String],
    labels: &[bool],
) -> PyResult<Vec<Vec<Cell>>> {
    let mut rows = (0..frame.height())
        .map(|_| Vec::with_capacity(features.len()))
        .collect::<Vec<_>>();
    for (name, &is_label) in features.iter().zip(labels) {
        let column = frame.column(name).map_err(polars_error)?;
        if is_label {
            let strings = column.cast(&DataType::String).map_err(polars_error)?;
            for (row, value) in rows
                .iter_mut()
                .zip(strings.str().map_err(polars_error)?.iter())
            {
                row.push(value.map_or(Cell::Missing, |text| Cell::Text(text.to_string())));
            }
        } else {
            let numeric = column.cast(&DataType::Float64).map_err(polars_error)?;
            for (row, value) in rows
                .iter_mut()
                .zip(numeric.f64().map_err(polars_error)?.iter())
            {
                row.push(
                    value
                        .filter(|v| v.is_finite())
                        .map_or(Cell::Missing, Cell::Number),
                );
            }
        }
    }
    Ok(rows)
}

/// The index of a quantile level among the 999 levels 0.001, ..., 0.999.
pub(crate) fn level_index(level: f64) -> PyResult<usize> {
    let scaled = level * 1000.0;
    let index = scaled.round();
    if !(1.0..=999.0).contains(&index) || (scaled - index).abs() > 1e-6 {
        return Err(PyValueError::new_err(format!(
            "quantile level {level} is not one of 0.001, 0.002, ..., 0.999"
        )));
    }
    Ok(index as usize - 1)
}

pub(crate) fn prepare(
    context: &DataFrame,
    query: &DataFrame,
    target: &str,
    features: &[String],
    num_estimators: usize,
    quantiles: &[f64],
) -> PyResult<Prepared> {
    let levels = quantiles
        .iter()
        .map(|&level| level_index(level))
        .collect::<PyResult<_>>()?;
    let (context, batch_rows) = prepare_context(context, target, features, num_estimators)?;
    let query = cells(query, features, &context.categorical)?;
    Ok(Prepared {
        context,
        query,
        batch_rows,
        levels,
    })
}

pub(crate) fn prepare_context(
    context: &DataFrame,
    target: &str,
    features: &[String],
    num_estimators: usize,
) -> PyResult<(RawTable, usize)> {
    if !(1..=MAX_ESTIMATORS).contains(&num_estimators) {
        return Err(PyValueError::new_err(format!(
            "num_estimators must be 1–{MAX_ESTIMATORS}"
        )));
    }
    let labels = label_columns(context, features)?;

    let target = context.column(target).map_err(polars_error)?;
    if !target.dtype().is_primitive_numeric() {
        return Err(PyValueError::new_err("target must be a numeric column"));
    }
    let target = target.cast(&DataType::Float64).map_err(polars_error)?;
    let values = target.f64().map_err(polars_error)?;
    // Rows with a missing or non-finite target carry no information for the
    // context; they are left out, as the anomaly scan leaves them out.
    let keep = values
        .iter()
        .map(|value| value.is_some_and(f64::is_finite))
        .collect::<BooleanChunked>();
    let context = context.filter(&keep).map_err(polars_error)?;
    let targets = context
        .column(target.name())
        .map_err(polars_error)?
        .cast(&DataType::Float64)
        .map_err(polars_error)?
        .f64()
        .map_err(polars_error)?
        .into_no_null_iter()
        .map(Cell::Number)
        .collect::<Vec<_>>();

    let cell_row_limit = MAX_CELLS / features.len();
    let context_limit = MAX_CONTEXT.min(cell_row_limit.saturating_sub(1));
    if targets.len() < 2 {
        return Err(PyValueError::new_err(
            "the context needs at least two rows with a finite target",
        ));
    }
    if targets.len() > context_limit {
        return Err(PyValueError::new_err(format!(
            "the context has {} rows with a finite target; with {} features at most {context_limit} fit; \
             pass a sample, such as context.sample({context_limit}, seed=0)",
            targets.len(),
            features.len()
        )));
    }
    Ok((
        RawTable {
            context: cells(&context, features, &labels)?,
            targets,
            categorical: labels,
        },
        MAX_QUERY.min(cell_row_limit - context.height()),
    ))
}

/// Per query row: the mean of its 999 predicted quantiles, then the requested
/// quantiles, in query order.
pub(crate) async fn predict(
    model: &Tabular,
    input: Prepared,
    num_estimators: usize,
    seed: u64,
) -> PyResult<Vec<Vec<f64>>> {
    model
        .recipe(Operation::Fit {
            id: CONTEXT_ID.into(),
            table: input.context,
            estimators: num_estimators,
            seed,
        })
        .await
        .map_err(|err| PyRuntimeError::new_err(err.to_string()))?;
    let predicted = query(model, input.query, input.batch_rows, &input.levels).await;
    let released = model
        .recipe(Operation::Release {
            id: CONTEXT_ID.into(),
        })
        .await;
    let predicted = predicted?;
    released.map_err(|err| PyRuntimeError::new_err(err.to_string()))?;
    Ok(predicted)
}

async fn query(
    model: &Tabular,
    rows: Vec<Vec<Cell>>,
    batch_rows: usize,
    levels: &[usize],
) -> PyResult<Vec<Vec<f64>>> {
    let mut columns = (0..=levels.len())
        .map(|_| Vec::with_capacity(rows.len()))
        .collect::<Vec<_>>();
    let mut rows = rows.into_iter().peekable();
    while rows.peek().is_some() {
        let batch = rows.by_ref().take(batch_rows).collect::<Vec<_>>();
        let n = batch.len();
        let result = model
            .recipe(Operation::Query {
                id: CONTEXT_ID.into(),
                query: batch,
            })
            .await
            .map_err(|err| PyRuntimeError::new_err(err.to_string()))?;
        append_batch(&mut columns, &result.output.values, n, levels)?;
    }
    Ok(columns)
}

pub(crate) fn predict_cpu(
    model: &mut CpuKumo,
    input: Prepared,
    num_estimators: usize,
    seed: u64,
) -> PyResult<Vec<Vec<f64>>> {
    let fitted = model
        .fit_recipe(&input.context, num_estimators, seed)
        .map_err(PyRuntimeError::new_err)?;
    let (rows, indices) = crate::scoring::deduplicate_rows(input.query);
    let mut columns = (0..=input.levels.len())
        .map(|_| Vec::with_capacity(rows.len()))
        .collect::<Vec<_>>();
    for batch in rows.chunks(input.batch_rows) {
        let quantiles = model
            .query_full_recipe(&fitted, batch)
            .map_err(PyRuntimeError::new_err)?;
        append_batch(&mut columns, &quantiles, batch.len(), &input.levels)?;
    }
    Ok(restore_query_order(columns, indices))
}

pub(crate) fn restore_query_order(
    columns: Vec<Vec<f64>>,
    indices: Option<Vec<usize>>,
) -> Vec<Vec<f64>> {
    match indices {
        Some(indices) => columns
            .into_iter()
            .map(|column| indices.iter().map(|&row| column[row]).collect())
            .collect(),
        None => columns,
    }
}

pub(crate) fn append_batch(
    columns: &mut [Vec<f64>],
    quantiles: &[f32],
    n: usize,
    levels: &[usize],
) -> PyResult<()> {
    if quantiles.len() != n * QUANTILES {
        return Err(PyRuntimeError::new_err(
            "unexpected Kumo regression output shape",
        ));
    }
    for values in quantiles.as_chunks::<QUANTILES>().0 {
        let mean = values.iter().map(|&v| f64::from(v)).sum::<f64>() / QUANTILES as f64;
        if !mean.is_finite() {
            return Err(PyRuntimeError::new_err("invalid Kumo regression quantiles"));
        }
        columns[0].push(mean);
        for (column, &index) in columns[1..].iter_mut().zip(levels) {
            column.push(f64::from(values[index]));
        }
    }
    Ok(())
}

pub(crate) fn quantile_column_name(level: f64) -> String {
    format!("q{level}")
}

/// The prediction frame: `mean`, then one `q<level>` column per requested level.
pub(crate) fn to_frame(columns: Vec<Vec<f64>>, quantiles: &[f64]) -> PolarsResult<DataFrame> {
    let mut names = vec!["mean".to_string()];
    names.extend(quantiles.iter().map(|&level| quantile_column_name(level)));
    DataFrame::new_infer_height(
        names
            .into_iter()
            .zip(columns)
            .map(|(name, values)| Column::new(name.into(), values))
            .collect(),
    )
}
