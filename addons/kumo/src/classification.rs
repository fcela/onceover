//! Classification predictions for query rows given a labeled context table.

use paddock_engine::tabular::{Operation, Tabular};
use paddock_models::kumo::recipe::{Cell, MAX_ESTIMATORS, RawTable};
use polars::prelude::*;
use pyo3::PyResult;
use pyo3::exceptions::{PyRuntimeError, PyValueError};

use crate::cpu::CpuKumo;
use crate::prediction::{cells, label_columns};
use crate::scoring::polars_error;

const MAX_CONTEXT: usize = 4096;
const MAX_QUERY: usize = 1024;
const MAX_CELLS: usize = 131_072;
const CONTEXT_ID: &str = "onceover-classification";

pub(crate) struct Prepared {
    pub(crate) context: RawTable,
    pub(crate) query: Vec<Vec<Cell>>,
    pub(crate) batch_rows: usize,
}

pub(crate) fn prepare(
    context: &DataFrame,
    query: &DataFrame,
    target: &str,
    features: &[String],
    num_estimators: usize,
) -> PyResult<Prepared> {
    if !(1..=MAX_ESTIMATORS).contains(&num_estimators) {
        return Err(PyValueError::new_err(format!(
            "num_estimators must be 1–{MAX_ESTIMATORS}"
        )));
    }
    super::scoring::selected_columns(target, features)?;
    let labels = label_columns(context, features)?;
    // Classification labels are normalized to strings so integer, boolean,
    // and categorical columns share one stable output representation.
    let target_column = context.column(target).map_err(polars_error)?;
    let target_dtype = target_column.dtype();
    if !matches!(
        target_dtype,
        DataType::String | DataType::Boolean | DataType::Categorical(..) | DataType::Enum(..)
    ) && !target_dtype.is_integer()
    {
        return Err(PyValueError::new_err(
            "classification target must be a string, integer, boolean or categorical column",
        ));
    }
    let target_column = target_column
        .cast(&DataType::String)
        .map_err(polars_error)?;
    let target_values = target_column.str().map_err(polars_error)?;
    let keep = target_values
        .iter()
        .map(|value| value.is_some())
        .collect::<BooleanChunked>();
    let context = context.filter(&keep).map_err(polars_error)?;
    let target_values = context
        .column(target)
        .map_err(polars_error)?
        .cast(&DataType::String)
        .map_err(polars_error)?;
    let targets = target_values
        .str()
        .map_err(polars_error)?
        .iter()
        .flatten()
        .map(|value| Cell::Text(value.to_owned()))
        .collect::<Vec<_>>();

    let class_count = targets
        .iter()
        .filter_map(|value| match value {
            Cell::Text(value) => Some(value.as_str()),
            _ => None,
        })
        .collect::<std::collections::HashSet<_>>()
        .len();

    if targets.len() < 2 {
        return Err(PyValueError::new_err(
            "the context needs at least two rows with a non-null target",
        ));
    }
    if class_count < 2 {
        return Err(PyValueError::new_err(
            "the context target must contain at least two classes",
        ));
    }
    let cell_row_limit = MAX_CELLS / features.len();
    let context_limit = MAX_CONTEXT.min(cell_row_limit.saturating_sub(1));
    if targets.len() > context_limit {
        return Err(PyValueError::new_err(format!(
            "the context has {} rows with a non-null target; with {} features at most {context_limit} fit",
            targets.len(),
            features.len()
        )));
    }
    let query_cells = cells(query, features, &labels)?;
    let context_cells = cells(&context, features, &labels)?;
    let batch_rows = MAX_QUERY.min(cell_row_limit.saturating_sub(context.height()));
    if batch_rows == 0 {
        return Err(PyValueError::new_err(
            "context leaves no room for query rows",
        ));
    }
    Ok(Prepared {
        context: RawTable {
            context: context_cells,
            targets,
            categorical: labels,
        },
        query: query_cells,
        batch_rows,
    })
}

pub(crate) async fn predict_raw(
    model: &Tabular,
    input: Prepared,
    num_estimators: usize,
    seed: u64,
) -> PyResult<(Vec<String>, Vec<Vec<f64>>)> {
    let fit = model
        .recipe(Operation::Fit {
            id: CONTEXT_ID.into(),
            table: input.context,
            estimators: num_estimators,
            seed,
        })
        .await
        .map_err(|err| PyRuntimeError::new_err(err.to_string()))?;
    let classes = fit.classes;
    let predicted = query(model, input.query, input.batch_rows, &classes).await;
    let released = model
        .recipe(Operation::Release {
            id: CONTEXT_ID.into(),
        })
        .await;
    let predicted = predicted?;
    released.map_err(|err| PyRuntimeError::new_err(err.to_string()))?;
    if classes.is_empty() {
        return Err(PyRuntimeError::new_err(
            "Kumo returned no classification labels",
        ));
    }
    let labels = extract_labels(&classes).map_err(polars_error)?;
    Ok((labels, predicted))
}

pub(crate) async fn predict(
    model: &Tabular,
    input: Prepared,
    num_estimators: usize,
    seed: u64,
) -> PyResult<DataFrame> {
    let (labels, predicted) = predict_raw(model, input, num_estimators, seed).await?;
    to_frame_from_labels(predicted, labels).map_err(polars_error)
}

async fn query(
    model: &Tabular,
    rows: Vec<Vec<Cell>>,
    batch_rows: usize,
    classes: &[Cell],
) -> PyResult<Vec<Vec<f64>>> {
    let mut probabilities = (0..classes.len())
        .map(|_| Vec::with_capacity(rows.len()))
        .collect::<Vec<_>>();
    let mut rows = rows.into_iter();
    while rows.len() > 0 {
        let count = rows.len().min(batch_rows);
        let batch = rows.by_ref().take(count).collect();
        let result = model
            .recipe(Operation::Query {
                id: CONTEXT_ID.into(),
                query: batch,
            })
            .await
            .map_err(|err| PyRuntimeError::new_err(err.to_string()))?;
        append_logits(
            &mut probabilities,
            &result.output.values,
            count,
            classes.len(),
        )?;
    }
    Ok(probabilities)
}

pub(crate) fn predict_cpu_raw(
    model: &mut CpuKumo,
    input: Prepared,
    num_estimators: usize,
    seed: u64,
) -> PyResult<(Vec<String>, Vec<Vec<f64>>)> {
    let fitted = model
        .fit_recipe(&input.context, num_estimators, seed)
        .map_err(PyRuntimeError::new_err)?;
    let classes = fitted.classes();
    if classes.is_empty() {
        return Err(PyRuntimeError::new_err(
            "Kumo returned no classification labels",
        ));
    }
    let (rows, indices) = crate::scoring::deduplicate_rows(input.query);
    let mut probabilities = (0..classes.len())
        .map(|_| Vec::with_capacity(rows.len()))
        .collect::<Vec<_>>();
    for batch in rows.chunks(input.batch_rows) {
        let logits = model
            .query_full_recipe(&fitted, batch)
            .map_err(PyRuntimeError::new_err)?;
        append_logits(&mut probabilities, &logits, batch.len(), classes.len())?;
    }
    let labels = extract_labels(classes).map_err(polars_error)?;
    Ok((
        labels,
        crate::prediction::restore_query_order(probabilities, indices),
    ))
}

pub(crate) fn predict_cpu(
    model: &mut CpuKumo,
    input: Prepared,
    num_estimators: usize,
    seed: u64,
) -> PyResult<DataFrame> {
    let (labels, probabilities) = predict_cpu_raw(model, input, num_estimators, seed)?;
    to_frame_from_labels(probabilities, labels).map_err(polars_error)
}

fn append_logits(
    columns: &mut [Vec<f64>],
    logits: &[f32],
    rows: usize,
    classes: usize,
) -> PyResult<()> {
    let width = classes.max(10);
    if logits.len() != rows * width {
        return Err(PyRuntimeError::new_err(
            "unexpected Kumo classification output shape",
        ));
    }
    for row in logits.chunks_exact(width) {
        let scores = &row[..classes];
        if scores.iter().any(|score| !score.is_finite()) {
            return Err(PyRuntimeError::new_err(
                "invalid Kumo classification logits",
            ));
        }
        let max = scores.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        let mut total = 0.0;
        for (column, &score) in columns.iter_mut().zip(scores) {
            let value = (f64::from(score) - f64::from(max)).exp();
            column.push(value);
            total += value;
        }
        for column in &mut *columns {
            *column.last_mut().expect("probability just appended") /= total;
        }
    }
    Ok(())
}

fn extract_labels(classes: &[Cell]) -> PolarsResult<Vec<String>> {
    classes
        .iter()
        .map(|class| match class {
            Cell::Text(value) => Ok(value.clone()),
            _ => Err(PolarsError::ComputeError(
                "classification labels must be strings".into(),
            )),
        })
        .collect()
}

fn to_frame_from_labels(columns: Vec<Vec<f64>>, labels: Vec<String>) -> PolarsResult<DataFrame> {
    let rows = columns.first().map_or(0, Vec::len);
    let predicted = (0..rows)
        .map(|row| {
            let best = columns
                .iter()
                .enumerate()
                .max_by(|(_, a), (_, b)| a[row].total_cmp(&b[row]))
                .map_or(0, |(index, _)| index);
            labels[best].clone()
        })
        .collect::<Vec<_>>();
    let mut output = vec![Column::new("predicted_label".into(), predicted)];
    output.extend(
        labels
            .into_iter()
            .zip(columns)
            .map(|(label, values)| Column::new(format!("probability::{label}").into(), values)),
    );
    DataFrame::new_infer_height(output)
}
