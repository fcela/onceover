//! Native Python bindings for conditional anomaly scoring with Paddock.

mod scoring;

use std::path::PathBuf;
use std::sync::Mutex;

use paddock_engine::tabular::Tabular;
use paddock_models::kumo::{KumoConfig, Task};
use pyo3::exceptions::{PyRuntimeError, PyValueError};
use pyo3::prelude::*;
use pyo3_polars::PyDataFrame;
use tokio::runtime::{Builder, Runtime};

#[pyclass(module = "onceover_kumo")]
struct KumoModel {
    // Keep fit, query and release together on this model's worker.
    model: Mutex<Tabular>,
    runtime: Runtime,
}

#[pymethods]
impl KumoModel {
    /// Load a local Paddock Kumo Tabular regression checkpoint.
    #[new]
    #[pyo3(signature = (model_path, *, gpu=0, kernel_pack=None))]
    fn new(
        py: Python<'_>,
        model_path: PathBuf,
        gpu: usize,
        kernel_pack: Option<PathBuf>,
    ) -> PyResult<Self> {
        py.detach(move || {
            let config = KumoConfig::read(&model_path)
                .map_err(|err| PyValueError::new_err(err.to_string()))?;
            if config.task != Task::Regression {
                return Err(PyValueError::new_err(
                    "KumoModel requires a regression checkpoint",
                ));
            }
            let runtime = Builder::new_current_thread()
                .build()
                .map_err(|err| PyRuntimeError::new_err(err.to_string()))?;
            let model = load(model_path, gpu, kernel_pack)?;
            Ok(Self {
                model: Mutex::new(model),
                runtime,
            })
        })
    }

    /// Rank held-out rows by how far the observed target exceeds its predicted interval.
    #[pyo3(signature = (df, *, target, features, alpha=0.05, seed=0, context_rows=512, calibration_rows=512, max_score_rows=4096, num_estimators=4))]
    #[allow(clippy::too_many_arguments)]
    fn anomalies(
        &self,
        py: Python<'_>,
        df: &Bound<'_, PyAny>,
        target: &str,
        features: Vec<String>,
        alpha: f64,
        seed: u64,
        context_rows: usize,
        calibration_rows: usize,
        max_score_rows: usize,
        num_estimators: usize,
    ) -> PyResult<PyDataFrame> {
        let selected = scoring::selected_columns(target, &features)?;
        let df = df.get_item(selected)?.extract::<PyDataFrame>()?;
        let options = scoring::Options {
            alpha,
            seed,
            context_rows,
            calibration_rows,
            max_score_rows,
            num_estimators,
        };
        py.detach(|| {
            let prepared = scoring::prepare(&df.0, target, &features, &options)?;
            let model = self
                .model
                .lock()
                .map_err(|_| PyRuntimeError::new_err("Kumo model lock was poisoned"))?;
            let scores = self
                .runtime
                .block_on(scoring::predict(&model, prepared, &options))?;
            drop(model);
            scoring::to_frame(&scores, options.alpha)
                .map(PyDataFrame)
                .map_err(scoring::polars_error)
        })
    }
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn load(path: PathBuf, gpu: usize, kernel_pack: Option<PathBuf>) -> PyResult<Tabular> {
    if gpu != 0 || kernel_pack.is_some() {
        return Err(PyValueError::new_err(
            "gpu and kernel_pack are CUDA options",
        ));
    }
    Tabular::spawn(move || paddock_metal::Kumo::load(&path, None).map_err(|err| err.to_string()))
        .map_err(PyRuntimeError::new_err)
}

#[cfg(any(
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ),
    all(target_os = "windows", target_arch = "x86_64")
))]
fn load(path: PathBuf, gpu: usize, kernel_pack: Option<PathBuf>) -> PyResult<Tabular> {
    use std::sync::Arc;

    use paddock_engine::{gpu::GpuExecutor, gpu_model::kumo::GpuKumo};

    let pack = kernel_pack.ok_or_else(|| {
        PyValueError::new_err("CUDA requires kernel_pack pointing to a Paddock CUDA kernel library")
    })?;
    Tabular::spawn(move || {
        let executor = GpuExecutor::with_pack(gpu, Some(&pack)).map_err(|err| err.to_string())?;
        GpuKumo::load(Arc::new(executor), &path).map_err(|err| err.to_string())
    })
    .map_err(PyRuntimeError::new_err)
}

#[cfg(not(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ),
    all(target_os = "windows", target_arch = "x86_64")
)))]
fn load(_path: PathBuf, _gpu: usize, _kernel_pack: Option<PathBuf>) -> PyResult<Tabular> {
    Err(PyRuntimeError::new_err(
        "Paddock Kumo requires Apple Silicon or a supported NVIDIA CUDA system",
    ))
}

#[pymodule]
fn _native(module: &Bound<'_, PyModule>) -> PyResult<()> {
    module.add_class::<KumoModel>()
}
