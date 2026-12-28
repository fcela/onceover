//! Pure-Rust causal discovery and experimental-design inspection with thin PyO3 bindings.

pub(crate) mod dgp_spec;
pub(crate) mod discovery;
pub(crate) mod doe;
pub(crate) mod graph;
mod residual_pairs;
pub(crate) mod stats;

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use paddock_models::kumo::Task;
use polars::prelude::DataFrame;
use pyo3::exceptions::{PyRuntimeError, PyTypeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyBool, PyBytes, PyMapping, PyString};
use pyo3_polars::PyDataFrame;

use crate::KumoModel;
use crate::causal::dgp_spec::{DgpSpecData, DgpSpecOptions, run_dgp_spec_discovery};
use crate::causal::discovery::{CausalOptions, KumoEngineOracle, run_causal_discovery_polars};
use crate::causal::doe::{
    DEFAULT_INTERVENE_PROBS, DEFAULT_OAT_PROBS, InterventionFactor, InterventionValue,
    inspect_fitted_frame, intervene_fitted_frame,
};
use crate::causal::graph::{CausalGraphData, SensitivityReportData};
use crate::fitted::KumoFitted;
use crate::scoring::polars_error;

/// Result of a one-at-a-time (OAT) / ICE experimental design on a fitted Kumo model.
#[pyclass(module = "onceover_kumo")]
pub(crate) struct SensitivityReport {
    inner: SensitivityReportData,
}

#[pymethods]
impl SensitivityReport {
    #[getter]
    fn target(&self) -> &str {
        &self.inner.target
    }

    #[getter]
    fn baseline_rows(&self) -> usize {
        self.inner.baseline_rows
    }

    #[getter]
    fn summary(&self) -> PyResult<PyDataFrame> {
        self.inner
            .summary_frame()
            .map(PyDataFrame)
            .map_err(polars_error)
    }

    #[getter]
    fn curves(&self) -> PyResult<PyDataFrame> {
        self.inner
            .curves_frame()
            .map(PyDataFrame)
            .map_err(polars_error)
    }

    fn to_digest(&self) -> String {
        self.inner.to_digest()
    }

    fn __str__(&self) -> String {
        self.inner.to_digest()
    }
}

/// Candidate causal graph and experimental-design diagnostics extracted from Kumo.
#[pyclass(module = "onceover_kumo")]
pub(crate) struct CausalGraph {
    inner: CausalGraphData,
}

#[pymethods]
impl CausalGraph {
    #[getter]
    fn edges(&self) -> PyResult<PyDataFrame> {
        self.inner
            .edges_frame()
            .map(PyDataFrame)
            .map_err(polars_error)
    }

    #[getter]
    fn nodes(&self) -> PyResult<PyDataFrame> {
        self.inner
            .nodes_frame()
            .map(PyDataFrame)
            .map_err(polars_error)
    }

    #[getter]
    fn sensitivity(&self) -> PyResult<PyDataFrame> {
        self.inner
            .sensitivity_frame()
            .map(PyDataFrame)
            .map_err(polars_error)
    }

    #[getter]
    fn pruned_edges(&self) -> PyResult<PyDataFrame> {
        self.inner
            .pruned_edges_frame()
            .map(PyDataFrame)
            .map_err(polars_error)
    }

    #[getter]
    fn response_curves(&self) -> PyResult<PyDataFrame> {
        self.inner
            .response_curves_frame()
            .map(PyDataFrame)
            .map_err(polars_error)
    }

    #[getter]
    fn coverage<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let json = serde_json::to_string(&self.inner.coverage)
            .map_err(|err| PyRuntimeError::new_err(err.to_string()))?;
        py.import("json")?.call_method1("loads", (json,))
    }

    fn directed_edges(&self) -> Vec<(String, String)> {
        self.inner.directed_edges()
    }

    fn undirected_edges(&self) -> Vec<(String, String)> {
        self.inner.undirected_edges()
    }

    fn parents(&self, node: &str) -> Vec<String> {
        self.inner.parents(node)
    }

    fn children(&self, node: &str) -> Vec<String> {
        self.inner.children(node)
    }

    fn undirected_neighbors(&self, node: &str) -> Vec<String> {
        self.inner.undirected_neighbors(node)
    }

    fn neighbors(&self, node: &str) -> Vec<String> {
        self.inner.neighbors(node)
    }

    fn ancestors(&self, node: &str) -> HashSet<String> {
        self.inner.ancestors(node).into_iter().collect()
    }

    fn descendants(&self, node: &str) -> HashSet<String> {
        self.inner.descendants(node).into_iter().collect()
    }

    fn markov_blanket(&self, node: &str) -> HashSet<String> {
        self.inner.markov_blanket(node).into_iter().collect()
    }

    fn adjacency_matrix(&self) -> PyResult<PyDataFrame> {
        self.inner
            .adjacency_matrix()
            .map(PyDataFrame)
            .map_err(polars_error)
    }

    fn to_dot(&self) -> String {
        self.inner.to_dot()
    }

    fn to_mermaid(&self) -> String {
        self.inner.to_mermaid()
    }

    fn to_dict<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let json = self.inner.to_json(false).map_err(PyRuntimeError::new_err)?;
        py.import("json")?.call_method1("loads", (json,))
    }

    #[pyo3(signature = (*, indent=Some(2)))]
    fn to_json(&self, indent: Option<usize>) -> PyResult<String> {
        match indent {
            None => self.inner.to_json(false).map_err(PyRuntimeError::new_err),
            Some(2) => self.inner.to_json(true).map_err(PyRuntimeError::new_err),
            Some(n) => {
                use serde::Serialize;
                let spaces = vec![b' '; n];
                let formatter = serde_json::ser::PrettyFormatter::with_indent(&spaces);
                let mut buf = Vec::new();
                let mut ser = serde_json::Serializer::with_formatter(&mut buf, formatter);
                #[derive(Serialize)]
                struct Payload<'a> {
                    edges: &'a [graph::EdgeRecord],
                    nodes: &'a [graph::NodeRecord],
                    pruned_edges: &'a [graph::PrunedEdgeRecord],
                    sensitivity: &'a [graph::SensitivityEdgeRecord],
                    coverage: &'a graph::CausalCoverage,
                }
                let payload = Payload {
                    edges: &self.inner.edges,
                    nodes: &self.inner.nodes,
                    pruned_edges: &self.inner.pruned_edges,
                    sensitivity: &self.inner.sensitivity,
                    coverage: &self.inner.coverage,
                };
                payload
                    .serialize(&mut ser)
                    .map_err(|err| PyRuntimeError::new_err(err.to_string()))?;
                String::from_utf8(buf).map_err(|err| PyRuntimeError::new_err(err.to_string()))
            }
        }
    }

    fn to_digest(&self) -> String {
        self.inner.to_digest()
    }

    fn __str__(&self) -> String {
        self.inner.to_digest()
    }

    fn _repr_markdown_(&self) -> String {
        format!("```text\n{}\n```", self.inner.to_digest())
    }
}

pub(crate) fn inspect_fitted_impl(
    fitted: &KumoFitted,
    py: Python<'_>,
    baseline: &Bound<'_, PyAny>,
    context: Option<&Bound<'_, PyAny>>,
    grid_size: usize,
    quantiles: Option<Vec<f64>>,
) -> PyResult<SensitivityReport> {
    let base_df = extract_dataframe(baseline, "baseline")?;
    let ctx_df = match context {
        Some(obj) => Some(extract_dataframe(obj, "context")?),
        None => None,
    };
    let probs = quantiles.unwrap_or_else(|| DEFAULT_OAT_PROBS.to_vec());
    let data =
        py.detach(|| inspect_fitted_frame(fitted, &base_df, ctx_df.as_ref(), grid_size, &probs))?;
    Ok(SensitivityReport { inner: data })
}

pub(crate) fn intervene_fitted_impl(
    fitted: &KumoFitted,
    py: Python<'_>,
    baseline: &Bound<'_, PyAny>,
    interventions: &Bound<'_, PyAny>,
    quantiles: Option<Vec<f64>>,
) -> PyResult<PyDataFrame> {
    let base_df = extract_dataframe(baseline, "baseline")?;
    let factors = extract_interventions(interventions)?;
    let probs = quantiles.unwrap_or_else(|| DEFAULT_INTERVENE_PROBS.to_vec());
    let df = py.detach(|| intervene_fitted_frame(fitted, &base_df, factors, &probs))?;
    Ok(PyDataFrame(df))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn discover_causal_graph_impl(
    model: &KumoModel,
    py: Python<'_>,
    df: &Bound<'_, PyAny>,
    columns: Option<Vec<String>>,
    classifier: Option<&KumoModel>,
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
) -> PyResult<CausalGraph> {
    model.require_regression()?;
    if let Some(clf) = classifier
        && clf.task != Task::Classification
    {
        return Err(PyValueError::new_err(
            "classifier must be KumoModel(task='classification')",
        ));
    }
    let wanted = columns
        .as_ref()
        .map(|c| c.iter().cloned().chain(target.clone()).collect::<Vec<_>>());
    let frame = extract_columns(df, "df", wanted.as_deref())?;
    let parsed_temporal = extract_temporal_order(temporal_order)?;
    let options = CausalOptions {
        columns,
        target,
        temporal_order: parsed_temporal,
        forbidden_edges: forbidden_edges.unwrap_or_default(),
        required_edges: required_edges.unwrap_or_default(),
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
    };

    let reg_engine = Arc::clone(&model.engine);
    let clf_engine = classifier.map(|c| Arc::clone(&c.engine));
    let device = model.device;
    let data = py.detach(move || {
        let oracle = KumoEngineOracle {
            regressor: &reg_engine,
            classifier: clf_engine.as_deref(),
            device,
        };
        run_causal_discovery_polars(&oracle, &frame, options)
    })?;
    Ok(CausalGraph { inner: data })
}

/// Structured Data-Generating Process (DGP) specification extracted from Kumo Tabular.
#[pyclass(module = "onceover_kumo")]
pub(crate) struct DgpSpec {
    inner: DgpSpecData,
}

#[pymethods]
impl DgpSpec {
    #[getter]
    fn target(&self) -> &str {
        &self.inner.target
    }

    #[getter]
    fn all_features(&self) -> Vec<String> {
        self.inner.all_features.clone()
    }

    #[getter]
    fn selected_features(&self) -> Vec<String> {
        self.inner.selected_features.clone()
    }

    #[getter]
    fn dropped_features(&self) -> Vec<String> {
        self.inner.dropped_features.clone()
    }

    #[getter]
    fn features(&self) -> PyResult<PyDataFrame> {
        self.inner
            .features_frame()
            .map(PyDataFrame)
            .map_err(polars_error)
    }

    #[getter]
    fn interactions(&self) -> PyResult<PyDataFrame> {
        self.inner
            .interactions_frame()
            .map(PyDataFrame)
            .map_err(polars_error)
    }

    #[getter]
    fn indices(&self) -> PyResult<PyDataFrame> {
        self.inner
            .indices_frame()
            .map(PyDataFrame)
            .map_err(polars_error)
    }

    #[getter]
    fn ard_weights(&self) -> BTreeMap<String, f64> {
        self.inner.ard_weights_map()
    }

    #[getter]
    fn distribution<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let json = serde_json::to_string(&self.inner.distribution)
            .map_err(|err| PyRuntimeError::new_err(err.to_string()))?;
        py.import("json")?.call_method1("loads", (json,))
    }

    #[getter]
    fn fidelity<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let json = serde_json::to_string(&self.inner.fidelity)
            .map_err(|err| PyRuntimeError::new_err(err.to_string()))?;
        py.import("json")?.call_method1("loads", (json,))
    }

    #[getter]
    fn coverage<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let json = serde_json::to_string(&self.inner.coverage)
            .map_err(|err| PyRuntimeError::new_err(err.to_string()))?;
        py.import("json")?.call_method1("loads", (json,))
    }

    #[pyo3(signature = (
        *,
        include_interactions=true,
        include_indices=false,
        include_residual_tree=false,
        include_radial=false,
        radial_kernel="matern32",
        radial_weights=None,
        use_target_transform=false,
        response=None,
    ))]
    #[allow(clippy::too_many_arguments)]
    fn to_mboostrs_formula(
        &self,
        include_interactions: bool,
        include_indices: bool,
        include_residual_tree: bool,
        include_radial: bool,
        radial_kernel: &str,
        radial_weights: Option<&str>,
        use_target_transform: bool,
        response: Option<&str>,
    ) -> String {
        self.inner.to_mboostrs_formula(
            include_interactions,
            include_indices,
            include_residual_tree,
            include_radial,
            radial_kernel,
            radial_weights,
            use_target_transform,
            response,
        )
    }

    #[pyo3(signature = (
        *,
        radial_kernel="matern32",
        include_radial=true,
        include_tree=true,
        tree_maxdepth=5,
        max_tree_features=12,
    ))]
    fn to_mboostrs_stages(
        &self,
        radial_kernel: &str,
        include_radial: bool,
        include_tree: bool,
        tree_maxdepth: usize,
        max_tree_features: usize,
    ) -> BTreeMap<String, String> {
        self.inner.to_mboostrs_stages(
            radial_kernel,
            include_radial,
            include_tree,
            tree_maxdepth,
            max_tree_features,
        )
    }

    #[pyo3(signature = (df, *, include_indices=true))]
    fn apply_transforms(
        &self,
        df: &Bound<'_, PyAny>,
        include_indices: bool,
    ) -> PyResult<Py<PyAny>> {
        // Columns the add-on cannot read, such as dates, pass through.
        let (frame, _) = readable_columns(df, "df")?;
        let out = self
            .inner
            .apply_transforms(&frame, include_indices)
            .map_err(polars_error)?;
        let added: Vec<String> = out
            .get_column_names()
            .iter()
            .map(|c| c.to_string())
            .filter(|c| frame.column(c).is_err())
            .collect();
        if added.is_empty() {
            return Ok(df.clone().unbind());
        }
        let added = PyDataFrame(out.select(added).map_err(polars_error)?);
        Ok(df.call_method1("hstack", (added,))?.unbind())
    }

    fn to_digest(&self) -> String {
        self.inner.to_digest()
    }

    fn to_json(&self) -> PyResult<String> {
        self.inner
            .to_json()
            .map_err(|err| PyRuntimeError::new_err(err.to_string()))
    }

    fn to_dict<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let json = self
            .inner
            .to_json()
            .map_err(|err| PyRuntimeError::new_err(err.to_string()))?;
        py.import("json")?.call_method1("loads", (json,))
    }

    fn __str__(&self) -> String {
        self.inner.to_digest()
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn discover_dgp_spec_impl(
    model: &KumoModel,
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
) -> PyResult<DgpSpec> {
    model.require_regression()?;
    let wanted = features.as_ref().map(|f| {
        f.iter()
            .cloned()
            .chain([target.to_string()])
            .collect::<Vec<_>>()
    });
    let frame = extract_columns(df, "df", wanted.as_deref())?;
    let opts = DgpSpecOptions {
        num_estimators: num_estimators.max(1),
        max_rows: max_rows.max(32),
        seed,
        include_interactions,
        include_indices,
        max_features: max_features.max(1),
        max_interactions,
        max_indices,
        shadow_factor: shadow_factor.max(1.0),
        min_sensitivity: min_sensitivity.max(0.0),
        min_interaction_share: min_interaction_share.max(0.0),
        ale_bins: ale_bins.clamp(4, 30),
        ale2_bins: ale2_bins.clamp(3, 10),
    };
    let engine = Arc::clone(&model.engine);
    let target_owned = target.to_string();
    let data =
        py.detach(move || run_dgp_spec_discovery(engine, &frame, &target_owned, features, opts))?;
    Ok(DgpSpec { inner: data })
}

/// Standalone function wrapper for `KumoModel.discover_dgp_spec(...)`.
#[pyfunction]
#[pyo3(signature = (
    model,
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
pub(crate) fn discover_dgp_spec(
    py: Python<'_>,
    model: PyRef<'_, KumoModel>,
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
) -> PyResult<DgpSpec> {
    discover_dgp_spec_impl(
        &model,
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

/// Standalone function wrapper for `KumoFitted.sensitivity(...)`.
#[pyfunction]
#[pyo3(signature = (fitted, baseline, *, context=None, grid_size=7, quantiles=None))]
pub(crate) fn inspect_fitted(
    py: Python<'_>,
    fitted: PyRef<'_, KumoFitted>,
    baseline: &Bound<'_, PyAny>,
    context: Option<&Bound<'_, PyAny>>,
    grid_size: usize,
    quantiles: Option<Vec<f64>>,
) -> PyResult<SensitivityReport> {
    inspect_fitted_impl(&fitted, py, baseline, context, grid_size, quantiles)
}

/// Standalone function wrapper for `KumoFitted.intervene(...)`.
#[pyfunction]
#[pyo3(signature = (fitted, baseline, interventions, *, quantiles=None))]
pub(crate) fn intervene_fitted(
    py: Python<'_>,
    fitted: PyRef<'_, KumoFitted>,
    baseline: &Bound<'_, PyAny>,
    interventions: &Bound<'_, PyAny>,
    quantiles: Option<Vec<f64>>,
) -> PyResult<PyDataFrame> {
    intervene_fitted_impl(&fitted, py, baseline, interventions, quantiles)
}

/// Standalone function wrapper for `KumoModel.discover_causal_graph(...)`.
#[pyfunction]
#[pyo3(signature = (
    model,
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
pub(crate) fn discover_causal_graph(
    py: Python<'_>,
    model: PyRef<'_, KumoModel>,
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
) -> PyResult<CausalGraph> {
    discover_causal_graph_impl(
        &model,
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

/// Native RBF-HSIC statistic and Gretton–Gamma p-value.
#[pyfunction]
pub(crate) fn _hsic_rbf_gamma(x: Vec<f64>, y: Vec<f64>) -> (f64, f64) {
    stats::hsic_rbf_gamma(&x, &y)
}

/// Native per-row CRPS from observed targets and quantile columns.
#[pyfunction]
pub(crate) fn _crps_quantiles(y: Vec<f64>, quantiles: Vec<Vec<f64>>, probs: Vec<f64>) -> Vec<f64> {
    stats::crps_quantiles(&y, &quantiles, &probs)
}

/// Native one-sided paired Student-t test of mean(deltas) > 0.
#[pyfunction]
pub(crate) fn _paired_t_sf(deltas: Vec<f64>) -> (f64, f64, f64) {
    stats::paired_t_sf(&deltas)
}

/// Native tie-aware Spearman rank correlation.
#[pyfunction]
pub(crate) fn _spearman_corr(x: Vec<f64>, y: Vec<f64>) -> f64 {
    stats::spearman_corr(&x, &y)
}

/// The columns this add-on can read, and the names and types of the others.
fn readable_columns(
    obj: &Bound<'_, PyAny>,
    name: &str,
) -> PyResult<(DataFrame, Vec<(String, String)>)> {
    if let Ok(df) = obj.extract::<PyDataFrame>() {
        return Ok((df.0, Vec::new()));
    }
    let polars = obj.py().import("polars")?.getattr("DataFrame")?;
    if !obj.is_instance(&polars)? {
        return Err(PyTypeError::new_err(format!(
            "{name} must be a polars.DataFrame"
        )));
    }
    let (mut good, mut bad) = (Vec::new(), Vec::new());
    for column in obj.getattr("columns")?.extract::<Vec<String>>()? {
        if obj
            .get_item(vec![column.clone()])?
            .extract::<PyDataFrame>()
            .is_ok()
        {
            good.push(column);
        } else {
            let kind = obj.get_item(&column)?.getattr("dtype")?.str()?.to_string();
            bad.push((column, kind));
        }
    }
    let frame = obj.get_item(good)?.extract::<PyDataFrame>()?.0;
    Ok((frame, bad))
}

/// A frame for an analysis of `wanted` columns (all of them for `None`).
/// Columns that cannot be read are left out when they are not wanted, and are
/// named in the error otherwise.
fn extract_columns(
    obj: &Bound<'_, PyAny>,
    name: &str,
    wanted: Option<&[String]>,
) -> PyResult<DataFrame> {
    let (frame, bad) = readable_columns(obj, name)?;
    let needed: Vec<String> = bad
        .iter()
        .filter(|(c, _)| wanted.is_none_or(|w| w.contains(c)))
        .map(|(c, kind)| format!("{c:?} ({kind})"))
        .collect();
    if needed.is_empty() {
        Ok(frame)
    } else {
        Err(PyTypeError::new_err(format!(
            "Kumo cannot read these columns of {name}: {}. Leave them out, or convert them to \
             numbers or labels (for a date, the number of days since the first one or its weekday)",
            needed.join(", ")
        )))
    }
}

fn extract_dataframe(obj: &Bound<'_, PyAny>, name: &str) -> PyResult<DataFrame> {
    extract_columns(obj, name, None)
}

fn extract_temporal_order(obj: Option<&Bound<'_, PyAny>>) -> PyResult<Option<Vec<Vec<String>>>> {
    let Some(seq) = obj else {
        return Ok(None);
    };
    if seq.is_instance_of::<PyString>() || seq.is_instance_of::<PyBytes>() {
        return Err(PyValueError::new_err(
            "temporal_order must be a sequence of column names or column-name groups",
        ));
    }
    let mut tiers = Vec::new();
    for item in seq.try_iter()? {
        let item = item?;
        if let Ok(col) = item.extract::<String>() {
            tiers.push(vec![col]);
        } else {
            let mut group = Vec::new();
            for sub in item.try_iter()? {
                group.push(sub?.extract::<String>()?);
            }
            tiers.push(group);
        }
    }
    Ok(Some(tiers))
}

fn extract_interventions(obj: &Bound<'_, PyAny>) -> PyResult<Vec<InterventionFactor>> {
    let mapping = obj.cast::<PyMapping>().map_err(|_| {
        PyValueError::new_err("interventions must be a non-empty mapping of feature -> values")
    })?;
    let items = mapping.items()?;
    if items.is_empty() {
        return Err(PyValueError::new_err(
            "interventions must be a non-empty mapping of feature -> values",
        ));
    }
    let mut factors = Vec::with_capacity(items.len());
    for pair in items.iter() {
        let (name, raw_vals): (String, Bound<'_, PyAny>) = pair.extract()?;
        let values = if raw_vals.is_instance_of::<PyString>()
            || raw_vals.is_instance_of::<PyBytes>()
            || raw_vals.try_iter().is_err()
        {
            vec![extract_intervention_value(&raw_vals)?]
        } else {
            let mut vals = Vec::new();
            for elem in raw_vals.try_iter()? {
                vals.push(extract_intervention_value(&elem?)?);
            }
            vals
        };
        if values.is_empty() {
            return Err(PyValueError::new_err(format!(
                "interventions[{name:?}] must not be empty"
            )));
        }
        factors.push(InterventionFactor { name, values });
    }
    Ok(factors)
}

fn extract_intervention_value(val: &Bound<'_, PyAny>) -> PyResult<InterventionValue> {
    if val.is_none() {
        return Ok(InterventionValue::Null);
    }
    if val.is_instance_of::<PyBool>() {
        return Ok(InterventionValue::Bool(val.extract::<bool>()?));
    }
    if let Ok(i) = val.extract::<i64>() {
        return Ok(InterventionValue::Int(i));
    }
    if let Ok(f) = val.extract::<f64>() {
        return Ok(InterventionValue::Float(f));
    }
    if let Ok(s) = val.extract::<String>() {
        return Ok(InterventionValue::Str(s));
    }
    Ok(InterventionValue::Str(val.str()?.to_string()))
}
