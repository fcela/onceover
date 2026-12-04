//! Score successive batches with one fitted and calibrated regression model.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use paddock_engine::tabular::{Error, Operation};
use paddock_models::kumo::recipe::Cell;
use polars::prelude::*;
use pyo3::exceptions::{PyRuntimeError, PyValueError};
use pyo3::prelude::*;
use pyo3_polars::PyDataFrame;

use crate::cpu::recipe::FittedContext;
use crate::prediction::{cells, prepare_context};
use crate::scoring::{self, Observation, Score, polars_error};
use crate::{Engine, Inference};

enum ReferenceFit {
    Cpu(FittedContext),
    Gpu(String),
}

#[pyclass(module = "onceover_kumo")]
pub(crate) struct KumoReference {
    engine: Arc<Engine>,
    fitted: Mutex<Option<ReferenceFit>>,
    target: String,
    features: Vec<String>,
    labels: Vec<bool>,
    batch_rows: usize,
    calibration: Vec<f64>,
}

impl KumoReference {
    pub(crate) fn fit(
        engine: Arc<Engine>,
        context: &DataFrame,
        calibration: &DataFrame,
        target: &str,
        features: Vec<String>,
        estimators: usize,
        seed: u64,
    ) -> PyResult<Self> {
        let (context, batch_rows) = prepare_context(context, target, &features, estimators)?;
        let labels = context.categorical.clone();
        let (rows, observed) = observations(calibration, target, &features, &labels)?;
        if observed.is_empty() {
            return Err(PyValueError::new_err(
                "calibration needs at least one finite target",
            ));
        }

        let fitted = {
            let mut model = engine
                .model
                .lock()
                .map_err(|_| PyRuntimeError::new_err("Kumo model lock was poisoned"))?;
            match &mut *model {
                Inference::Cpu(cpu) => ReferenceFit::Cpu(
                    cpu.fit_recipe(&context, estimators, seed)
                        .map_err(PyRuntimeError::new_err)?,
                ),
                Inference::Gpu(gpu) => {
                    static NEXT_REFERENCE: AtomicU64 = AtomicU64::new(0);
                    let id = format!(
                        "onceover-reference-{}",
                        NEXT_REFERENCE.fetch_add(1, Ordering::Relaxed)
                    );
                    engine
                        .runtime
                        .block_on(gpu.recipe(Operation::Fit {
                            id: id.clone(),
                            table: context,
                            estimators,
                            seed,
                        }))
                        .map_err(|error| PyRuntimeError::new_err(error.to_string()))?;
                    ReferenceFit::Gpu(id)
                }
            }
        };
        let mut reference = Self {
            engine,
            fitted: Mutex::new(Some(fitted)),
            target: target.to_owned(),
            features,
            labels,
            batch_rows,
            calibration: Vec::new(),
        };
        reference.calibration =
            scoring::calibration_distances(reference.distances(rows, &observed)?);
        Ok(reference)
    }

    fn distances(&self, rows: Vec<Vec<Cell>>, observed: &[Observation]) -> PyResult<Vec<Score>> {
        let fitted = self
            .fitted
            .lock()
            .map_err(|_| PyRuntimeError::new_err("Kumo reference lock was poisoned"))?;
        let fitted = fitted
            .as_ref()
            .ok_or_else(|| PyRuntimeError::new_err("Kumo reference is closed"))?;
        let mut model = self
            .engine
            .model
            .lock()
            .map_err(|_| PyRuntimeError::new_err("Kumo model lock was poisoned"))?;
        match (&mut *model, fitted) {
            (Inference::Cpu(cpu), ReferenceFit::Cpu(context)) => {
                scoring::query_cpu(cpu, context, rows, observed, self.batch_rows)
            }
            (Inference::Gpu(gpu), ReferenceFit::Gpu(id)) => self
                .engine
                .runtime
                .block_on(scoring::query(gpu, id, rows, observed, self.batch_rows)),
            _ => Err(PyRuntimeError::new_err("Kumo reference backend changed")),
        }
    }

    fn release(&self) -> PyResult<()> {
        let fitted = self
            .fitted
            .lock()
            .map_err(|_| PyRuntimeError::new_err("Kumo reference lock was poisoned"))?
            .take();
        if let Some(ReferenceFit::Gpu(id)) = fitted {
            let model = self
                .engine
                .model
                .lock()
                .map_err(|_| PyRuntimeError::new_err("Kumo model lock was poisoned"))?;
            if let Inference::Gpu(gpu) = &*model {
                match self
                    .engine
                    .runtime
                    .block_on(gpu.recipe(Operation::Release { id }))
                {
                    Ok(_) | Err(Error::NotFound) => (),
                    Err(error) => return Err(PyRuntimeError::new_err(error.to_string())),
                }
            }
        }
        Ok(())
    }
}

#[pymethods]
impl KumoReference {
    #[getter]
    fn calibration_rows(&self) -> usize {
        self.calibration.len()
    }

    /// Score labeled rows against the fixed calibration scores.
    #[pyo3(signature = (df, *, alpha=0.05))]
    fn score(&self, py: Python<'_>, df: &Bound<'_, PyAny>, alpha: f64) -> PyResult<PyDataFrame> {
        if !(0.0 < alpha && alpha < 1.0) {
            return Err(PyValueError::new_err("alpha must be between 0 and 1"));
        }
        if 1.0 / (self.calibration.len() + 1) as f64 > alpha {
            return Err(PyValueError::new_err(format!(
                "{} calibration rows cannot resolve alpha {alpha}; use more rows or a larger alpha",
                self.calibration.len()
            )));
        }
        let selected = scoring::selected_columns(&self.target, &self.features)?;
        let df = df.get_item(selected)?.extract::<PyDataFrame>()?;
        py.detach(|| {
            let (rows, observed) = observations(&df.0, &self.target, &self.features, &self.labels)?;
            let scores = self.distances(rows, &observed)?;
            let scores = scoring::apply_calibration(scores, &self.calibration);
            scoring::to_frame(&scores, alpha)
                .map(PyDataFrame)
                .map_err(polars_error)
        })
    }

    /// Release the fitted context. Repeated calls are harmless.
    fn close(&self, py: Python<'_>) -> PyResult<()> {
        py.detach(|| self.release())
    }

    fn __enter__(slf: Py<Self>) -> Py<Self> {
        slf
    }

    fn __exit__(
        &self,
        py: Python<'_>,
        _ty: &Bound<'_, PyAny>,
        _value: &Bound<'_, PyAny>,
        _traceback: &Bound<'_, PyAny>,
    ) -> PyResult<()> {
        self.close(py)
    }
}

impl Drop for KumoReference {
    fn drop(&mut self) {
        if tokio::runtime::Handle::try_current().is_err() {
            let _ = self.release();
        }
    }
}

fn observations(
    frame: &DataFrame,
    target: &str,
    features: &[String],
    labels: &[bool],
) -> PyResult<(Vec<Vec<Cell>>, Vec<Observation>)> {
    let target = frame.column(target).map_err(polars_error)?;
    if !target.dtype().is_primitive_numeric() {
        return Err(PyValueError::new_err("target must be a numeric column"));
    }
    let target = target.cast(&DataType::Float64).map_err(polars_error)?;
    let mut keep = Vec::with_capacity(frame.height());
    let mut observed = Vec::new();
    for (row, value) in target.f64().map_err(polars_error)?.iter().enumerate() {
        let value = value.filter(|item| item.is_finite());
        keep.push(value.is_some());
        if let Some(value) = value {
            observed.push(Observation {
                row: row as IdxSize,
                value,
            });
        }
    }
    let rows = if observed.len() == frame.height() {
        cells(frame, features, labels)?
    } else {
        let keep = BooleanChunked::from_slice("finite_target".into(), &keep);
        cells(
            &frame.filter(&keep).map_err(polars_error)?,
            features,
            labels,
        )?
    };
    Ok((rows, observed))
}
