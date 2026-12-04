//! Reuse a fitted regression context across prediction batches.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use paddock_engine::tabular::{Error, Operation};
use paddock_models::kumo::recipe::Cell;
use polars::prelude::*;
use pyo3::exceptions::PyRuntimeError;
use pyo3::prelude::*;
use pyo3_polars::PyDataFrame;

use crate::cpu::recipe::FittedContext;
use crate::prediction::{self, cells, level_index, prepare_context};
use crate::scoring::polars_error;
use crate::{Engine, Inference};

enum Fit {
    Cpu(FittedContext),
    Gpu(String),
}

#[pyclass(module = "onceover_kumo")]
pub(crate) struct KumoFitted {
    engine: Arc<Engine>,
    fitted: Mutex<Option<Fit>>,
    target: String,
    features: Vec<String>,
    labels: Vec<bool>,
    batch_rows: usize,
}

impl KumoFitted {
    pub(crate) fn fit(
        engine: Arc<Engine>,
        context: &DataFrame,
        target: &str,
        features: Vec<String>,
        num_estimators: usize,
        seed: u64,
    ) -> PyResult<Self> {
        let (context, batch_rows) = prepare_context(context, target, &features, num_estimators)?;
        let labels = context.categorical.clone();
        let fitted = {
            let mut model = engine
                .model
                .lock()
                .map_err(|_| PyRuntimeError::new_err("Kumo model lock was poisoned"))?;
            match &mut *model {
                Inference::Cpu(cpu) => Fit::Cpu(
                    cpu.fit_recipe(&context, num_estimators, seed)
                        .map_err(PyRuntimeError::new_err)?,
                ),
                Inference::Gpu(gpu) => {
                    static NEXT_FIT: AtomicU64 = AtomicU64::new(0);
                    let id = format!("onceover-fit-{}", NEXT_FIT.fetch_add(1, Ordering::Relaxed));
                    engine
                        .runtime
                        .block_on(gpu.recipe(Operation::Fit {
                            id: id.clone(),
                            table: context,
                            estimators: num_estimators,
                            seed,
                        }))
                        .map_err(|error| PyRuntimeError::new_err(error.to_string()))?;
                    Fit::Gpu(id)
                }
            }
        };
        Ok(Self {
            engine,
            fitted: Mutex::new(Some(fitted)),
            target: target.to_owned(),
            features,
            labels,
            batch_rows,
        })
    }

    pub(crate) fn target_name(&self) -> &str {
        &self.target
    }

    pub(crate) fn feature_names(&self) -> &[String] {
        &self.features
    }

    pub(crate) fn label_flags(&self) -> &[bool] {
        &self.labels
    }

    pub(crate) fn query(&self, rows: Vec<Vec<Cell>>, levels: &[usize]) -> PyResult<Vec<Vec<f64>>> {
        let fitted = self
            .fitted
            .lock()
            .map_err(|_| PyRuntimeError::new_err("Kumo fitted context lock was poisoned"))?;
        let fitted = fitted
            .as_ref()
            .ok_or_else(|| PyRuntimeError::new_err("Kumo fitted context is closed"))?;
        let mut model = self
            .engine
            .model
            .lock()
            .map_err(|_| PyRuntimeError::new_err("Kumo model lock was poisoned"))?;
        match (&mut *model, fitted) {
            (Inference::Cpu(cpu), Fit::Cpu(context)) => {
                query_cpu(cpu, context, rows, self.batch_rows, levels)
            }
            (Inference::Gpu(gpu), Fit::Gpu(id)) => {
                self.engine
                    .runtime
                    .block_on(query_gpu(gpu, id, rows, self.batch_rows, levels))
            }
            _ => Err(PyRuntimeError::new_err(
                "Kumo fitted context backend changed",
            )),
        }
    }

    fn release(&self) -> PyResult<()> {
        let fitted = self
            .fitted
            .lock()
            .map_err(|_| PyRuntimeError::new_err("Kumo fitted context lock was poisoned"))?
            .take();
        if let Some(Fit::Gpu(id)) = fitted {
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
impl KumoFitted {
    /// Predict query rows from the fitted context.
    #[pyo3(signature = (query, *, quantiles=Vec::new()))]
    fn predict(
        &self,
        py: Python<'_>,
        query: &Bound<'_, PyAny>,
        quantiles: Vec<f64>,
    ) -> PyResult<PyDataFrame> {
        let levels = quantiles
            .iter()
            .map(|&level| level_index(level))
            .collect::<PyResult<Vec<_>>>()?;
        let selected: Vec<&str> = self.features.iter().map(String::as_str).collect();
        let query = query.get_item(selected)?.extract::<PyDataFrame>()?;
        py.detach(|| {
            let rows = cells(&query.0, &self.features, &self.labels)?;
            let columns = self.query(rows, &levels)?;
            prediction::to_frame(columns, &quantiles)
                .map(PyDataFrame)
                .map_err(polars_error)
        })
    }

    /// Target column name used to fit this context.
    #[getter]
    fn target(&self) -> &str {
        &self.target
    }

    /// Feature column names used to fit this context.
    #[getter]
    fn features(&self) -> Vec<String> {
        self.features.clone()
    }

    /// Run a one-at-a-time (OAT) / ICE experimental design across all fitted features.
    #[pyo3(signature = (baseline, *, context=None, grid_size=7, quantiles=None))]
    fn sensitivity(
        &self,
        py: Python<'_>,
        baseline: &Bound<'_, PyAny>,
        context: Option<&Bound<'_, PyAny>>,
        grid_size: usize,
        quantiles: Option<Vec<f64>>,
    ) -> PyResult<crate::causal::SensitivityReport> {
        crate::causal::inspect_fitted_impl(self, py, baseline, context, grid_size, quantiles)
    }

    /// Evaluate a single-factor or multi-factor interventional experimental design on the fitted model.
    #[pyo3(signature = (baseline, interventions, *, quantiles=None))]
    fn intervene(
        &self,
        py: Python<'_>,
        baseline: &Bound<'_, PyAny>,
        interventions: &Bound<'_, PyAny>,
        quantiles: Option<Vec<f64>>,
    ) -> PyResult<PyDataFrame> {
        crate::causal::intervene_fitted_impl(self, py, baseline, interventions, quantiles)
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

impl Drop for KumoFitted {
    fn drop(&mut self) {
        if tokio::runtime::Handle::try_current().is_err() {
            let _ = self.release();
        }
    }
}

fn query_cpu(
    cpu: &mut crate::cpu::CpuKumo,
    context: &FittedContext,
    rows: Vec<Vec<Cell>>,
    batch_rows: usize,
    levels: &[usize],
) -> PyResult<Vec<Vec<f64>>> {
    let (rows, indices) = crate::scoring::deduplicate_rows(rows);
    let mut columns = (0..=levels.len())
        .map(|_| Vec::with_capacity(rows.len()))
        .collect::<Vec<_>>();
    for batch in rows.chunks(batch_rows) {
        let quantiles = cpu
            .query_full_recipe(context, batch)
            .map_err(PyRuntimeError::new_err)?;
        prediction::append_batch(&mut columns, &quantiles, batch.len(), levels)?;
    }
    Ok(prediction::restore_query_order(columns, indices))
}

async fn query_gpu(
    model: &paddock_engine::tabular::Tabular,
    id: &str,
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
                id: id.to_owned(),
                query: batch,
            })
            .await
            .map_err(|err| PyRuntimeError::new_err(err.to_string()))?;
        prediction::append_batch(&mut columns, &result.output.values, n, levels)?;
    }
    Ok(columns)
}
