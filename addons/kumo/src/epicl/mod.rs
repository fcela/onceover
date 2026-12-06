//! Pure-Rust EpICL (Epistemic In-Context Learning) 2-layer warped Student-t head
//! reusing the frozen NVIDIA Kumo-Tabular Small trunk.
//!
//! Architecture & algebra follow Sacha Braun, Michael I. Jordan, Francis Bach,
//! and David Holzmüller, *"EpICL: Epistemic Tabular Foundation Models for Full
//! Bayesian Inference"* (arXiv:2612.04473, BSD-3-Clause code, OpenMDW-1.1 weights).

pub(crate) mod gp;
pub(crate) mod law;
pub(crate) mod math;

use std::collections::HashMap;
use std::f64::consts::PI;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use paddock_models::kumo::Task;
use paddock_models::kumo::recipe::{Cell, Fitted, RawTable};
use paddock_models::safetensors::{ShardedSafetensors, StDtype};
use polars::prelude::*;
use pyo3::exceptions::{PyRuntimeError, PyValueError};
use pyo3::prelude::*;
use pyo3_polars::PyDataFrame;
use rand::RngExt;
use rand::SeedableRng;
use rand_chacha::ChaCha8Rng;
use rayon::prelude::*;
use serde::Deserialize;

use crate::cpu::layers::{Block, KeyValues, Linear, Scaling, Weights};
use crate::cpu::math::{gelu, rms_norm};
use crate::cpu::recipe::QUANTILES;
use crate::cpu::{CpuKumo, EpiclTrunkContext};
use crate::prediction::quantile_column_name;
use crate::scoring::polars_error;

use gp::{CachedContextGp, ProcessDraw, widths};
use law::{
    QuantileLaw, copula_joint_logpdf, copula_mean_quantiles, copula_mix_split, copula_predict_cov,
    copula_sample_joint, marginal_cdf, marginal_logpdf, marginal_quantiles, predict_cov,
    sample_joint, split_moments,
};
use math::{logsumexp, softplus};

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct LatentConfig {
    pub(crate) z_dim: usize,
    #[serde(default = "default_latent_k")]
    #[allow(dead_code)]
    pub(crate) k: usize,
    #[serde(default)]
    #[allow(dead_code)]
    pub(crate) seed: u64,
}

fn default_latent_k() -> usize {
    32
}

/// Configuration loaded from `epicl-small/config.json` or `epicl-lat-small/config.json`.
#[derive(Clone, Debug, Deserialize)]
pub(crate) struct EpICLConfig {
    pub(crate) size: String,
    pub(crate) unfreeze: usize,
    pub(crate) gp_rank: usize,
    pub(crate) warp_bins: usize,
    #[serde(default)]
    #[allow(dead_code)]
    pub(crate) kv_fix: bool,
    pub(crate) nu_min: f64,
    pub(crate) train_jitter: f64,
    #[serde(default)]
    pub(crate) latent: Option<LatentConfig>,
}

impl EpICLConfig {
    pub(crate) fn read(dir: &Path) -> Result<Self, String> {
        let raw = std::fs::read_to_string(dir.join("config.json"))
            .map_err(|err| format!("failed to read EpICL config.json: {err}"))?;
        let cfg: Self = serde_json::from_str(&raw)
            .map_err(|err| format!("failed to parse EpICL config.json: {err}"))?;
        if cfg.size != "small" {
            return Err(format!(
                "pure-Rust EpICL currently supports Kumo-Tabular 'small' checkpoints, got {:?}",
                cfg.size
            ));
        }
        if cfg.unfreeze == 0 {
            return Err("EpICL config unfreeze must be >= 1".into());
        }
        Ok(cfg)
    }
}

/// The retrained 2-layer EpICL tail: `unfreeze` ICL blocks + RMSNorm + MLP head + `gp_nu_raw`
/// (+ optional `zproj` for latent heads).
pub(crate) struct EpICLTail {
    pub(crate) config: EpICLConfig,
    pub(crate) layers: Vec<Block>,
    pub(crate) norm: Vec<f32>,
    pub(crate) head_in: Linear,
    pub(crate) head_out: Linear,
    pub(crate) gp_nu_raw: f64,
    pub(crate) zproj: Option<Linear>,
}

impl EpICLTail {
    pub(crate) fn load(dir: &Path, heads: usize) -> Result<Self, String> {
        let config = EpICLConfig::read(dir)?;
        let tensors = ShardedSafetensors::open_dir(dir).map_err(|err| {
            format!(
                "failed to open EpICL safetensors in {}: {err}",
                dir.display()
            )
        })?;
        let mut weights = Weights::new();
        let names: Vec<String> = tensors.names().cloned().collect();
        for name in names {
            let (meta, bytes) = tensors
                .bytes(&name)
                .ok_or_else(|| format!("missing EpICL tensor {name}"))?;
            if meta.dtype != StDtype::F32 {
                return Err(format!(
                    "EpICL tensor {name} has dtype {:?}, expected F32",
                    meta.dtype
                ));
            }
            let values: Vec<f32> = bytes
                .as_chunks::<4>()
                .0
                .iter()
                .copied()
                .map(f32::from_le_bytes)
                .collect();
            weights.insert(name, values);
        }

        let mut layers = Vec::with_capacity(config.unfreeze);
        for i in 0..config.unfreeze {
            let prefix = format!("layers.{i}");
            if !weights.contains_key(&format!("{prefix}.query_norm.weight")) {
                return Err(format!("missing EpICL tail layer {prefix}"));
            }
            layers.push(Block::load(
                &mut weights,
                &prefix,
                heads,
                Scaling::Logarithmic,
            ));
        }
        let norm = weights
            .remove("norm.weight")
            .ok_or_else(|| "missing EpICL tensor norm.weight".to_string())?;
        let head_in = Linear::load_checked(&mut weights, "head.0")?;
        let head_out = Linear::load_checked(&mut weights, "head.2")?;
        let (hw, ww) = widths(config.gp_rank, config.warp_bins);
        if head_out.output_dim() != hw + ww {
            return Err(format!(
                "EpICL head.2 output dim {} does not match gp_rank={} + warp_bins={} ({})",
                head_out.output_dim(),
                config.gp_rank,
                config.warp_bins,
                hw + ww
            ));
        }
        let nu_vec = weights
            .remove("gp_nu_raw")
            .ok_or_else(|| "missing EpICL tensor gp_nu_raw".to_string())?;
        if nu_vec.len() != 1 {
            return Err("EpICL gp_nu_raw must be a scalar".into());
        }
        let gp_nu_raw = f64::from(nu_vec[0]);

        let zproj = if config.latent.is_some() {
            Some(Linear::load_checked(&mut weights, "zproj")?)
        } else {
            None
        };

        Ok(Self {
            config,
            layers,
            norm,
            head_in,
            head_out,
            gp_nu_raw,
            zproj,
        })
    }

    pub(crate) fn nu_prior(&self) -> f64 {
        self.config.nu_min + softplus(self.gp_nu_raw)
    }

    /// Record KV caches for the 2-layer EpICL tail on `g_c` (`n x D`) and evaluate the tail
    /// on `g_copies` (`n x D`), optionally shifted by a latent vector `z_shift` (`D`).
    fn fit_tail_cache(
        &self,
        g_c: &[f32],
        g_copies: &[f32],
        n: usize,
        z_shift: Option<&[f32]>,
    ) -> (Vec<KeyValues>, Vec<f32>) {
        let d = self.norm.len();
        let mut hc = g_c.to_vec();
        let mut hq = g_copies.to_vec();
        if let Some(shift) = z_shift {
            for row in hc.chunks_exact_mut(d) {
                for (v, &s) in row.iter_mut().zip(shift) {
                    *v += s;
                }
            }
            for row in hq.chunks_exact_mut(d) {
                for (v, &s) in row.iter_mut().zip(shift) {
                    *v += s;
                }
            }
        }
        let mut tail_kv = Vec::with_capacity(self.layers.len());
        for (i, layer) in self.layers.iter().enumerate() {
            let kv = layer.key_values(hc.clone(), n);
            if i + 1 < self.layers.len() {
                hc = layer.apply(hc, n, &kv);
            }
            hq = layer.apply(hq, n, &kv);
            tail_kv.push(kv);
        }
        rms_norm(&mut hq, &self.norm);
        let mut hidden = self.head_in.apply(&hq);
        gelu(&mut hidden);
        let out_c = self.head_out.apply(&hidden);
        (tail_kv, out_c)
    }

    /// Replay the 2-layer EpICL tail on query trunk features `g_q` (`T x D`) against cached `tail_kv`.
    fn query_tail(
        &self,
        g_q: &[f32],
        t_rows: usize,
        tail_kv: &[KeyValues],
        z_shift: Option<&[f32]>,
    ) -> Vec<f32> {
        let d = self.norm.len();
        let mut hq = g_q.to_vec();
        if let Some(shift) = z_shift {
            for row in hq.chunks_exact_mut(d) {
                for (v, &s) in row.iter_mut().zip(shift) {
                    *v += s;
                }
            }
        }
        for (layer, kv) in self.layers.iter().zip(tail_kv) {
            hq = layer.apply(hq, t_rows, kv);
        }
        rms_norm(&mut hq, &self.norm);
        let mut hidden = self.head_in.apply(&hq);
        gelu(&mut hidden);
        self.head_out.apply(&hidden)
    }
}

/// Pure-Rust ordinal table encoder matching `epicl.encode.TableEncoder`.
struct ColumnEncoder {
    categories: Vec<Option<HashMap<String, f64>>>,
}

impl ColumnEncoder {
    fn fit_and_transform(
        df: &DataFrame,
        features: &[String],
    ) -> PyResult<(Self, Vec<f64>, Vec<Vec<Cell>>, Vec<bool>)> {
        let n_rows = df.height();
        let n_cols = features.len();
        let mut categories: Vec<Option<HashMap<String, f64>>> = Vec::with_capacity(n_cols);
        let mut matrix = vec![f64::NAN; n_rows * n_cols];
        let mut cells_rows = vec![Vec::with_capacity(n_cols); n_rows];
        let mut cat_flags = vec![false; n_cols];

        for (col_idx, name) in features.iter().enumerate() {
            let s = df
                .column(name)
                .map_err(polars_error)?
                .as_materialized_series();
            let is_numeric = matches!(
                s.dtype(),
                DataType::Int8
                    | DataType::Int16
                    | DataType::Int32
                    | DataType::Int64
                    | DataType::UInt8
                    | DataType::UInt16
                    | DataType::UInt32
                    | DataType::UInt64
                    | DataType::Float32
                    | DataType::Float64
            );
            if is_numeric {
                let f64_s = s.cast(&DataType::Float64).map_err(polars_error)?;
                let ca = f64_s.f64().map_err(polars_error)?;
                for (r, opt) in ca.iter().enumerate() {
                    let v = opt.filter(|x| x.is_finite()).unwrap_or(f64::NAN);
                    matrix[r * n_cols + col_idx] = v;
                    cells_rows[r].push(if v.is_nan() {
                        Cell::Missing
                    } else {
                        Cell::Number(v)
                    });
                }
                categories.push(None);
            } else {
                cat_flags[col_idx] = true;
                let str_s = s.cast(&DataType::String).map_err(polars_error)?;
                let ca = str_s.str().map_err(polars_error)?;
                let mut uniq: Vec<String> = ca.iter().flatten().map(|v| v.to_owned()).collect();
                uniq.sort();
                uniq.dedup();
                let map: HashMap<String, f64> = uniq
                    .into_iter()
                    .enumerate()
                    .map(|(k, v)| (v, k as f64))
                    .collect();
                for (r, opt) in ca.iter().enumerate() {
                    if let Some(val) = opt {
                        let code = *map.get(val).unwrap_or(&(map.len() as f64));
                        matrix[r * n_cols + col_idx] = code;
                        cells_rows[r].push(Cell::Number(code));
                    } else {
                        matrix[r * n_cols + col_idx] = f64::NAN;
                        cells_rows[r].push(Cell::Missing);
                    }
                }
                categories.push(Some(map));
            }
        }
        Ok((Self { categories }, matrix, cells_rows, cat_flags))
    }

    fn transform(
        &self,
        df: &DataFrame,
        features: &[String],
    ) -> PyResult<(Vec<f64>, Vec<Vec<Cell>>)> {
        let n_rows = df.height();
        let n_cols = features.len();
        let mut matrix = vec![f64::NAN; n_rows * n_cols];
        let mut cells_rows = vec![Vec::with_capacity(n_cols); n_rows];

        for (col_idx, name) in features.iter().enumerate() {
            let s = df
                .column(name)
                .map_err(polars_error)?
                .as_materialized_series();
            if let Some(map) = &self.categories[col_idx] {
                let unseen_code = map.len() as f64;
                let str_s = s.cast(&DataType::String).map_err(polars_error)?;
                let ca = str_s.str().map_err(polars_error)?;
                for (r, opt) in ca.iter().enumerate() {
                    if let Some(val) = opt {
                        let code = *map.get(val).unwrap_or(&unseen_code);
                        matrix[r * n_cols + col_idx] = code;
                        cells_rows[r].push(Cell::Number(code));
                    } else {
                        matrix[r * n_cols + col_idx] = f64::NAN;
                        cells_rows[r].push(Cell::Missing);
                    }
                }
            } else {
                let f64_s = s.cast(&DataType::Float64).map_err(polars_error)?;
                let ca = f64_s.f64().map_err(polars_error)?;
                for (r, opt) in ca.iter().enumerate() {
                    let v = opt.filter(|x| x.is_finite()).unwrap_or(f64::NAN);
                    matrix[r * n_cols + col_idx] = v;
                    cells_rows[r].push(if v.is_nan() {
                        Cell::Missing
                    } else {
                        Cell::Number(v)
                    });
                }
            }
        }
        Ok((matrix, cells_rows))
    }
}

/// Column standardization `(x - mu) / (sd + 1e-6)` clamped to `[-4, 4]`, preserving NaNs,
/// matching `epicl.model._moments`.
fn standardize_columns(x: &[f64], rows: usize, cols: usize) -> (Vec<f64>, Vec<f64>, Vec<f32>) {
    let mut mu = vec![f64::NAN; cols];
    let mut sd = vec![f64::NAN; cols];
    for c in 0..cols {
        let mut sum = 0.0;
        let mut count = 0usize;
        for r in 0..rows {
            let v = x[r * cols + c];
            if !v.is_nan() {
                sum += v;
                count += 1;
            }
        }
        if count > 0 {
            let m = sum / count as f64;
            let mut var = 0.0;
            for r in 0..rows {
                let v = x[r * cols + c];
                if !v.is_nan() {
                    let d = v - m;
                    var += d * d;
                }
            }
            mu[c] = m;
            sd[c] = (var / count as f64).sqrt() + 1e-6;
        }
    }
    let out = apply_standardize(x, rows, cols, &mu, &sd);
    (mu, sd, out)
}

fn apply_standardize(x: &[f64], rows: usize, cols: usize, mu: &[f64], sd: &[f64]) -> Vec<f32> {
    let mut out = vec![f32::NAN; rows * cols];
    for r in 0..rows {
        for c in 0..cols {
            let v = x[r * cols + c];
            if !v.is_nan() && !mu[c].is_nan() {
                out[r * cols + c] = ((v - mu[c]) / sd[c]).clamp(-4.0, 4.0) as f32;
            }
        }
    }
    out
}

/// Standardize target labels `y` for the frozen Kumo trunk:
/// `clamp((y - mean) / max(std, 1e-3), -10, 10)`, returning `(mean, std, ys_f32)`.
fn standardize_target(y: &[f64]) -> (f64, f64, Vec<f32>) {
    let n = y.len() as f64;
    let mean = y.iter().sum::<f64>() / n;
    let var = y.iter().map(|&v| (v - mean).powi(2)).sum::<f64>() / n;
    let scale = var.sqrt().max(1e-3);
    let ys = y
        .iter()
        .map(|&v| ((v - mean) / scale).clamp(-10.0, 10.0) as f32)
        .collect();
    (mean, scale, ys)
}

/// Cached tail + pre-factorized GP for one latent draw (or the single plain draw).
struct CachedTailDraw {
    z_shift: Option<Vec<f32>>,
    tail_kv: Vec<KeyValues>,
    gp: CachedContextGp,
}

/// One fitted estimator view (trunk KV cache + pre-factorized EpICL tail draw(s)).
struct FittedView {
    trunk_ctx: EpiclTrunkContext,
    col_mu: Vec<f64>,
    col_sd: Vec<f64>,
    view_y_mean: f64,
    view_y_scale: f64,
    target_sign: f64,
    draws: Vec<CachedTailDraw>,
    draw_weights: Vec<f64>,
}

struct EpICLState {
    trunk: CpuKumo,
    tail: EpICLTail,
}

/// Pure-Rust EpICL model reusing the frozen Kumo-Tabular Small trunk and a retrained
/// 2-layer warped Student-t process head.
#[pyclass(module = "onceover_kumo")]
pub(crate) struct EpICLModel {
    state: Arc<EpICLState>,
    copula: bool,
}

impl EpICLModel {
    pub(crate) fn from_paths(kumo_dir: &Path, head_dir: &Path, copula: bool) -> PyResult<Self> {
        let trunk = CpuKumo::load(kumo_dir).map_err(PyRuntimeError::new_err)?;
        let tail = EpICLTail::load(head_dir, trunk.num_heads()).map_err(PyRuntimeError::new_err)?;
        if tail.config.unfreeze > trunk.num_layers() {
            return Err(PyValueError::new_err(
                "EpICL unfreeze layers exceed Kumo trunk depth",
            ));
        }
        Ok(Self {
            state: Arc::new(EpICLState { trunk, tail }),
            copula,
        })
    }
}

#[pymethods]
impl EpICLModel {
    /// Load a pure-Rust EpICL model reusing the pinned NVIDIA Kumo-Tabular Small trunk
    /// and the retrained 2-layer EpICL warped Student-t head.
    #[new]
    #[pyo3(signature = (head_path=None, *, model_path=None, latent=false, copula=false, endpoint=None))]
    fn new(
        py: Python<'_>,
        head_path: Option<PathBuf>,
        model_path: Option<PathBuf>,
        latent: bool,
        copula: bool,
        endpoint: Option<&str>,
    ) -> PyResult<Self> {
        let kumo_dir: PathBuf = match model_path {
            Some(path) if !path.is_file() => path,
            local_file => py
                .import("onceover_kumo._checkpoint")?
                .call_method1("checkpoint_path", (endpoint, local_file, "regression"))?
                .extract()?,
        };
        let head_dir: PathBuf = match head_path {
            Some(path) if path.is_dir() => path,
            local_path => py
                .import("onceover_kumo._checkpoint")?
                .call_method1("epicl_checkpoint_path", (endpoint, local_path, latent))?
                .extract()?,
        };
        py.detach(move || Self::from_paths(&kumo_dir, &head_dir, copula))
    }

    #[getter]
    fn device(&self) -> &'static str {
        "cpu"
    }

    #[getter]
    fn latent(&self) -> bool {
        self.state.tail.config.latent.is_some()
    }

    #[getter]
    fn copula(&self) -> bool {
        self.copula
    }

    #[getter]
    fn gp_rank(&self) -> usize {
        self.state.tail.config.gp_rank
    }

    #[getter]
    fn warp_bins(&self) -> usize {
        self.state.tail.config.warp_bins
    }

    #[getter]
    fn nu_prior(&self) -> f64 {
        self.state.tail.nu_prior()
    }

    #[getter]
    fn train_jitter(&self) -> f64 {
        self.state.tail.config.train_jitter
    }

    /// Fit an epistemic context once, caching both the frozen Kumo trunk and the pre-factorized
    /// Student-t GP Cholesky factors for fast repeated queries.
    #[pyo3(signature = (context, *, target, features, num_estimators=4, seed=0, n_draws=32, rff_dim=None, jitter=None, copula=None))]
    #[allow(clippy::too_many_arguments)]
    fn fit(
        &self,
        py: Python<'_>,
        context: &Bound<'_, PyAny>,
        target: &str,
        features: Vec<String>,
        num_estimators: usize,
        seed: u64,
        n_draws: usize,
        rff_dim: Option<usize>,
        jitter: Option<f64>,
        copula: Option<bool>,
    ) -> PyResult<EpICLFitted> {
        if features.is_empty() {
            return Err(PyValueError::new_err("features must be non-empty"));
        }
        if num_estimators == 0 || num_estimators > 16 {
            return Err(PyValueError::new_err(
                "num_estimators must be between 1 and 16",
            ));
        }
        if n_draws == 0 {
            return Err(PyValueError::new_err("n_draws must be >= 1"));
        }
        if let Some(r) = rff_dim
            && r == 0
        {
            return Err(PyValueError::new_err("rff_dim must be >= 1"));
        }
        let mut selected = Vec::with_capacity(features.len() + 1);
        selected.push(target);
        for f in &features {
            selected.push(f.as_str());
        }
        let ctx_df = context.get_item(selected)?.extract::<PyDataFrame>()?;
        let use_copula = copula.unwrap_or(self.copula);
        let state = Arc::clone(&self.state);
        py.detach(move || {
            fit_context(
                state,
                &ctx_df.0,
                target,
                features,
                num_estimators,
                seed,
                n_draws,
                rff_dim,
                jitter,
                use_copula,
            )
        })
    }

    /// One-shot epistemic regression prediction returning `mean`, `std`, `epistemic`, `aleatoric`,
    /// `epistemic_share`, plus optional predictive quantiles (`q<level>`) and epistemic
    /// conditional-mean credible quantiles (`mean_q<level>`).
    #[pyo3(signature = (context, query, *, target, features, quantiles=None, mean_quantiles=None, num_estimators=4, seed=0, n_draws=32, rff_dim=None, jitter=None, copula=None))]
    #[allow(clippy::too_many_arguments)]
    fn predict(
        &self,
        py: Python<'_>,
        context: &Bound<'_, PyAny>,
        query: &Bound<'_, PyAny>,
        target: &str,
        features: Vec<String>,
        quantiles: Option<Vec<f64>>,
        mean_quantiles: Option<Vec<f64>>,
        num_estimators: usize,
        seed: u64,
        n_draws: usize,
        rff_dim: Option<usize>,
        jitter: Option<f64>,
        copula: Option<bool>,
    ) -> PyResult<PyDataFrame> {
        let fitted = self.fit(
            py,
            context,
            target,
            features,
            num_estimators,
            seed,
            n_draws,
            rff_dim,
            jitter,
            copula,
        )?;
        fitted.predict(py, query, quantiles, mean_quantiles)
    }
}

struct FittedInner {
    encoder: ColumnEncoder,
    recipe: Option<Fitted>,
    views: Vec<FittedView>,
    y_mean: f64,
    y_scale: f64,
    jitter: f64,
    copula: bool,
    context_rows: usize,
}

/// Reusable fitted EpICL context with cached frozen trunk KV, 2-layer EpICL KV, and
/// pre-factorized Student-t GP Cholesky factors.
#[pyclass(module = "onceover_kumo")]
pub(crate) struct EpICLFitted {
    state: Arc<EpICLState>,
    inner: Mutex<Option<FittedInner>>,
    target: String,
    features: Vec<String>,
}

#[allow(clippy::too_many_arguments)]
fn fit_context(
    state: Arc<EpICLState>,
    ctx_df: &DataFrame,
    target: &str,
    features: Vec<String>,
    num_estimators: usize,
    seed: u64,
    n_draws: usize,
    rff_dim: Option<usize>,
    jitter: Option<f64>,
    copula: bool,
) -> PyResult<EpICLFitted> {
    let n_rows = ctx_df.height();
    let n_cols = features.len();
    if n_rows < 2 {
        return Err(PyValueError::new_err(
            "EpICL context requires at least 2 rows",
        ));
    }
    let target_s = ctx_df
        .column(target)
        .map_err(polars_error)?
        .as_materialized_series()
        .cast(&DataType::Float64)
        .map_err(polars_error)?;
    let y_raw: Vec<f64> = target_s
        .f64()
        .map_err(polars_error)?
        .iter()
        .map(|opt| {
            opt.filter(|v| v.is_finite()).ok_or_else(|| {
                PyValueError::new_err("EpICL context target must be finite and non-null")
            })
        })
        .collect::<PyResult<_>>()?;

    let y_mean = y_raw.iter().sum::<f64>() / n_rows as f64;
    let y_var = y_raw.iter().map(|&v| (v - y_mean).powi(2)).sum::<f64>() / n_rows as f64;
    let y_scale = y_var.sqrt().max(1e-12);
    let y_std_global: Vec<f64> = y_raw.iter().map(|&v| (v - y_mean) / y_scale).collect();

    let (encoder, x_raw, cells_rows, _cat_flags) =
        ColumnEncoder::fit_and_transform(ctx_df, &features)?;
    let jit = jitter.unwrap_or(state.tail.config.train_jitter);
    let unfreeze = state.tail.config.unfreeze;
    let rank = state.tail.config.gp_rank;
    let n_bins = state.tail.config.warp_bins;
    let nu_prior = state.tail.nu_prior();

    // Generate latent shifts z_k once if latent head is loaded
    let z_shifts: Vec<Option<Vec<f32>>> =
        if let (Some(lat), Some(zproj)) = (&state.tail.config.latent, &state.tail.zproj) {
            let mut rng = ChaCha8Rng::seed_from_u64(seed);
            let z_dim = lat.z_dim;
            (0..n_draws)
                .map(|_| {
                    let mut z = Vec::with_capacity(z_dim);
                    while z.len() < z_dim {
                        let u1: f64 = rng.random::<f64>().max(1e-15);
                        let u2: f64 = rng.random::<f64>();
                        let r = (-2.0_f64 * u1.ln()).sqrt();
                        let theta = 2.0 * PI * u2;
                        z.push((r * theta.cos()) as f32);
                        if z.len() < z_dim {
                            z.push((r * theta.sin()) as f32);
                        }
                    }
                    Some(zproj.apply(&z))
                })
                .collect()
        } else {
            vec![None]
        };

    // Build view specs: for num_estimators == 1 use the exact raw table (matching EpICLRegressor(n_estimators=1));
    // for num_estimators > 1 reuse Paddock's Kumo multi-view recipe (transforms, shuffles, sign flips).
    let (recipe_opt, view_inputs): (Option<Fitted>, Vec<(Vec<f64>, usize, f64)>) = if num_estimators
        == 1
    {
        (None, vec![(x_raw, n_cols, 1.0)])
    } else {
        let raw_table = RawTable {
            context: cells_rows,
            targets: y_std_global.iter().map(|&v| Cell::Number(v)).collect(),
            categorical: vec![false; n_cols],
        };
        let mut fitted_recipe = Fitted::fit(&raw_table, &Task::Regression, num_estimators, seed)
            .map_err(PyRuntimeError::new_err)?;
        let inputs: Vec<(Vec<f64>, usize, f64)> = fitted_recipe
            .members
            .iter()
            .map(|m| {
                let m_cols = m.categorical.len();
                let xc: Vec<f64> = m.context.iter().map(|&v| f64::from(v)).collect();
                (xc, m_cols, m.target_sign)
            })
            .collect();
        for m in &mut fitted_recipe.members {
            m.context = Vec::new();
            m.y = Vec::new();
        }
        (Some(fitted_recipe), inputs)
    };

    let views: Vec<FittedView> = state
        .trunk
        .workers()
        .install(|| {
            view_inputs
                .par_iter()
                .map(|(xc, m_cols, target_sign)| {
                    let (col_mu, col_sd, x_std) = standardize_columns(xc, n_rows, *m_cols);
                    let y_signed: Vec<f64> =
                        y_std_global.iter().map(|&v| v * target_sign).collect();
                    let (view_y_mean, view_y_scale, ys_f32) = standardize_target(&y_signed);
                    let cat_mask = vec![false; *m_cols];
                    let trunk_ctx = state
                        .trunk
                        .fit_epicl_trunk(&x_std, &ys_f32, &cat_mask, unfreeze, copula)?;
                    let mut draws = Vec::with_capacity(z_shifts.len());
                    let mut log_evs = Vec::with_capacity(z_shifts.len());
                    for shift in &z_shifts {
                        let (tail_kv, out_c) = state.tail.fit_tail_cache(
                            &trunk_ctx.g_c,
                            &trunk_ctx.g_copies,
                            n_rows,
                            shift.as_deref(),
                        );
                        let gp = CachedContextGp::build(
                            &out_c, &y_signed, nu_prior, rank, n_bins, jit, rff_dim,
                        )?;
                        log_evs.push(gp.log_evidence);
                        draws.push(CachedTailDraw {
                            z_shift: shift.clone(),
                            tail_kv,
                            gp,
                        });
                    }
                    let lse = logsumexp(&log_evs);
                    let inv_views = 1.0 / view_inputs.len() as f64;
                    let draw_weights: Vec<f64> = log_evs
                        .iter()
                        .map(|&ev| (ev - lse).exp() * inv_views)
                        .collect();
                    Ok::<FittedView, String>(FittedView {
                        trunk_ctx,
                        col_mu,
                        col_sd,
                        view_y_mean,
                        view_y_scale,
                        target_sign: *target_sign,
                        draws,
                        draw_weights,
                    })
                })
                .collect::<Result<Vec<_>, _>>()
        })
        .map_err(PyRuntimeError::new_err)?;

    Ok(EpICLFitted {
        state,
        inner: Mutex::new(Some(FittedInner {
            encoder,
            recipe: recipe_opt,
            views,
            y_mean,
            y_scale,
            jitter: jit,
            copula,
            context_rows: n_rows,
        })),
        target: target.to_owned(),
        features,
    })
}

/// Query all fitted views, returning per-view `ProcessDraw` lists and optional shared-trunk
/// Kumo `QuantileLaw` (when `copula == true`).
fn evaluate_views(
    state: &EpICLState,
    inner: &FittedInner,
    xq_raw: &[f64],
    xq_cells: &[Vec<Cell>],
    t_rows: usize,
    joint: bool,
) -> Result<(Vec<Vec<ProcessDraw>>, Option<QuantileLaw>), String> {
    let unfreeze = state.tail.config.unfreeze;
    let n_cols = inner.encoder.categories.len();
    let per_view_x: Vec<(Vec<f64>, usize)> = if let Some(recipe) = &inner.recipe {
        recipe
            .members
            .iter()
            .map(|m| {
                let transformed = m.transform(xq_cells);
                let m_cols = m.categorical.len();
                let xf: Vec<f64> = transformed.iter().map(|&v| f64::from(v)).collect();
                (xf, m_cols)
            })
            .collect()
    } else {
        vec![(xq_raw.to_vec(), n_cols)]
    };

    let results: Vec<(Vec<ProcessDraw>, Option<Vec<Vec<f64>>>)> =
        state.trunk.workers().install(|| {
            inner
                .views
                .par_iter()
                .zip(&per_view_x)
                .map(|(view, (xq, m_cols))| {
                    let xq_std = apply_standardize(xq, t_rows, *m_cols, &view.col_mu, &view.col_sd);
                    let g_q =
                        state
                            .trunk
                            .query_epicl_trunk(&view.trunk_ctx, &xq_std, t_rows, unfreeze);
                    let mut view_draws = Vec::with_capacity(view.draws.len());
                    for (cd, &w) in view.draws.iter().zip(&view.draw_weights) {
                        let out_t =
                            state
                                .tail
                                .query_tail(&g_q, t_rows, &cd.tail_kv, cd.z_shift.as_deref());
                        let mut draw = cd.gp.condition_targets(
                            &out_t,
                            t_rows,
                            inner.jitter,
                            joint,
                            view.target_sign,
                        )?;
                        draw.weight = w;
                        view_draws.push(draw);
                    }
                    let kumo_q = if inner.copula {
                        let raw_q = state.trunk.query_kumo_own_tail(
                            &view.trunk_ctx,
                            &g_q,
                            t_rows,
                            unfreeze,
                        )?;
                        let mut rows_q = Vec::with_capacity(t_rows);
                        for r in 0..t_rows {
                            let slice = &raw_q[r * QUANTILES..(r + 1) * QUANTILES];
                            let mut vals: Vec<f64> = slice
                                .iter()
                                .map(|&v| {
                                    (f64::from(v) * view.view_y_scale + view.view_y_mean)
                                        * view.target_sign
                                })
                                .collect();
                            vals.sort_by(f64::total_cmp);
                            rows_q.push(vals);
                        }
                        Some(rows_q)
                    } else {
                        None
                    };
                    Ok::<_, String>((view_draws, kumo_q))
                })
                .collect::<Result<Vec<_>, _>>()
        })?;

    let mut all_views = Vec::with_capacity(results.len());
    let mut kumo_qs = Vec::new();
    for (vd, kq) in results {
        all_views.push(vd);
        if let Some(q) = kq {
            kumo_qs.push(q);
        }
    }

    let qlaw = if inner.copula {
        // Kumo's 20% trimmed mean across views at each quantile level (matching _MarginalCopula._average)
        let m = kumo_qs.len();
        let cut = m / 5;
        let mut avg = vec![vec![0.0f64; QUANTILES]; t_rows];
        let mut buf = vec![0.0f64; m];
        for t in 0..t_rows {
            for q_idx in 0..QUANTILES {
                for vi in 0..m {
                    buf[vi] = kumo_qs[vi][t][q_idx];
                }
                if cut > 0 {
                    buf.sort_by(f64::total_cmp);
                }
                let trimmed = &buf[cut..m - cut];
                avg[t][q_idx] = trimmed.iter().sum::<f64>() / trimmed.len() as f64;
            }
            avg[t].sort_by(f64::total_cmp);
        }
        Some(QuantileLaw::new(avg))
    } else {
        None
    };

    Ok((all_views, qlaw))
}

#[pymethods]
impl EpICLFitted {
    #[getter]
    fn target(&self) -> &str {
        &self.target
    }

    #[getter]
    fn features(&self) -> Vec<String> {
        self.features.clone()
    }

    #[getter]
    fn copula(&self) -> PyResult<bool> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| PyRuntimeError::new_err("EpICL fitted context lock was poisoned"))?;
        let inner = guard
            .as_ref()
            .ok_or_else(|| PyRuntimeError::new_err("EpICL fitted context is closed"))?;
        Ok(inner.copula)
    }

    #[getter]
    fn latent(&self) -> bool {
        self.state.tail.config.latent.is_some()
    }

    #[getter]
    fn num_estimators(&self) -> PyResult<usize> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| PyRuntimeError::new_err("EpICL fitted context lock was poisoned"))?;
        let inner = guard
            .as_ref()
            .ok_or_else(|| PyRuntimeError::new_err("EpICL fitted context is closed"))?;
        Ok(inner.views.len())
    }

    #[getter]
    fn context_rows(&self) -> PyResult<usize> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| PyRuntimeError::new_err("EpICL fitted context lock was poisoned"))?;
        let inner = guard
            .as_ref()
            .ok_or_else(|| PyRuntimeError::new_err("EpICL fitted context is closed"))?;
        Ok(inner.context_rows)
    }

    /// Predict `mean`, `std`, `epistemic`, `aleatoric`, `epistemic_share`, plus optional
    /// predictive quantiles (`q<level>`) and epistemic mean credible quantiles (`mean_q<level>`).
    #[pyo3(signature = (query, *, quantiles=None, mean_quantiles=None))]
    fn predict(
        &self,
        py: Python<'_>,
        query: &Bound<'_, PyAny>,
        quantiles: Option<Vec<f64>>,
        mean_quantiles: Option<Vec<f64>>,
    ) -> PyResult<PyDataFrame> {
        let q_levels = quantiles.unwrap_or_default();
        let mq_levels = mean_quantiles.unwrap_or_default();
        for &a in q_levels.iter().chain(mq_levels.iter()) {
            if !(a > 0.0 && a < 1.0 && a.is_finite()) {
                return Err(PyValueError::new_err(
                    "quantile levels must be strictly between 0 and 1",
                ));
            }
        }
        let selected: Vec<&str> = self.features.iter().map(String::as_str).collect();
        let q_df = query.get_item(selected)?.extract::<PyDataFrame>()?;
        py.detach(|| {
            let guard = self
                .inner
                .lock()
                .map_err(|_| PyRuntimeError::new_err("EpICL fitted context lock was poisoned"))?;
            let inner = guard
                .as_ref()
                .ok_or_else(|| PyRuntimeError::new_err("EpICL fitted context is closed"))?;
            let t_rows = q_df.0.height();
            let (xq_raw, xq_cells) = inner.encoder.transform(&q_df.0, &self.features)?;
            if t_rows == 0 {
                let mut cols: Vec<Column> = vec![
                    Column::new("mean".into(), Vec::<f64>::new()),
                    Column::new("std".into(), Vec::<f64>::new()),
                    Column::new("epistemic".into(), Vec::<f64>::new()),
                    Column::new("aleatoric".into(), Vec::<f64>::new()),
                    Column::new("epistemic_share".into(), Vec::<f64>::new()),
                ];
                for &a in &q_levels {
                    cols.push(Column::new(
                        quantile_column_name(a).into(),
                        Vec::<f64>::new(),
                    ));
                }
                for &a in &mq_levels {
                    cols.push(Column::new(
                        format!("mean_{}", quantile_column_name(a)).into(),
                        Vec::<f64>::new(),
                    ));
                }
                return DataFrame::new_infer_height(cols)
                    .map(PyDataFrame)
                    .map_err(polars_error);
            }

            let n_bins = self.state.tail.config.warp_bins;
            let (views, qlaw_opt) =
                evaluate_views(&self.state, inner, &xq_raw, &xq_cells, t_rows, false)
                    .map_err(PyRuntimeError::new_err)?;
            let flat_draws: Vec<ProcessDraw> = views.iter().flatten().cloned().collect();

            let moments = if let Some(qlaw) = &qlaw_opt {
                copula_mix_split(&views, qlaw, n_bins)
            } else {
                split_moments(&flat_draws, n_bins)
            };

            let y_mean = inner.y_mean;
            let y_scale = inner.y_scale;
            let mean_col: Vec<f64> = moments.mean.iter().map(|&m| m * y_scale + y_mean).collect();
            let epi_col: Vec<f64> = moments.epi2.iter().map(|&v| v.sqrt() * y_scale).collect();
            let alea_col: Vec<f64> = moments.alea2.iter().map(|&v| v.sqrt() * y_scale).collect();
            let std_col: Vec<f64> = moments
                .epi2
                .iter()
                .zip(&moments.alea2)
                .map(|(&e2, &a2)| (e2 + a2).sqrt() * y_scale)
                .collect();
            let share_col: Vec<f64> = moments
                .epi2
                .iter()
                .zip(&moments.alea2)
                .map(|(&e2, &a2)| {
                    let tot = e2 + a2;
                    if tot > 1e-30 { e2 / tot } else { 0.0 }
                })
                .collect();

            let mut cols: Vec<Column> = vec![
                Column::new("mean".into(), mean_col),
                Column::new("std".into(), std_col),
                Column::new("epistemic".into(), epi_col),
                Column::new("aleatoric".into(), alea_col),
                Column::new("epistemic_share".into(), share_col),
            ];

            if !q_levels.is_empty() {
                let q_mat = if let Some(qlaw) = &qlaw_opt {
                    (0..t_rows)
                        .map(|t| {
                            q_levels
                                .iter()
                                .map(|&a| qlaw.icdf_row(t, a))
                                .collect::<Vec<_>>()
                        })
                        .collect::<Vec<_>>()
                } else {
                    marginal_quantiles(&flat_draws, &q_levels, n_bins)
                };
                for (j, &a) in q_levels.iter().enumerate() {
                    let col: Vec<f64> = q_mat.iter().map(|r| r[j] * y_scale + y_mean).collect();
                    cols.push(Column::new(quantile_column_name(a).into(), col));
                }
            }

            if !mq_levels.is_empty() {
                let mq_mat = if let Some(qlaw) = &qlaw_opt {
                    copula_mean_quantiles(&views, qlaw, &mq_levels, n_bins, 8)
                } else {
                    law::mean_quantiles(&flat_draws, &mq_levels, n_bins, 8)
                };
                for (j, &a) in mq_levels.iter().enumerate() {
                    let col: Vec<f64> = mq_mat.iter().map(|r| r[j] * y_scale + y_mean).collect();
                    cols.push(Column::new(
                        format!("mean_{}", quantile_column_name(a)).into(),
                        col,
                    ));
                }
            }

            DataFrame::new_infer_height(cols)
                .map(PyDataFrame)
                .map_err(polars_error)
        })
    }

    /// Joint predictive covariance matrix `(T x T)` in original target units.
    /// Set `noise=False` to return the pure epistemic function covariance (diagonal = `epistemic^2`).
    #[pyo3(signature = (query, *, noise=true))]
    fn predict_cov(
        &self,
        py: Python<'_>,
        query: &Bound<'_, PyAny>,
        noise: bool,
    ) -> PyResult<Vec<Vec<f64>>> {
        let selected: Vec<&str> = self.features.iter().map(String::as_str).collect();
        let q_df = query.get_item(selected)?.extract::<PyDataFrame>()?;
        py.detach(|| {
            let guard = self
                .inner
                .lock()
                .map_err(|_| PyRuntimeError::new_err("EpICL fitted context lock was poisoned"))?;
            let inner = guard
                .as_ref()
                .ok_or_else(|| PyRuntimeError::new_err("EpICL fitted context is closed"))?;
            let t_rows = q_df.0.height();
            if t_rows == 0 {
                return Ok(Vec::new());
            }
            let (xq_raw, xq_cells) = inner.encoder.transform(&q_df.0, &self.features)?;
            let n_bins = self.state.tail.config.warp_bins;
            let (views, qlaw_opt) =
                evaluate_views(&self.state, inner, &xq_raw, &xq_cells, t_rows, true)
                    .map_err(PyRuntimeError::new_err)?;
            let flat_draws: Vec<ProcessDraw> = views.iter().flatten().cloned().collect();
            let flat_cov = if let Some(qlaw) = &qlaw_opt {
                let moments = copula_mix_split(&views, qlaw, n_bins);
                copula_predict_cov(&views, qlaw, &moments, n_bins, noise)
                    .map_err(PyRuntimeError::new_err)?
            } else {
                let moments = split_moments(&flat_draws, n_bins);
                predict_cov(&flat_draws, &moments, n_bins, noise)
                    .map_err(PyRuntimeError::new_err)?
            };
            let s2 = inner.y_scale * inner.y_scale;
            Ok((0..t_rows)
                .map(|i| {
                    flat_cov[i * t_rows..(i + 1) * t_rows]
                        .iter()
                        .map(|&v| v * s2)
                        .collect()
                })
                .collect())
        })
    }

    /// Joint posterior draws `(n_samples x T)` across all query rows simultaneously.
    /// `noise=True` samples full predictive labels; `noise=False` samples conditional mean functions `E[Y | X]`.
    #[pyo3(signature = (query, *, n_samples=100, noise=true, seed=0))]
    fn sample_joint(
        &self,
        py: Python<'_>,
        query: &Bound<'_, PyAny>,
        n_samples: usize,
        noise: bool,
        seed: u64,
    ) -> PyResult<Vec<Vec<f64>>> {
        if n_samples == 0 {
            return Err(PyValueError::new_err("n_samples must be >= 1"));
        }
        let selected: Vec<&str> = self.features.iter().map(String::as_str).collect();
        let q_df = query.get_item(selected)?.extract::<PyDataFrame>()?;
        py.detach(|| {
            let guard = self
                .inner
                .lock()
                .map_err(|_| PyRuntimeError::new_err("EpICL fitted context lock was poisoned"))?;
            let inner = guard
                .as_ref()
                .ok_or_else(|| PyRuntimeError::new_err("EpICL fitted context is closed"))?;
            let t_rows = q_df.0.height();
            if t_rows == 0 {
                return Ok(vec![Vec::new(); n_samples]);
            }
            let (xq_raw, xq_cells) = inner.encoder.transform(&q_df.0, &self.features)?;
            let n_bins = self.state.tail.config.warp_bins;
            let (views, qlaw_opt) =
                evaluate_views(&self.state, inner, &xq_raw, &xq_cells, t_rows, true)
                    .map_err(PyRuntimeError::new_err)?;
            let samples = if let Some(qlaw) = &qlaw_opt {
                copula_sample_joint(&views, qlaw, n_samples, noise, n_bins, seed)
                    .map_err(PyRuntimeError::new_err)?
            } else {
                let flat_draws: Vec<ProcessDraw> = views.iter().flatten().cloned().collect();
                sample_joint(&flat_draws, n_samples, noise, n_bins, seed)
                    .map_err(PyRuntimeError::new_err)?
            };
            let y_mean = inner.y_mean;
            let y_scale = inner.y_scale;
            Ok(samples
                .into_iter()
                .map(|row| row.into_iter().map(|v| v * y_scale + y_mean).collect())
                .collect())
        })
    }

    /// Per-row marginal log-density (`logpdf`, in target units) and PIT (`cdf`).
    #[pyo3(signature = (query, *, target=None))]
    fn logpdf(
        &self,
        py: Python<'_>,
        query: &Bound<'_, PyAny>,
        target: Option<&str>,
    ) -> PyResult<PyDataFrame> {
        let target_col = target.unwrap_or(&self.target);
        let mut selected = Vec::with_capacity(self.features.len() + 1);
        selected.push(target_col);
        for f in &self.features {
            selected.push(f.as_str());
        }
        let q_df = query.get_item(selected)?.extract::<PyDataFrame>()?;
        py.detach(|| {
            let guard = self
                .inner
                .lock()
                .map_err(|_| PyRuntimeError::new_err("EpICL fitted context lock was poisoned"))?;
            let inner = guard
                .as_ref()
                .ok_or_else(|| PyRuntimeError::new_err("EpICL fitted context is closed"))?;
            let t_rows = q_df.0.height();
            let y_s = q_df
                .0
                .column(target_col)
                .map_err(polars_error)?
                .as_materialized_series()
                .cast(&DataType::Float64)
                .map_err(polars_error)?;
            let ys: Vec<f64> = y_s
                .f64()
                .map_err(polars_error)?
                .iter()
                .map(|opt| {
                    opt.filter(|v| v.is_finite())
                        .map(|v| (v - inner.y_mean) / inner.y_scale)
                        .ok_or_else(|| PyValueError::new_err("query target values must be finite"))
                })
                .collect::<PyResult<_>>()?;
            let (xq_raw, xq_cells) = inner.encoder.transform(&q_df.0, &self.features)?;
            let n_bins = self.state.tail.config.warp_bins;
            let (views, qlaw_opt) =
                evaluate_views(&self.state, inner, &xq_raw, &xq_cells, t_rows, false)
                    .map_err(PyRuntimeError::new_err)?;
            let log_scale = inner.y_scale.ln();
            let (lp_col, cdf_col) = if let Some(qlaw) = &qlaw_opt {
                let lp: Vec<f64> = (0..t_rows)
                    .map(|t| qlaw.logpdf_row(t, ys[t]) - log_scale)
                    .collect();
                let cdf: Vec<f64> = (0..t_rows).map(|t| qlaw.cdf_row(t, ys[t])).collect();
                (lp, cdf)
            } else {
                let flat_draws: Vec<ProcessDraw> = views.iter().flatten().cloned().collect();
                let lp: Vec<f64> = marginal_logpdf(&flat_draws, &ys, n_bins)
                    .into_iter()
                    .map(|v| v - log_scale)
                    .collect();
                let cdf = marginal_cdf(&flat_draws, &ys, n_bins);
                (lp, cdf)
            };
            DataFrame::new_infer_height(vec![
                Column::new("logpdf".into(), lp_col),
                Column::new("cdf".into(), cdf_col),
            ])
            .map(PyDataFrame)
            .map_err(polars_error)
        })
    }

    /// Joint log-density `log p(y_1, ..., y_T | x_1, ..., x_T)` across all query rows at once.
    #[pyo3(signature = (query, *, target=None))]
    fn joint_logpdf(
        &self,
        py: Python<'_>,
        query: &Bound<'_, PyAny>,
        target: Option<&str>,
    ) -> PyResult<f64> {
        let target_col = target.unwrap_or(&self.target);
        let mut selected = Vec::with_capacity(self.features.len() + 1);
        selected.push(target_col);
        for f in &self.features {
            selected.push(f.as_str());
        }
        let q_df = query.get_item(selected)?.extract::<PyDataFrame>()?;
        py.detach(|| {
            let guard = self
                .inner
                .lock()
                .map_err(|_| PyRuntimeError::new_err("EpICL fitted context lock was poisoned"))?;
            let inner = guard
                .as_ref()
                .ok_or_else(|| PyRuntimeError::new_err("EpICL fitted context is closed"))?;
            let t_rows = q_df.0.height();
            if t_rows == 0 {
                return Ok(0.0);
            }
            let y_s = q_df
                .0
                .column(target_col)
                .map_err(polars_error)?
                .as_materialized_series()
                .cast(&DataType::Float64)
                .map_err(polars_error)?;
            let ys: Vec<f64> = y_s
                .f64()
                .map_err(polars_error)?
                .iter()
                .map(|opt| {
                    opt.filter(|v| v.is_finite())
                        .map(|v| (v - inner.y_mean) / inner.y_scale)
                        .ok_or_else(|| PyValueError::new_err("query target values must be finite"))
                })
                .collect::<PyResult<_>>()?;
            let (xq_raw, xq_cells) = inner.encoder.transform(&q_df.0, &self.features)?;
            let n_bins = self.state.tail.config.warp_bins;
            let (views, qlaw_opt) =
                evaluate_views(&self.state, inner, &xq_raw, &xq_cells, t_rows, true)
                    .map_err(PyRuntimeError::new_err)?;
            let jlp_std = if let Some(qlaw) = &qlaw_opt {
                copula_joint_logpdf(&views, qlaw, &ys, n_bins).map_err(PyRuntimeError::new_err)?
            } else {
                let flat_draws: Vec<ProcessDraw> = views.iter().flatten().cloned().collect();
                law::joint_logpdf(&flat_draws, &ys, n_bins).map_err(PyRuntimeError::new_err)?
            };
            Ok(jlp_std - (t_rows as f64) * inner.y_scale.ln())
        })
    }

    /// Release the fitted context. Repeated calls are harmless.
    fn close(&self, py: Python<'_>) -> PyResult<()> {
        py.detach(|| {
            let mut guard = self
                .inner
                .lock()
                .map_err(|_| PyRuntimeError::new_err("EpICL fitted context lock was poisoned"))?;
            *guard = None;
            Ok(())
        })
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
