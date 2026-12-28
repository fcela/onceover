//! Native Python bindings for Kumo prediction and conditional anomaly scoring with Paddock.

mod causal;
mod classification;
mod cpu;
mod epicl;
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
pub(crate) struct KumoModel {
    pub(crate) engine: Arc<Engine>,
    pub(crate) model_path: PathBuf,
    pub(crate) device: &'static str,
    pub(crate) task: Task,
}

pub(crate) struct Engine {
    // Serialize work across one model and all its fitted references.
    pub(crate) model: Mutex<Inference>,
    pub(crate) runtime: Runtime,
}

pub(crate) enum Inference {
    Cpu(Box<cpu::CpuKumo>),
    Gpu(Tabular),
}

impl Engine {
    pub(crate) fn predict_regression(
        &self,
        context: paddock_models::kumo::recipe::RawTable,
        query: Vec<Vec<paddock_models::kumo::recipe::Cell>>,
        levels: Vec<usize>,
        num_estimators: usize,
        seed: u64,
    ) -> PyResult<Vec<Vec<f64>>> {
        if query.is_empty() {
            return Ok(vec![Vec::new(); levels.len() + 1]);
        }
        let n_feats = context.categorical.len().max(1);
        let n_ctx = context.context.len();
        let cell_row_limit = prediction::MAX_CELLS / n_feats;
        let batch_rows = prediction::MAX_QUERY.min(cell_row_limit.saturating_sub(n_ctx));
        if batch_rows == 0 {
            return Err(PyValueError::new_err(
                "context leaves no room for query rows",
            ));
        }
        let prepared = prediction::Prepared {
            context,
            query,
            batch_rows,
            levels,
        };
        let mut model = self
            .model
            .lock()
            .map_err(|_| PyRuntimeError::new_err("Kumo model lock was poisoned"))?;
        match &mut *model {
            Inference::Cpu(cpu) => prediction::predict_cpu(cpu, prepared, num_estimators, seed),
            Inference::Gpu(gpu) => {
                self.runtime
                    .block_on(prediction::predict(gpu, prepared, num_estimators, seed))
            }
        }
    }

    pub(crate) fn predict_classification(
        &self,
        context: paddock_models::kumo::recipe::RawTable,
        query: Vec<Vec<paddock_models::kumo::recipe::Cell>>,
        num_estimators: usize,
        seed: u64,
    ) -> PyResult<(Vec<String>, Vec<Vec<f64>>)> {
        let n_feats = context.categorical.len().max(1);
        let n_ctx = context.context.len();
        let cell_row_limit = prediction::MAX_CELLS / n_feats;
        let batch_rows = prediction::MAX_QUERY.min(cell_row_limit.saturating_sub(n_ctx));
        if batch_rows == 0 {
            return Err(PyValueError::new_err(
                "context leaves no room for query rows",
            ));
        }
        let prepared = classification::Prepared {
            context,
            query,
            batch_rows,
        };
        let mut model = self
            .model
            .lock()
            .map_err(|_| PyRuntimeError::new_err("Kumo model lock was poisoned"))?;
        match &mut *model {
            Inference::Cpu(cpu) => {
                classification::predict_cpu_raw(cpu, prepared, num_estimators, seed)
            }
            Inference::Gpu(gpu) => self.runtime.block_on(classification::predict_raw(
                gpu,
                prepared,
                num_estimators,
                seed,
            )),
        }
    }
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
            let (model, device) = load(model_path.clone(), gpu, kernel_pack, device)?;
            Ok(Self {
                engine: Arc::new(Engine {
                    model: Mutex::new(model),
                    runtime,
                }),
                model_path,
                device,
                task: expected_task,
            })
        })
    }

    #[getter]
    fn device(&self) -> &'static str {
        self.device
    }

    #[getter]
    fn task(&self) -> &'static str {
        match self.task {
            Task::Regression => "regression",
            Task::Classification => "classification",
        }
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
    /// 0.001). The context holds at most 4,096 rows, fewer with many features;
    /// pass a sample of a larger table. Queries have no limit. Context rows
    /// with a missing target are left out. A feature is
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
    /// Discover a candidate causal graph from observational data using Kumo
    /// experimental-design screening, on-manifold conditional independence
    /// pruning, conservative v-structure orientation, and residual asymmetry.
    #[pyo3(signature = (
        df,
        columns=None,
        *,
        classifier=None,
        target=None,
        temporal_order=None,
        forbidden_edges=None,
        required_edges=None,
        num_estimators=2,
        max_rows=768,
        seed=0,
        alpha_ci=0.01,
        min_skill=0.02,
        alpha_orient=0.01,
        max_cond_size=2,
        oat_baselines=24,
        oat_grid=7,
        compute_mechanisms=true,
    ))]
    #[allow(clippy::too_many_arguments)]
    fn discover_causal_graph(
        &self,
        py: Python<'_>,
        df: &Bound<'_, PyAny>,
        columns: Option<Vec<String>>,
        classifier: Option<PyRef<'_, KumoModel>>,
        target: Option<String>,
        temporal_order: Option<&Bound<'_, PyAny>>,
        forbidden_edges: Option<Vec<(String, String)>>,
        required_edges: Option<Vec<(String, String)>>,
        num_estimators: usize,
        max_rows: usize,
        seed: u64,
        alpha_ci: f64,
        min_skill: f64,
        alpha_orient: f64,
        max_cond_size: usize,
        oat_baselines: usize,
        oat_grid: usize,
        compute_mechanisms: bool,
    ) -> PyResult<causal::CausalGraph> {
        self.require_regression()?;
        causal::discover_causal_graph_impl(
            self,
            py,
            df,
            columns,
            classifier.as_deref(),
            target,
            temporal_order,
            forbidden_edges,
            required_edges,
            num_estimators,
            max_rows,
            seed,
            alpha_ci,
            min_skill,
            alpha_orient,
            max_cond_size,
            oat_baselines,
            oat_grid,
            compute_mechanisms,
        )
    }

    /// Discover a structured Data-Generating Process (DGP) specification for `target`.
    #[pyo3(signature = (
        df,
        target,
        features=None,
        *,
        num_estimators=4,
        max_rows=1500,
        seed=0,
        include_interactions=true,
        include_indices=true,
        max_features=25,
        max_interactions=8,
        max_indices=2,
        shadow_factor=2.0,
        min_sensitivity=0.025,
        min_interaction_share=0.005,
        ale_bins=12,
        ale2_bins=5,
    ))]
    #[allow(clippy::too_many_arguments)]
    fn discover_dgp_spec(
        &self,
        py: Python<'_>,
        df: &Bound<'_, PyAny>,
        target: &str,
        features: Option<Vec<String>>,
        num_estimators: usize,
        max_rows: usize,
        seed: u64,
        include_interactions: bool,
        include_indices: bool,
        max_features: usize,
        max_interactions: usize,
        max_indices: usize,
        shadow_factor: f64,
        min_sensitivity: f64,
        min_interaction_share: f64,
        ale_bins: usize,
        ale2_bins: usize,
    ) -> PyResult<causal::DgpSpec> {
        self.require_regression()?;
        causal::discover_dgp_spec_impl(
            self,
            py,
            df,
            target,
            features,
            num_estimators,
            max_rows,
            seed,
            include_interactions,
            include_indices,
            max_features,
            max_interactions,
            max_indices,
            shadow_factor,
            min_sensitivity,
            min_interaction_share,
            ale_bins,
            ale2_bins,
        )
    }

    /// Attach the pure-Rust 2-layer EpICL warped Student-t head onto this model's
    /// frozen Kumo-Tabular Small regression trunk.
    #[pyo3(signature = (head_path=None, *, latent=false, copula=true, endpoint=None))]
    fn epicl(
        &self,
        py: Python<'_>,
        head_path: Option<PathBuf>,
        latent: bool,
        copula: bool,
        endpoint: Option<&str>,
    ) -> PyResult<epicl::EpICLModel> {
        self.require_regression()?;
        let head_dir: PathBuf = match head_path {
            Some(path) if path.is_dir() => path,
            local_path => py
                .import("onceover_kumo._checkpoint")?
                .call_method1("epicl_checkpoint_path", (endpoint, local_path, latent))?
                .extract()?,
        };
        let kumo_dir = self.model_path.clone();
        py.detach(move || epicl::EpICLModel::from_paths(&kumo_dir, &head_dir, copula))
    }
}

impl KumoModel {
    pub(crate) fn require_regression(&self) -> PyResult<()> {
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
    module.add_class::<epicl::EpICLModel>()?;
    module.add_class::<epicl::EpICLFitted>()?;
    module.add_class::<fitted::KumoFitted>()?;
    module.add_class::<reference::KumoReference>()?;
    module.add_class::<causal::CausalGraph>()?;
    module.add_class::<causal::DgpSpec>()?;
    module.add_class::<causal::SensitivityReport>()?;
    module.add_function(wrap_pyfunction!(causal::discover_causal_graph, module)?)?;
    module.add_function(wrap_pyfunction!(causal::discover_dgp_spec, module)?)?;
    module.add_function(wrap_pyfunction!(causal::inspect_fitted, module)?)?;
    module.add_function(wrap_pyfunction!(causal::intervene_fitted, module)?)?;
    module.add_function(wrap_pyfunction!(causal::_hsic_rbf_gamma, module)?)?;
    module.add_function(wrap_pyfunction!(causal::_crps_quantiles, module)?)?;
    module.add_function(wrap_pyfunction!(causal::_paired_t_sf, module)?)?;
    module.add_function(wrap_pyfunction!(causal::_spearman_corr, module)?)?;
    Ok(())
}
