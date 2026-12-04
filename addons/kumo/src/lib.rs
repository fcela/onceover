//! Native Python bindings for Kumo prediction and conditional anomaly scoring with Paddock.

mod classification;
mod cpu;
mod fitted;
mod prediction;
mod reference;
mod scoring;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use paddock_engine::tabular::Tabular;
use paddock_models::kumo::{KumoConfig, Task};
use pyo3::exceptions::{PyRuntimeError, PyValueError};
use pyo3::prelude::*;
use pyo3_polars::PyDataFrame;
use tokio::runtime::{Builder, Runtime};

#[pyclass(module = "onceover_kumo")]
struct KumoModel {
    engine: Arc<Engine>,
    device: &'static str,
    task: Task,
}

struct Engine {
    // Serialize work across one model and all its fitted references.
    model: Mutex<Inference>,
    runtime: Runtime,
}

enum Inference {
    Cpu(Box<cpu::CpuKumo>),
    Gpu(Tabular),
}

#[pymethods]
impl KumoModel {
    /// Load a small Kumo checkpoint from a local file, a prepared
    /// Paddock directory, or the Hub cache.
    #[new]
    #[pyo3(signature = (model_path=None, *, gpu=0, kernel_pack=None, endpoint=None, device="auto", task="regression"))]
    fn new(
        py: Python<'_>,
        model_path: Option<PathBuf>,
        gpu: usize,
        kernel_pack: Option<PathBuf>,
        endpoint: Option<&str>,
        device: &str,
        task: &str,
    ) -> PyResult<Self> {
        let expected_task = match task {
            "regression" => Task::Regression,
            "classification" => Task::Classification,
            _ => {
                return Err(PyValueError::new_err(
                    "task must be 'regression' or 'classification'",
                ));
            }
        };
        if !matches!(device, "auto" | "cpu" | "metal" | "cuda") {
            return Err(PyValueError::new_err(
                "device must be 'auto', 'cpu', 'metal', or 'cuda'",
            ));
        }
        if device == "cpu" && (gpu != 0 || kernel_pack.is_some()) {
            return Err(PyValueError::new_err(
                "gpu and kernel_pack are CUDA options",
            ));
        }
        if matches!(device, "metal" | "cuda") && device != GPU_BACKEND {
            return Err(PyValueError::new_err(format!(
                "device {device:?} is unavailable on this platform"
            )));
        }
        let model_path = match model_path {
            Some(path) if !path.is_file() => path,
            local_file => py
                .import("onceover_kumo._checkpoint")?
                .call_method1("checkpoint_path", (endpoint, local_file, task))?
                .extract()?,
        };
        py.detach(move || {
            let config = KumoConfig::read(&model_path)
                .map_err(|err| PyValueError::new_err(err.to_string()))?;
            if config.task != expected_task {
                return Err(PyValueError::new_err(format!(
                    "KumoModel requires a {task} checkpoint"
                )));
            }
            let runtime = Builder::new_current_thread()
                .build()
                .map_err(|err| PyRuntimeError::new_err(err.to_string()))?;
            let (model, device) = load(model_path, gpu, kernel_pack, device)?;
            Ok(Self {
                engine: Arc::new(Engine {
                    model: Mutex::new(model),
                    runtime,
                }),
                device,
                task: expected_task,
            })
        })
    }

    #[getter]
    fn device(&self) -> &'static str {
        self.device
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
        self.require_regression()?;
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
            let mut model = self
                .engine
                .model
                .lock()
                .map_err(|_| PyRuntimeError::new_err("Kumo model lock was poisoned"))?;
            let scores = match &mut *model {
                Inference::Cpu(cpu) => scoring::predict_cpu(cpu, prepared, &options),
                Inference::Gpu(gpu) => self
                    .engine
                    .runtime
                    .block_on(scoring::predict(gpu, prepared, &options)),
            }?;
            drop(model);
            scoring::to_frame(&scores, options.alpha)
                .map(PyDataFrame)
                .map_err(scoring::polars_error)
        })
    }

    /// Predict the target for each query row from the context rows.
    ///
    /// The context (features and a numeric target) is fitted once and every
    /// query row is predicted from it. The result has one row per query row,
    /// in order: `mean`, the mean of the 999 predicted quantiles, and a
    /// `q<level>` column for each requested quantile level (multiples of
    /// 0.001). Context rows with a missing target are left out. A feature is
    /// read as labels or numbers by its dtype in `context`.
    #[pyo3(signature = (context, query, *, target, features, seed=0, num_estimators=4, quantiles=Vec::new()))]
    #[allow(clippy::too_many_arguments)]
    fn predict(
        &self,
        py: Python<'_>,
        context: &Bound<'_, PyAny>,
        query: &Bound<'_, PyAny>,
        target: &str,
        features: Vec<String>,
        seed: u64,
        num_estimators: usize,
        quantiles: Vec<f64>,
    ) -> PyResult<PyDataFrame> {
        self.require_regression()?;
        let selected = scoring::selected_columns(target, &features)?;
        let context = context.get_item(selected)?.extract::<PyDataFrame>()?;
        let query = query.get_item(features.clone())?.extract::<PyDataFrame>()?;
        py.detach(|| {
            let prepared = prediction::prepare(
                &context.0,
                &query.0,
                target,
                &features,
                num_estimators,
                &quantiles,
            )?;
            let mut model = self
                .engine
                .model
                .lock()
                .map_err(|_| PyRuntimeError::new_err("Kumo model lock was poisoned"))?;
            let columns = match &mut *model {
                Inference::Cpu(cpu) => prediction::predict_cpu(cpu, prepared, num_estimators, seed),
                Inference::Gpu(gpu) => self.engine.runtime.block_on(prediction::predict(
                    gpu,
                    prepared,
                    num_estimators,
                    seed,
                )),
            }?;
            drop(model);
            prediction::to_frame(columns, &quantiles)
                .map(PyDataFrame)
                .map_err(scoring::polars_error)
        })
    }

    /// Fit a regression context once and reuse it across query batches.
    #[pyo3(signature = (context, *, target, features, seed=0, num_estimators=4))]
    #[allow(clippy::too_many_arguments)]
    fn fit(
        &self,
        py: Python<'_>,
        context: &Bound<'_, PyAny>,
        target: &str,
        features: Vec<String>,
        seed: u64,
        num_estimators: usize,
    ) -> PyResult<fitted::KumoFitted> {
        self.require_regression()?;
        let selected = scoring::selected_columns(target, &features)?;
        let context = context.get_item(selected)?.extract::<PyDataFrame>()?;
        py.detach(|| {
            fitted::KumoFitted::fit(
                Arc::clone(&self.engine),
                &context.0,
                target,
                features,
                num_estimators,
                seed,
            )
        })
    }

    /// Fit on reference rows and calibrate on separate labeled rows.
    #[pyo3(signature = (context, calibration, *, target, features, seed=0, num_estimators=4))]
    #[allow(clippy::too_many_arguments)]
    fn fit_reference(
        &self,
        py: Python<'_>,
        context: &Bound<'_, PyAny>,
        calibration: &Bound<'_, PyAny>,
        target: &str,
        features: Vec<String>,
        seed: u64,
        num_estimators: usize,
    ) -> PyResult<reference::KumoReference> {
        self.require_regression()?;
        let selected = scoring::selected_columns(target, &features)?;
        let context = context.get_item(&selected)?.extract::<PyDataFrame>()?;
        let calibration = calibration.get_item(selected)?.extract::<PyDataFrame>()?;
        py.detach(|| {
            reference::KumoReference::fit(
                Arc::clone(&self.engine),
                &context.0,
                &calibration.0,
                target,
                features,
                num_estimators,
                seed,
            )
        })
    }

    /// Predict class labels and per-class probabilities for query rows.
    #[pyo3(signature = (context, query, *, target, features, seed=0, num_estimators=4))]
    #[allow(clippy::too_many_arguments)]
    fn classify(
        &self,
        py: Python<'_>,
        context: &Bound<'_, PyAny>,
        query: &Bound<'_, PyAny>,
        target: &str,
        features: Vec<String>,
        seed: u64,
        num_estimators: usize,
    ) -> PyResult<PyDataFrame> {
        if self.task != Task::Classification {
            return Err(PyValueError::new_err(
                "classify requires KumoModel(task='classification')",
            ));
        }
        let selected = scoring::selected_columns(target, &features)?;
        let context = context.get_item(selected)?.extract::<PyDataFrame>()?;
        let query = query.get_item(&features)?.extract::<PyDataFrame>()?;
        py.detach(|| {
            let input =
                classification::prepare(&context.0, &query.0, target, &features, num_estimators)?;
            let mut model = self
                .engine
                .model
                .lock()
                .map_err(|_| PyRuntimeError::new_err("Kumo model lock was poisoned"))?;
            match &mut *model {
                Inference::Cpu(cpu) => {
                    classification::predict_cpu(cpu, input, num_estimators, seed)
                }
                Inference::Gpu(gpu) => self.engine.runtime.block_on(classification::predict(
                    gpu,
                    input,
                    num_estimators,
                    seed,
                )),
            }
            .map(PyDataFrame)
        })
    }
}

impl KumoModel {
    fn require_regression(&self) -> PyResult<()> {
        if self.task == Task::Regression {
            Ok(())
        } else {
            Err(PyValueError::new_err(
                "this method requires KumoModel(task='regression')",
            ))
        }
    }
}

fn load(
    path: PathBuf,
    gpu: usize,
    kernel_pack: Option<PathBuf>,
    device: &str,
) -> PyResult<(Inference, &'static str)> {
    if device == "auto" && gpu == 0 && kernel_pack.is_none() {
        // GPU availability is decided when the backend opens its device.
        if let Ok(gpu_model) = load_gpu(path.clone(), gpu, None) {
            return Ok((Inference::Gpu(gpu_model), GPU_BACKEND));
        }
    } else if device != "cpu" {
        return load_gpu(path, gpu, kernel_pack).map(|model| (Inference::Gpu(model), GPU_BACKEND));
    }
    cpu::CpuKumo::load(&path)
        .map(|model| (Inference::Cpu(Box::new(model)), "cpu"))
        .map_err(PyRuntimeError::new_err)
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
const GPU_BACKEND: &str = "metal";

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn load_gpu(path: PathBuf, gpu: usize, kernel_pack: Option<PathBuf>) -> PyResult<Tabular> {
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
const GPU_BACKEND: &str = "cuda";

#[cfg(any(
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ),
    all(target_os = "windows", target_arch = "x86_64")
))]
fn load_gpu(path: PathBuf, gpu: usize, kernel_pack: Option<PathBuf>) -> PyResult<Tabular> {
    use std::sync::Arc;

    use paddock_engine::{gpu::GpuExecutor, gpu_model::kumo::GpuKumo};

    Tabular::spawn(move || {
        let executor =
            GpuExecutor::with_pack(gpu, kernel_pack.as_deref()).map_err(|err| err.to_string())?;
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
const GPU_BACKEND: &str = "";

#[cfg(not(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ),
    all(target_os = "windows", target_arch = "x86_64")
)))]
fn load_gpu(_path: PathBuf, _gpu: usize, _kernel_pack: Option<PathBuf>) -> PyResult<Tabular> {
    Err(PyRuntimeError::new_err(
        "Paddock Kumo requires Apple Silicon or a supported NVIDIA CUDA system",
    ))
}

#[pymodule]
fn _native(module: &Bound<'_, PyModule>) -> PyResult<()> {
    module.add("_embedded_cuda", cfg!(feature = "embedded-cuda"))?;
    module.add_class::<KumoModel>()?;
    module.add_class::<fitted::KumoFitted>()?;
    module.add_class::<reference::KumoReference>()
}
