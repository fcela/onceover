use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};

use paddock_engine::tabular::{Operation, Tabular};
use paddock_models::kumo::recipe::{Cell, MAX_ESTIMATORS, RawTable};
use polars::prelude::*;
use pyo3::exceptions::{PyRuntimeError, PyValueError};
use pyo3::{PyErr, PyResult};
use rand::SeedableRng;
use rand::seq::{IteratorRandom, SliceRandom};
use rand_chacha::ChaCha8Rng;

use crate::cpu::CpuKumo;
use crate::cpu::recipe::{QUANTILES, SCORE_QUANTILES};

const MAX_CONTEXT: usize = 4096;
const MAX_QUERY: usize = 1024;
const MAX_COLUMNS: usize = 500;
const MAX_CELLS: usize = 131_072;
const CONTEXT_ID: &str = "onceover";

pub(crate) struct Options {
    pub alpha: f64,
    pub seed: u64,
    pub context_rows: usize,
    pub calibration_rows: usize,
    pub max_score_rows: usize,
    pub num_estimators: usize,
}

#[derive(Clone, Copy)]
pub(crate) struct Observation {
    pub(crate) row: IdxSize,
    pub(crate) value: f64,
}

pub(crate) struct Prepared {
    context: RawTable,
    query: Vec<Vec<Cell>>,
    observed: Vec<Observation>,
    calibration_rows: usize,
    batch_rows: usize,
}

pub(crate) struct Score {
    observed: Observation,
    median: f64,
    lower: f64,
    upper: f64,
    distance: f64,
    tail: f64,
}

pub(crate) fn polars_error(error: PolarsError) -> PyErr {
    PyValueError::new_err(error.to_string())
}

pub(crate) fn selected_columns<'a>(
    target: &'a str,
    features: &'a [String],
) -> PyResult<Vec<&'a str>> {
    if !(1..=MAX_COLUMNS).contains(&features.len()) {
        return Err(PyValueError::new_err(format!(
            "select 1–{MAX_COLUMNS} features"
        )));
    }
    let mut columns = Vec::with_capacity(features.len() + 1);
    let mut unique = HashSet::from([target]);
    columns.push(target);
    for name in features {
        if !unique.insert(name.as_str()) {
            return Err(PyValueError::new_err(format!(
                "feature {name:?} repeats a feature or the target"
            )));
        }
        columns.push(name);
    }
    Ok(columns)
}

pub(crate) fn prepare(
    frame: &DataFrame,
    target: &str,
    features: &[String],
    options: &Options,
) -> PyResult<Prepared> {
    if !(0.0 < options.alpha && options.alpha < 1.0) {
        return Err(PyValueError::new_err("alpha must be between 0 and 1"));
    }
    if !(2..=MAX_CONTEXT).contains(&options.context_rows)
        || options.calibration_rows == 0
        || options.max_score_rows == 0
        || !(1..=MAX_ESTIMATORS).contains(&options.num_estimators)
    {
        return Err(PyValueError::new_err(format!(
            "context_rows must be 2–{MAX_CONTEXT}, calibration_rows and max_score_rows must be positive, and num_estimators must be 1–{MAX_ESTIMATORS}"
        )));
    }
    let columns = features
        .iter()
        .map(|name| {
            let column = frame.column(name).map_err(polars_error)?;
            let categorical = match column.dtype() {
                DataType::Boolean | DataType::String | DataType::Categorical(..) | DataType::Enum(..) => true,
                dtype if dtype.is_primitive_numeric() || *dtype == DataType::Null => false,
                dtype => return Err(PyValueError::new_err(format!(
                    "feature {name:?} has unsupported dtype {dtype}; use numeric, boolean or categorical values"
                ))),
            };
            Ok((column, categorical))
        })
        .collect::<PyResult<Vec<_>>>()?;

    let target = frame.column(target).map_err(polars_error)?;
    if !target.dtype().is_primitive_numeric() {
        return Err(PyValueError::new_err("target must be a numeric column"));
    }
    let target = target.cast(&DataType::Float64).map_err(polars_error)?;
    let cell_row_limit = MAX_CELLS / columns.len();
    let context_limit = options.context_rows.min(cell_row_limit / 2);
    let sample_limit = context_limit
        .saturating_add(options.calibration_rows)
        .saturating_add(options.max_score_rows)
        .min(frame.height());
    let mut rng = ChaCha8Rng::seed_from_u64(options.seed);
    let mut eligible = 0;
    let mut observed = target
        .f64()
        .map_err(polars_error)?
        .iter()
        .enumerate()
        .filter_map(|(row, value)| {
            let value = value.filter(|value| value.is_finite())?;
            Some(Observation {
                row: row as IdxSize,
                value,
            })
        })
        .inspect(|_| eligible += 1)
        .sample(&mut rng, sample_limit);

    let context_rows = context_limit.min(eligible / 2);
    let calibration_rows = options.calibration_rows.min(eligible / 4);
    if context_rows < 2 || calibration_rows == 0 {
        return Err(PyValueError::new_err(
            "at least four finite target rows are required",
        ));
    }
    if 1.0 / (calibration_rows + 1) as f64 > options.alpha {
        return Err(PyValueError::new_err(format!(
            "{calibration_rows} calibration rows cannot resolve alpha {}; use more rows or a larger alpha",
            options.alpha
        )));
    }
    let scored_rows = options
        .max_score_rows
        .min(eligible - context_rows - calibration_rows);
    observed.shuffle(&mut rng);
    observed.truncate(context_rows + calibration_rows + scored_rows);

    let indices = IdxCa::from_vec("row".into(), observed.iter().map(|obs| obs.row).collect());
    let mut rows = (0..observed.len())
        .map(|_| Vec::with_capacity(columns.len()))
        .collect::<Vec<_>>();
    for (column, categorical) in &columns {
        let picked = column.take(&indices).map_err(polars_error)?;
        if *categorical {
            let strings = picked.cast(&DataType::String).map_err(polars_error)?;
            for (row, value) in rows
                .iter_mut()
                .zip(strings.str().map_err(polars_error)?.iter())
            {
                row.push(value.map_or(Cell::Missing, |text| Cell::Text(text.to_string())));
            }
        } else {
            let numeric = picked.cast(&DataType::Float64).map_err(polars_error)?;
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

    let query = rows.split_off(context_rows);
    let query_observed = observed.split_off(context_rows);
    Ok(Prepared {
        context: RawTable {
            context: rows,
            targets: observed.iter().map(|obs| Cell::Number(obs.value)).collect(),
            categorical: columns
                .iter()
                .map(|(_, categorical)| *categorical)
                .collect(),
        },
        query,
        observed: query_observed,
        calibration_rows,
        batch_rows: MAX_QUERY.min(cell_row_limit - context_rows),
    })
}

pub(crate) async fn predict(
    model: &Tabular,
    input: Prepared,
    options: &Options,
) -> PyResult<Vec<Score>> {
    model
        .recipe(Operation::Fit {
            id: CONTEXT_ID.into(),
            table: input.context,
            estimators: options.num_estimators,
            seed: options.seed,
        })
        .await
        .map_err(|err| PyRuntimeError::new_err(err.to_string()))?;

    let scored = query(
        model,
        CONTEXT_ID,
        input.query,
        &input.observed,
        input.batch_rows,
    )
    .await;
    let released = model
        .recipe(Operation::Release {
            id: CONTEXT_ID.into(),
        })
        .await;
    let scores = scored?;
    released.map_err(|err| PyRuntimeError::new_err(err.to_string()))?;
    Ok(calibrate(scores, input.calibration_rows))
}

pub(crate) fn predict_cpu(
    model: &mut CpuKumo,
    input: Prepared,
    options: &Options,
) -> PyResult<Vec<Score>> {
    let fitted = model
        .fit_recipe(&input.context, options.num_estimators, options.seed)
        .map_err(PyRuntimeError::new_err)?;
    let scores = query_cpu(
        model,
        &fitted,
        input.query,
        &input.observed,
        input.batch_rows,
    )?;
    Ok(calibrate(scores, input.calibration_rows))
}

pub(crate) fn query_cpu(
    model: &mut CpuKumo,
    fitted: &crate::cpu::recipe::FittedContext,
    rows: Vec<Vec<Cell>>,
    observed: &[Observation],
    batch_rows: usize,
) -> PyResult<Vec<Score>> {
    let (queries, indices) = deduplicate_rows(rows);
    let mut predictions = Vec::with_capacity(queries.len());
    for batch in queries.chunks(batch_rows) {
        predictions.extend(
            model
                .query_recipe(fitted, batch)
                .map_err(PyRuntimeError::new_err)?,
        );
    }
    let quantiles = observed.iter().enumerate().map(|(position, _)| {
        predictions[indices
            .as_ref()
            .map_or(position, |indices| indices[position])]
    });
    let mut scores = Vec::with_capacity(observed.len());
    append_scores(&mut scores, observed, quantiles)?;
    Ok(scores)
}

fn calibrate(mut scores: Vec<Score>, calibration_rows: usize) -> Vec<Score> {
    let mut calibration = scores
        .drain(..calibration_rows)
        .map(|score| score.distance)
        .collect::<Vec<_>>();
    calibration.sort_by(f64::total_cmp);
    apply_calibration(scores, &calibration)
}

pub(crate) fn calibration_distances(scores: Vec<Score>) -> Vec<f64> {
    let mut calibration: Vec<_> = scores.into_iter().map(|score| score.distance).collect();
    calibration.sort_by(f64::total_cmp);
    calibration
}

pub(crate) fn apply_calibration(mut scores: Vec<Score>, calibration: &[f64]) -> Vec<Score> {
    for score in &mut scores {
        let more_extreme =
            calibration.len() - calibration.partition_point(|distance| *distance < score.distance);
        score.tail = (more_extreme + 1) as f64 / (calibration.len() + 1) as f64;
    }
    scores.sort_by(|a, b| {
        b.distance
            .total_cmp(&a.distance)
            .then(a.observed.row.cmp(&b.observed.row))
    });
    scores
}

pub(crate) async fn query(
    model: &Tabular,
    id: &str,
    rows: Vec<Vec<Cell>>,
    observed: &[Observation],
    batch_rows: usize,
) -> PyResult<Vec<Score>> {
    let mut scores = Vec::with_capacity(observed.len());
    let mut rows = rows.into_iter();
    for batch in observed.chunks(batch_rows) {
        let result = model
            .recipe(Operation::Query {
                id: id.into(),
                query: rows.by_ref().take(batch.len()).collect(),
            })
            .await
            .map_err(|err| PyRuntimeError::new_err(err.to_string()))?;
        let quantiles = result.output.values;
        if quantiles.len() != batch.len() * QUANTILES {
            return Err(PyRuntimeError::new_err(
                "unexpected Kumo regression output shape",
            ));
        }
        let selected = quantiles
            .chunks_exact(QUANTILES)
            .map(|values| SCORE_QUANTILES.map(|index| values[index]));
        append_scores(&mut scores, batch, selected)?;
    }
    Ok(scores)
}

fn append_scores(
    scores: &mut Vec<Score>,
    batch: &[Observation],
    quantiles: impl IntoIterator<Item = [f32; 3]>,
) -> PyResult<()> {
    for (&observed, values) in batch.iter().zip(quantiles) {
        let [lower, median, upper] = values.map(f64::from);
        if !(lower.is_finite() && upper.is_finite() && lower <= median && median <= upper) {
            return Err(PyRuntimeError::new_err("invalid Kumo regression quantiles"));
        }
        scores.push(Score {
            observed,
            median,
            lower,
            upper,
            distance: (lower - observed.value)
                .max(observed.value - upper)
                .max(0.0),
            tail: 1.0,
        });
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct FeatureRow<'a>(&'a [Cell]);

impl PartialEq for FeatureRow<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.0.len() == other.0.len()
            && self.0.iter().zip(other.0).all(|(a, b)| match (a, b) {
                (Cell::Number(x), Cell::Number(y)) => x.to_bits() == y.to_bits(),
                _ => a == b,
            })
    }
}
impl Eq for FeatureRow<'_> {}

impl Hash for FeatureRow<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        for cell in self.0 {
            std::mem::discriminant(cell).hash(state);
            match cell {
                Cell::Number(v) => v.to_bits().hash(state),
                Cell::Text(v) => v.hash(state),
                Cell::Boolean(v) => v.hash(state),
                Cell::Missing => (),
            }
        }
    }
}

// Query rows attend independently to the same fitted context. Repeat the
// prediction for equal features, keeping each observation for calibration.
pub(crate) fn deduplicate_rows(rows: Vec<Vec<Cell>>) -> (Vec<Vec<Cell>>, Option<Vec<usize>>) {
    let mut seen = HashMap::with_capacity(rows.len());
    let indices: Vec<_> = rows
        .iter()
        .map(|row| {
            let next = seen.len();
            *seen.entry(FeatureRow(row)).or_insert(next)
        })
        .collect();
    if seen.len() == rows.len() {
        return (rows, None);
    }
    let mut unique = Vec::with_capacity(seen.len());
    drop(seen);
    for (row, &index) in rows.into_iter().zip(&indices) {
        if index == unique.len() {
            unique.push(row);
        }
    }
    (unique, Some(indices))
}

pub(crate) fn to_frame(scores: &[Score], alpha: f64) -> PolarsResult<DataFrame> {
    DataFrame::new_infer_height(vec![
        Column::new(
            "__row".into(),
            scores.iter().map(|s| s.observed.row).collect::<Vec<_>>(),
        ),
        Column::new(
            "observed".into(),
            scores.iter().map(|s| s.observed.value).collect::<Vec<_>>(),
        ),
        Column::new(
            "predicted_median".into(),
            scores.iter().map(|s| s.median).collect::<Vec<_>>(),
        ),
        Column::new(
            "predicted_q05".into(),
            scores.iter().map(|s| s.lower).collect::<Vec<_>>(),
        ),
        Column::new(
            "predicted_q95".into(),
            scores.iter().map(|s| s.upper).collect::<Vec<_>>(),
        ),
        Column::new(
            "score".into(),
            scores.iter().map(|s| s.distance).collect::<Vec<_>>(),
        ),
        Column::new(
            "calibration_tail".into(),
            scores.iter().map(|s| s.tail).collect::<Vec<_>>(),
        ),
        Column::new(
            "is_anomaly".into(),
            scores.iter().map(|s| s.tail <= alpha).collect::<Vec<_>>(),
        ),
    ])
}

#[cfg(test)]
mod tests {
    use super::deduplicate_rows;
    use paddock_models::kumo::recipe::Cell;

    #[test]
    fn repeated_rows_reuse_only_bitwise_identical_features_in_first_seen_order() {
        let rows = vec![
            vec![Cell::Number(1.0), Cell::Text("a".into())],
            vec![Cell::Number(-0.0), Cell::Missing],
            vec![Cell::Number(1.0), Cell::Text("a".into())],
            vec![Cell::Number(0.0), Cell::Missing],
            vec![Cell::Number(1.0), Cell::Text("b".into())],
        ];

        let (unique, indices) = deduplicate_rows(rows);

        assert_eq!(indices.unwrap(), [0, 1, 0, 2, 3]);
        assert_eq!(unique.len(), 4);
        assert_eq!(unique[0], [Cell::Number(1.0), Cell::Text("a".into())]);
    }
}
