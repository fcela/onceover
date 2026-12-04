//! Pure-Rust five-stage causal discovery engine over Kumo's in-context predictive distributions.
//!
//! 1. One-at-a-time (OAT) / ICE experimental design with shadow-null calibration
//!    to screen a sparse Markov-blanket candidate graph (with optional single-fit
//!    `target=` local Markov-blanket acceleration).
//! 2. PC-stable on-manifold conditional independence pruning using strictly proper
//!    scoring rules (CRPS for numeric targets, log-loss for categorical targets)
//!    with complete-case conditioning and temporal conditioning guards.
//! 3. Domain priors, Conservative PC (CPC) collider confirmation, and Meek rules R1–R4.
//! 4. Cross-fitted additive-noise (ANM) and location-scale quantile residual
//!    independence tests (RBF-HSIC with Gretton–Gamma calibration), with honest
//!    abstention on Markov-equivalent or confounded pairs.
//! 5. Clean parent-only structural experimental design for direct interventional
//!    effects, interaction strength, shapes, and response curves.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::time::Instant;

use paddock_models::kumo::recipe::{Cell, MAX_ESTIMATORS, RawTable};
use polars::prelude::*;
use pyo3::PyResult;
use pyo3::exceptions::PyValueError;
use rand::seq::SliceRandom;
use rand::{Rng, SeedableRng};
use rand_chacha::ChaCha8Rng;

use crate::causal::doe::{
    DEFAULT_OAT_PROBS, FactorGrid, build_oat_query_rows, summarize_oat_classification,
    summarize_oat_regression,
};
use crate::causal::graph::{
    CausalCoverage, CausalGraphData, EdgeRecord, NodeRecord, PrunedEdgeRecord, ResponseCurveRecord,
    SensitivityEdgeRecord,
};
use crate::causal::stats::{
    classify_shape, crps_quantiles, hsic_rbf_gamma, paired_t_sf, quantile_grid, sorted_quantile,
    std_dev,
};
use crate::prediction::{MAX_CELLS, MAX_CONTEXT, level_index};
use crate::scoring::polars_error;

const EVAL_PROBS: [f64; 19] = [
    0.05, 0.10, 0.15, 0.20, 0.25, 0.30, 0.35, 0.40, 0.45, 0.50, 0.55, 0.60, 0.65, 0.70, 0.75, 0.80,
    0.85, 0.90, 0.95,
];

/// Abstract predictive oracle used by the causal discovery engine.
///
/// Implemented by `KumoEngineOracle` for live GPU/CPU inference and by analytic
/// mock oracles in pure-Rust unit tests.
pub(crate) trait CausalOracle {
    fn device_name(&self) -> &str;
    fn has_classifier(&self) -> bool;

    fn predict_regression(
        &self,
        context: RawTable,
        query: Vec<Vec<Cell>>,
        probs: &[f64],
        num_estimators: usize,
        seed: u64,
    ) -> PyResult<Vec<Vec<f64>>>;

    fn predict_classification(
        &self,
        context: RawTable,
        query: Vec<Vec<Cell>>,
        num_estimators: usize,
        seed: u64,
    ) -> PyResult<(Vec<String>, Vec<Vec<f64>>)>;
}

#[derive(Clone, Debug)]
pub(crate) struct CausalOptions {
    pub columns: Option<Vec<String>>,
    pub target: Option<String>,
    pub temporal_order: Option<Vec<Vec<String>>>,
    pub forbidden_edges: Vec<(String, String)>,
    pub required_edges: Vec<(String, String)>,
    pub num_estimators: usize,
    pub max_rows: usize,
    pub seed: u64,
    pub alpha_ci: f64,
    pub min_skill: f64,
    pub alpha_orient: f64,
    pub max_cond_size: usize,
    pub oat_baselines: usize,
    pub oat_grid: usize,
    pub compute_mechanisms: bool,
}

impl Default for CausalOptions {
    fn default() -> Self {
        Self {
            columns: None,
            target: None,
            temporal_order: None,
            forbidden_edges: Vec::new(),
            required_edges: Vec::new(),
            num_estimators: 2,
            max_rows: 768,
            seed: 0,
            alpha_ci: 0.01,
            min_skill: 0.02,
            alpha_orient: 0.01,
            max_cond_size: 2,
            oat_baselines: 24,
            oat_grid: 7,
            compute_mechanisms: true,
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) enum ColValues {
    Numeric(Vec<Option<f64>>),
    Categorical(Vec<Option<String>>),
}

#[derive(Clone, Debug)]
pub(crate) struct ColData {
    pub name: String,
    pub dtype: String,
    pub values: ColValues,
}

impl ColData {
    fn is_cat(&self) -> bool {
        matches!(self.values, ColValues::Categorical(_))
    }

    fn len(&self) -> usize {
        match &self.values {
            ColValues::Numeric(v) => v.len(),
            ColValues::Categorical(v) => v.len(),
        }
    }

    fn is_valid_at(&self, row: usize) -> bool {
        match &self.values {
            ColValues::Numeric(v) => v[row].is_some_and(f64::is_finite),
            ColValues::Categorical(v) => v[row].is_some(),
        }
    }

    fn cell_at(&self, row: usize) -> Cell {
        match &self.values {
            ColValues::Numeric(v) => v[row]
                .filter(|x| x.is_finite())
                .map_or(Cell::Missing, Cell::Number),
            ColValues::Categorical(v) => v[row]
                .as_ref()
                .map_or(Cell::Missing, |s| Cell::Text(s.clone())),
        }
    }

    fn subset(&self, indices: &[usize]) -> Self {
        let values = match &self.values {
            ColValues::Numeric(v) => ColValues::Numeric(indices.iter().map(|&i| v[i]).collect()),
            ColValues::Categorical(v) => {
                ColValues::Categorical(indices.iter().map(|&i| v[i].clone()).collect())
            }
        };
        Self {
            name: self.name.clone(),
            dtype: self.dtype.clone(),
            values,
        }
    }

    fn finite_floats(&self) -> Vec<f64> {
        match &self.values {
            ColValues::Numeric(v) => v
                .iter()
                .flatten()
                .copied()
                .filter(|x| x.is_finite())
                .collect(),
            ColValues::Categorical(_) => Vec::new(),
        }
    }

    fn sorted_unique_labels(&self, limit: usize) -> Vec<Option<String>> {
        match &self.values {
            ColValues::Categorical(v) => {
                let uniq: BTreeSet<String> = v.iter().flatten().cloned().collect();
                let mut out: Vec<Option<String>> = uniq.into_iter().take(limit).map(Some).collect();
                if out.is_empty() {
                    out.push(None);
                }
                out
            }
            ColValues::Numeric(_) => vec![None],
        }
    }

    fn to_factor_grid(&self, grid_size: usize) -> FactorGrid {
        if self.is_cat() {
            FactorGrid::Categorical(self.sorted_unique_labels(grid_size))
        } else {
            let (values, probs) = quantile_grid(&self.finite_floats(), grid_size);
            FactorGrid::Numeric { values, probs }
        }
    }
}

/// Extract validated columns from a Polars DataFrame into pure-Rust column storage.
pub(crate) fn extract_table_from_polars(
    df: &DataFrame,
    requested_columns: Option<&[String]>,
) -> PyResult<(Vec<ColData>, BTreeMap<String, String>)> {
    let mut skipped = BTreeMap::new();
    let mut cols = Vec::new();

    if let Some(req) = requested_columns {
        let mut seen = HashSet::new();
        for name in req {
            if !seen.insert(name.as_str()) {
                return Err(PyValueError::new_err("columns must not contain duplicates"));
            }
            let column = df.column(name).map_err(|_| {
                PyValueError::new_err(format!("column {name:?} not found in DataFrame"))
            })?;
            let dt = column.dtype();
            let is_cat = is_categorical_dtype(dt);
            let is_num = dt.is_primitive_numeric();
            if !is_cat && !is_num {
                return Err(PyValueError::new_err(format!(
                    "column {name:?} has unsupported dtype {dt}; use numeric, boolean, string, or categorical columns"
                )));
            }
            let col_data = extract_single_column(column, is_cat)?;
            let (valid_n, n_uniq) = count_valid_and_unique(&col_data);
            if valid_n < 16 {
                return Err(PyValueError::new_err(format!(
                    "column {name:?} has fewer than 16 non-null values"
                )));
            }
            if n_uniq < 2 {
                return Err(PyValueError::new_err(format!(
                    "column {name:?} is constant"
                )));
            }
            cols.push(col_data);
        }
        return Ok((cols, skipped));
    }

    for column in df.columns() {
        let name = column.name().to_string();
        let dt = column.dtype();
        let is_cat = is_categorical_dtype(dt);
        let is_num = dt.is_primitive_numeric();
        if !is_cat && !is_num {
            skipped.insert(name, format!("unsupported dtype {dt}"));
            continue;
        }
        let col_data = extract_single_column(column, is_cat)?;
        let (valid_n, n_uniq) = count_valid_and_unique(&col_data);
        if valid_n < 20 {
            skipped.insert(name, "too few non-null values".to_string());
            continue;
        }
        if n_uniq < 2 {
            skipped.insert(name, "constant".to_string());
            continue;
        }
        if is_cat && n_uniq > 64.min((valid_n / 2).max(32)) {
            skipped.insert(
                name,
                format!("high-cardinality categorical ({n_uniq} levels)"),
            );
            continue;
        }
        if is_num {
            let vals = col_data.finite_floats();
            if vals.len() < 20 || std_dev(&vals) < 1e-12 {
                skipped.insert(name, "constant or non-finite".to_string());
                continue;
            }
        }
        cols.push(col_data);
    }

    Ok((cols, skipped))
}

fn is_categorical_dtype(dtype: &DataType) -> bool {
    matches!(
        dtype,
        DataType::Boolean | DataType::String | DataType::Categorical(..) | DataType::Enum(..)
    )
}

fn extract_single_column(column: &Column, is_cat: bool) -> PyResult<ColData> {
    let name = column.name().to_string();
    let dtype = format!("{}", column.dtype());
    let values = if is_cat {
        let casted = column.cast(&DataType::String).map_err(polars_error)?;
        let vec = casted
            .str()
            .map_err(polars_error)?
            .iter()
            .map(|opt| opt.map(str::to_owned))
            .collect();
        ColValues::Categorical(vec)
    } else {
        let casted = column.cast(&DataType::Float64).map_err(polars_error)?;
        let vec = casted
            .f64()
            .map_err(polars_error)?
            .iter()
            .map(|opt| opt.filter(|v| v.is_finite()))
            .collect();
        ColValues::Numeric(vec)
    };
    Ok(ColData {
        name,
        dtype,
        values,
    })
}

fn count_valid_and_unique(col: &ColData) -> (usize, usize) {
    match &col.values {
        ColValues::Categorical(vals) => {
            let mut valid = 0usize;
            let mut uniq = HashSet::new();
            for s in vals.iter().flatten() {
                valid += 1;
                uniq.insert(s.as_str());
            }
            (valid, uniq.len())
        }
        ColValues::Numeric(vals) => {
            let mut valid = 0usize;
            let mut uniq = HashSet::new();
            for v in vals.iter().flatten() {
                if v.is_finite() {
                    valid += 1;
                    // Normalize -0.0 to 0.0 for uniqueness checks.
                    let norm = if *v == 0.0 { 0.0_f64 } else { *v };
                    uniq.insert(norm.to_bits());
                }
            }
            (valid, uniq.len())
        }
    }
}

/// Entry point from Polars DataFrame + any `CausalOracle`.
pub(crate) fn run_causal_discovery_polars<O: CausalOracle>(
    oracle: &O,
    df: &DataFrame,
    options: CausalOptions,
) -> PyResult<CausalGraphData> {
    if df.height() < 32 {
        return Err(PyValueError::new_err(
            "discover_causal_graph requires at least 32 rows",
        ));
    }
    let rows_total = df.height();
    let (cols, skipped) = extract_table_from_polars(df, options.columns.as_deref())?;
    run_causal_discovery(oracle, cols, skipped, rows_total, options)
}

/// Pure-Rust entry point operating directly on extracted columns + any `CausalOracle`.
pub(crate) fn run_causal_discovery<O: CausalOracle>(
    oracle: &O,
    columns_data: Vec<ColData>,
    columns_skipped: BTreeMap<String, String>,
    rows_total: usize,
    options: CausalOptions,
) -> PyResult<CausalGraphData> {
    validate_options(&options)?;
    if rows_total < 32 {
        return Err(PyValueError::new_err(
            "discover_causal_graph requires at least 32 rows",
        ));
    }
    if columns_data.len() < 2 {
        return Err(PyValueError::new_err(format!(
            "discover_causal_graph requires at least 2 eligible columns; found {}",
            columns_data.len()
        )));
    }
    let col_names: Vec<String> = columns_data.iter().map(|c| c.name.clone()).collect();
    let col_set: HashSet<&str> = col_names.iter().map(String::as_str).collect();

    if let Some(ref target) = options.target
        && !col_set.contains(target.as_str())
    {
        return Err(PyValueError::new_err(format!(
            "target {target:?} is not among the analyzed columns {col_names:?}"
        )));
    }

    // Parse domain priors.
    let mut tier: HashMap<String, usize> = HashMap::new();
    if let Some(ref temporal) = options.temporal_order {
        for (tier_idx, group) in temporal.iter().enumerate() {
            for col in group {
                if !col_set.contains(col.as_str()) {
                    return Err(PyValueError::new_err(format!(
                        "temporal_order column {col:?} is not in analyzed columns"
                    )));
                }
                if tier.contains_key(col) {
                    return Err(PyValueError::new_err(format!(
                        "temporal_order repeats column {col:?}"
                    )));
                }
                tier.insert(col.clone(), tier_idx);
            }
        }
    }

    let mut forbidden: HashSet<(String, String)> = HashSet::new();
    for (u, v) in &options.forbidden_edges {
        if !col_set.contains(u.as_str()) || !col_set.contains(v.as_str()) || u == v {
            return Err(PyValueError::new_err(format!(
                "invalid forbidden edge ({u:?}, {v:?})"
            )));
        }
        forbidden.insert((u.clone(), v.clone()));
    }
    for u in &col_names {
        for v in &col_names {
            if u != v
                && let (Some(&tu), Some(&tv)) = (tier.get(u), tier.get(v))
                && tu > tv
            {
                forbidden.insert((u.clone(), v.clone()));
            }
        }
    }

    let mut required: Vec<(String, String)> = Vec::new();
    let mut seen_req: HashSet<(String, String)> = HashSet::new();
    for (u, v) in &options.required_edges {
        if !col_set.contains(u.as_str()) || !col_set.contains(v.as_str()) || u == v {
            return Err(PyValueError::new_err(format!(
                "invalid required edge ({u:?}, {v:?})"
            )));
        }
        if forbidden.contains(&(u.clone(), v.clone())) {
            return Err(PyValueError::new_err(format!(
                "required edge ({u:?}, {v:?}) conflicts with forbidden/temporal priors"
            )));
        }
        if seen_req.contains(&(v.clone(), u.clone())) {
            return Err(PyValueError::new_err(format!(
                "required_edges contains both ({u:?}, {v:?}) and ({v:?}, {u:?})"
            )));
        }
        if seen_req.insert((u.clone(), v.clone())) {
            required.push((u.clone(), v.clone()));
        }
    }

    // Deterministic subsample and 2-fold split.
    let height = columns_data[0].len();
    let use_n = height.min(options.max_rows);
    let max_ctx_by_cells = (MAX_CELLS / (col_names.len() + 2).max(1))
        .saturating_sub(64)
        .max(16);
    let half = (use_n / 2).min(max_ctx_by_cells).min(MAX_CONTEXT);
    if half < 16 {
        return Err(PyValueError::new_err(
            "too many columns for Kumo's context cell limit; pass a smaller `columns` subset",
        ));
    }

    let mut rng = ChaCha8Rng::seed_from_u64(options.seed);
    let mut indices: Vec<usize> = (0..height).collect();
    indices.shuffle(&mut rng);
    let fold_a_idx = &indices[..half];
    let fold_b_idx = &indices[half..2 * half];
    let rows_used = 2 * half;

    let mut fold_a = HashMap::with_capacity(columns_data.len());
    let mut fold_b = HashMap::with_capacity(columns_data.len());
    for col in &columns_data {
        fold_a.insert(col.name.clone(), col.subset(fold_a_idx));
        fold_b.insert(col.name.clone(), col.subset(fold_b_idx));
    }

    let mut runner = DiscoveryRunner {
        oracle,
        options,
        rows_total,
        rows_used,
        columns: col_names,
        columns_skipped,
        tier,
        forbidden,
        required,
        fold_a,
        fold_b,
        fold_cache: HashMap::new(),
        kumo_fits: 0,
    };
    runner.run()
}

fn validate_options(options: &CausalOptions) -> PyResult<()> {
    if !(1..=MAX_ESTIMATORS).contains(&options.num_estimators) {
        return Err(PyValueError::new_err(format!(
            "num_estimators must be 1–{MAX_ESTIMATORS}"
        )));
    }
    if !(0.0 < options.alpha_ci && options.alpha_ci < 1.0)
        || !(0.0 < options.alpha_orient && options.alpha_orient < 1.0)
    {
        return Err(PyValueError::new_err(
            "alpha_ci and alpha_orient must be between 0 and 1",
        ));
    }
    if options.min_skill < 0.0 || !options.min_skill.is_finite() {
        return Err(PyValueError::new_err("min_skill must be non-negative"));
    }
    if options.max_rows < 32 {
        return Err(PyValueError::new_err("max_rows must be at least 32"));
    }
    if options.oat_baselines < 2 || options.oat_grid < 2 {
        return Err(PyValueError::new_err(
            "oat_baselines and oat_grid must be at least 2",
        ));
    }
    Ok(())
}

type FoldEval = (Vec<f64>, Vec<Vec<f64>>, Vec<f64>, Vec<f64>);

struct OatStageResult {
    sens: HashMap<(String, String), f64>,
    inter: HashMap<(String, String), f64>,
    mono: HashMap<(String, String), Option<f64>>,
    shape_map: HashMap<(String, String), String>,
    null_max: HashMap<String, f64>,
}

struct DiscoveryRunner<'a, O: CausalOracle> {
    oracle: &'a O,
    options: CausalOptions,
    rows_total: usize,
    rows_used: usize,
    columns: Vec<String>,
    columns_skipped: BTreeMap<String, String>,
    tier: HashMap<String, usize>,
    forbidden: HashSet<(String, String)>,
    required: Vec<(String, String)>,
    fold_a: HashMap<String, ColData>,
    fold_b: HashMap<String, ColData>,
    fold_cache: HashMap<(usize, String, Vec<String>), FoldEval>,
    kumo_fits: usize,
}

impl<'a, O: CausalOracle> DiscoveryRunner<'a, O> {
    fn is_cat(&self, col: &str) -> bool {
        self.fold_a[col].is_cat()
    }

    fn can_predict(&self, col: &str) -> bool {
        !self.is_cat(col) || self.oracle.has_classifier()
    }

    fn fold(&self, fold_id: usize) -> (&HashMap<String, ColData>, &HashMap<String, ColData>) {
        if fold_id == 0 {
            (&self.fold_a, &self.fold_b)
        } else {
            (&self.fold_b, &self.fold_a)
        }
    }

    fn eval_fold(
        &mut self,
        fold_id: usize,
        target: &str,
        features: &[String],
    ) -> PyResult<FoldEval> {
        let mut sorted_feats = features.to_vec();
        sorted_feats.sort();
        let key = (fold_id, target.to_string(), sorted_feats.clone());
        if let Some(cached) = self.fold_cache.get(&key) {
            return Ok(cached.clone());
        }

        let (train_map, eval_map) = self.fold(fold_id);
        let tr_target = &train_map[target];
        let ev_target = &eval_map[target];
        let n_tr_all = tr_target.len();
        let n_ev_all = ev_target.len();

        let tr_rows: Vec<usize> = (0..n_tr_all)
            .filter(|&r| tr_target.is_valid_at(r))
            .collect();
        let ev_rows: Vec<usize> = (0..n_ev_all)
            .filter(|&r| ev_target.is_valid_at(r))
            .collect();

        let res = if self.is_cat(target) {
            let y_tr: Vec<String> = match &tr_target.values {
                ColValues::Categorical(v) => tr_rows.iter().filter_map(|&r| v[r].clone()).collect(),
                ColValues::Numeric(_) => unreachable!(),
            };
            let y_ev: Vec<String> = match &ev_target.values {
                ColValues::Categorical(v) => ev_rows.iter().filter_map(|&r| v[r].clone()).collect(),
                ColValues::Numeric(_) => unreachable!(),
            };

            let unique_tr_classes: HashSet<&str> = y_tr.iter().map(String::as_str).collect();
            if sorted_feats.is_empty() || tr_rows.len() < 2 || unique_tr_classes.len() < 2 {
                let mut counts: HashMap<&str, usize> = HashMap::new();
                for lbl in &y_tr {
                    *counts.entry(lbl.as_str()).or_insert(0) += 1;
                }
                let n_tr = y_tr.len() as f64;
                let k_cls = counts.len().max(1) as f64;
                let ll: Vec<f64> = y_ev
                    .iter()
                    .map(|lbl| {
                        let c = *counts.get(lbl.as_str()).unwrap_or(&0) as f64;
                        -((c + 0.5) / (n_tr + 0.5 * k_cls)).ln()
                    })
                    .collect();
                (ll.clone(), Vec::new(), Vec::new(), ll)
            } else {
                let raw = build_raw_table(train_map, target, &sorted_feats, &tr_rows);
                let query = build_query_cells(eval_map, &sorted_feats, &ev_rows);
                let (labels, prob_cols) = self.oracle.predict_classification(
                    raw,
                    query,
                    self.options.num_estimators,
                    self.options.seed + fold_id as u64,
                )?;
                self.kumo_fits += 1;
                let label_idx: HashMap<&str, usize> = labels
                    .iter()
                    .enumerate()
                    .map(|(i, l)| (l.as_str(), i))
                    .collect();
                let mut ll = Vec::with_capacity(y_ev.len());
                for (i, lbl) in y_ev.iter().enumerate() {
                    let p = label_idx
                        .get(lbl.as_str())
                        .map_or(1e-3, |&ci| prob_cols[ci][i]);
                    ll.push(-(p.clamp(1e-3, 1.0)).ln());
                }
                (ll.clone(), Vec::new(), Vec::new(), ll)
            }
        } else {
            let y_tr: Vec<f64> = match &tr_target.values {
                ColValues::Numeric(v) => tr_rows.iter().filter_map(|&r| v[r]).collect(),
                ColValues::Categorical(_) => unreachable!(),
            };
            let y_ev: Vec<f64> = match &ev_target.values {
                ColValues::Numeric(v) => ev_rows.iter().filter_map(|&r| v[r]).collect(),
                ColValues::Categorical(_) => unreachable!(),
            };

            if sorted_feats.is_empty() || tr_rows.len() < 2 {
                let mut ordered = y_tr.clone();
                ordered.sort_by(f64::total_cmp);
                let q_cols_lists: Vec<Vec<f64>> = EVAL_PROBS
                    .iter()
                    .map(|&p| vec![sorted_quantile(&ordered, p); y_ev.len()])
                    .collect();
                let mean_val = y_tr.iter().sum::<f64>() / y_tr.len().max(1) as f64;
                let means = vec![mean_val; y_ev.len()];
                let crps = crps_quantiles(&y_ev, &q_cols_lists, &EVAL_PROBS);
                (means, q_cols_lists, y_ev, crps)
            } else {
                let raw = build_raw_table(train_map, target, &sorted_feats, &tr_rows);
                let query = build_query_cells(eval_map, &sorted_feats, &ev_rows);
                let mut cols = self.oracle.predict_regression(
                    raw,
                    query,
                    &EVAL_PROBS,
                    self.options.num_estimators,
                    self.options.seed + fold_id as u64,
                )?;
                self.kumo_fits += 1;
                let means = cols.remove(0);
                let crps = crps_quantiles(&y_ev, &cols, &EVAL_PROBS);
                (means, cols, y_ev, crps)
            }
        };

        self.fold_cache.insert(key, res.clone());
        Ok(res)
    }

    fn test_dir_adaptive(
        &mut self,
        x: &str,
        y: &str,
        cond: &[String],
        alpha: f64,
    ) -> PyResult<(bool, f64, f64)> {
        if !self.can_predict(y) {
            return Ok((false, 0.0, 1.0));
        }

        let (s0_a, s1_a) = self.score_fold_complete(0, x, y, cond)?;
        if s0_a.len() < 16 {
            return Ok((false, 0.0, 1.0));
        }
        let d_a: Vec<f64> = s0_a.iter().zip(&s1_a).map(|(a, b)| a - b).collect();
        let (mean_d_a, _, p_a) = paired_t_sf(&d_a);
        let base_a = s0_a.iter().sum::<f64>() / s0_a.len() as f64;
        let gain_a = mean_d_a / base_a.max(1e-12);

        if p_a < alpha * 0.1 && gain_a >= self.options.min_skill * 1.5 {
            return Ok((true, gain_a, p_a));
        }
        if gain_a < self.options.min_skill * 0.4 && p_a > 0.15 {
            return Ok((false, gain_a, p_a));
        }

        let (s0_b, s1_b) = self.score_fold_complete(1, x, y, cond)?;
        let mut s0 = s0_a;
        s0.extend(s0_b);
        let mut s1 = s1_a;
        s1.extend(s1_b);
        if s0.len() < 16 {
            return Ok((false, 0.0, 1.0));
        }
        let d: Vec<f64> = s0.iter().zip(&s1).map(|(a, b)| a - b).collect();
        let (mean_d, _, p) = paired_t_sf(&d);
        let base = s0.iter().sum::<f64>() / s0.len() as f64;
        let gain = mean_d / base.max(1e-12);
        Ok((p < alpha && gain >= self.options.min_skill, gain, p))
    }

    fn score_fold_complete(
        &mut self,
        fold_id: usize,
        x: &str,
        y: &str,
        cond: &[String],
    ) -> PyResult<(Vec<f64>, Vec<f64>)> {
        let mut cond_plus_x = cond.to_vec();
        cond_plus_x.push(x.to_string());

        let (_, _, _, s0) = self.eval_fold(fold_id, y, cond)?;
        let (_, _, _, s1) = self.eval_fold(fold_id, y, &cond_plus_x)?;

        let (_, eval_map) = self.fold(fold_id);
        let ev_y = &eval_map[y];
        let mut f0 = Vec::with_capacity(s0.len());
        let mut f1 = Vec::with_capacity(s1.len());
        let mut ev_pos = 0usize;
        for row in 0..ev_y.len() {
            if !ev_y.is_valid_at(row) {
                continue;
            }
            let all_ok = cond_plus_x.iter().all(|c| eval_map[c].is_valid_at(row));
            if all_ok {
                f0.push(s0[ev_pos]);
                f1.push(s1[ev_pos]);
            }
            ev_pos += 1;
        }
        Ok((f0, f1))
    }

    fn test_ci(
        &mut self,
        u: &str,
        v: &str,
        cond: &[String],
        preferred_target: Option<&str>,
    ) -> PyResult<(bool, f64, f64)> {
        let alpha_pair = self.options.alpha_ci / 2.0;
        let (first, second) = if preferred_target == Some(u) {
            ((v, u), (u, v))
        } else {
            ((u, v), (v, u))
        };

        let (dep1, g1, p1) = self.test_dir_adaptive(first.0, first.1, cond, alpha_pair)?;
        if dep1 {
            return Ok((true, g1, (p1 * 2.0).min(1.0)));
        }
        let (dep2, g2, p2) = self.test_dir_adaptive(second.0, second.1, cond, alpha_pair)?;
        Ok((dep2, g1.max(g2), (p1.min(p2) * 2.0).min(1.0)))
    }

    fn stage1_oat_for_targets(
        &mut self,
        targets: &[String],
        feature_pool: &[String],
    ) -> PyResult<OatStageResult> {
        let mut rng = ChaCha8Rng::seed_from_u64(self.options.seed + 99);
        let n_a = self.fold_a[&self.columns[0]].len();
        let n_b = self.fold_b[&self.columns[0]].len();
        let base_n = self.options.oat_baselines.min(n_b);

        let shadow_norm_a = sample_normals(&mut rng, n_a);
        let shadow_unif_a = sample_uniforms(&mut rng, n_a);
        let shadow_norm_b = sample_normals(&mut rng, base_n);
        let shadow_unif_b = sample_uniforms(&mut rng, base_n);

        let mut ctx_map: HashMap<String, ColData> = HashMap::with_capacity(feature_pool.len() + 2);
        let mut base_map: HashMap<String, ColData> = HashMap::with_capacity(feature_pool.len() + 2);
        let base_idx: Vec<usize> = (0..base_n).collect();
        for c in feature_pool {
            ctx_map.insert(c.clone(), self.fold_a[c].clone());
            base_map.insert(c.clone(), self.fold_b[c].subset(&base_idx));
        }
        ctx_map.insert(
            "__shadow_norm".to_string(),
            ColData {
                name: "__shadow_norm".to_string(),
                dtype: "Float64".to_string(),
                values: ColValues::Numeric(shadow_norm_a.into_iter().map(Some).collect()),
            },
        );
        ctx_map.insert(
            "__shadow_unif".to_string(),
            ColData {
                name: "__shadow_unif".to_string(),
                dtype: "Float64".to_string(),
                values: ColValues::Numeric(shadow_unif_a.into_iter().map(Some).collect()),
            },
        );
        base_map.insert(
            "__shadow_norm".to_string(),
            ColData {
                name: "__shadow_norm".to_string(),
                dtype: "Float64".to_string(),
                values: ColValues::Numeric(shadow_norm_b.into_iter().map(Some).collect()),
            },
        );
        base_map.insert(
            "__shadow_unif".to_string(),
            ColData {
                name: "__shadow_unif".to_string(),
                dtype: "Float64".to_string(),
                values: ColValues::Numeric(shadow_unif_b.into_iter().map(Some).collect()),
            },
        );

        let mut sens = HashMap::new();
        let mut inter = HashMap::new();
        let mut mono = HashMap::new();
        let mut shape_map = HashMap::new();
        let mut null_max = HashMap::new();

        for target in targets {
            if !self.can_predict(target) {
                continue;
            }
            let mut feats: Vec<String> = feature_pool
                .iter()
                .filter(|c| c.as_str() != target.as_str())
                .cloned()
                .collect();
            feats.push("__shadow_norm".to_string());
            feats.push("__shadow_unif".to_string());

            let tr_target = &ctx_map[target];
            let tr_rows: Vec<usize> = (0..tr_target.len())
                .filter(|&r| tr_target.is_valid_at(r))
                .collect();
            if tr_rows.len() < 2 {
                continue;
            }

            let mut named_specs = Vec::with_capacity(feats.len());
            let mut indexed_specs = Vec::with_capacity(feats.len());
            for (idx, f) in feats.iter().enumerate() {
                let grid = ctx_map[f].to_factor_grid(self.options.oat_grid);
                named_specs.push((f.clone(), grid.clone()));
                indexed_specs.push((idx, grid));
            }

            let base_rows = build_query_cells(&base_map, &feats, &base_idx);
            let doe_rows = build_oat_query_rows(&base_rows, &indexed_specs);
            let raw = build_raw_table(&ctx_map, target, &feats, &tr_rows);

            if self.is_cat(target) {
                let (_, prob_cols) = self.oracle.predict_classification(
                    raw,
                    doe_rows,
                    self.options.num_estimators,
                    self.options.seed,
                )?;
                self.kumo_fits += 1;
                let grid_lens: Vec<(String, usize)> = named_specs
                    .iter()
                    .map(|(f, g)| (f.clone(), g.len()))
                    .collect();
                let scores = summarize_oat_classification(&grid_lens, base_n, &prob_cols);
                let mut shadows = Vec::new();
                for (f, score, ice_i) in scores {
                    if f.starts_with("__shadow") {
                        shadows.push(score);
                    } else {
                        sens.insert((f.clone(), target.clone()), score);
                        inter.insert((f.clone(), target.clone()), ice_i);
                        mono.insert((f.clone(), target.clone()), None);
                        shape_map.insert(
                            (f, target.clone()),
                            if score >= 0.02 { "categorical" } else { "flat" }.to_string(),
                        );
                    }
                }
                null_max.insert(target.clone(), shadows.into_iter().fold(0.0_f64, f64::max));
            } else {
                let y_scale = {
                    let sd = std_dev(&ctx_map[target].finite_floats());
                    if sd > 1e-12 { sd } else { 1.0 }
                };
                let mut cols = self.oracle.predict_regression(
                    raw,
                    doe_rows,
                    DEFAULT_OAT_PROBS,
                    self.options.num_estimators,
                    self.options.seed,
                )?;
                self.kumo_fits += 1;
                let means_all = cols.remove(0);
                let report = summarize_oat_regression(
                    target,
                    &named_specs,
                    base_n,
                    y_scale,
                    DEFAULT_OAT_PROBS,
                    &means_all,
                    &cols,
                );
                let mut shadows = Vec::new();
                for row in report.summary {
                    if row.feature.starts_with("__shadow") {
                        shadows.push(row.oat_sensitivity);
                    } else {
                        sens.insert((row.feature.clone(), target.clone()), row.oat_sensitivity);
                        inter.insert((row.feature.clone(), target.clone()), row.ice_interaction);
                        mono.insert((row.feature.clone(), target.clone()), row.monotonicity);
                        shape_map.insert((row.feature, target.clone()), row.shape);
                    }
                }
                null_max.insert(target.clone(), shadows.into_iter().fold(0.0_f64, f64::max));
            }
        }

        Ok(OatStageResult {
            sens,
            inter,
            mono,
            shape_map,
            null_max,
        })
    }

    fn aligned_cause(&self, cause_col: &str, target_col: &str) -> Vec<f64> {
        let mut parts = Vec::new();
        for ev in [&self.fold_b, &self.fold_a] {
            let tgt = &ev[target_col];
            let src = &ev[cause_col];
            for r in 0..tgt.len() {
                if !tgt.is_valid_at(r) {
                    continue;
                }
                match &src.values {
                    ColValues::Numeric(v) => parts.push(v[r].unwrap_or(f64::NAN)),
                    ColValues::Categorical(_) => parts.push(f64::NAN),
                }
            }
        }
        parts
    }

    fn run(&mut self) -> PyResult<CausalGraphData> {
        let t0 = Instant::now();

        let mut active_cols = self.columns.clone();
        let mut target_pruned_cols: Vec<String> = Vec::new();
        let mut precomputed_target_oat: Option<OatStageResult> = None;

        // Optional single-fit target-focused Markov-blanket acceleration.
        if let Some(target_focus) = self.options.target.clone()
            && self.can_predict(&target_focus)
        {
            let oat_t =
                self.stage1_oat_for_targets(std::slice::from_ref(&target_focus), &active_cols)?;
            let floor_t = oat_t
                .null_max
                .get(&target_focus)
                .copied()
                .unwrap_or(1e-6)
                .max(1e-6);
            let mut kept: HashSet<String> = HashSet::new();
            kept.insert(target_focus.clone());
            for c in &active_cols {
                if c != &target_focus {
                    let sc = oat_t
                        .sens
                        .get(&(c.clone(), target_focus.clone()))
                        .copied()
                        .unwrap_or(0.0);
                    if sc > 0.04 && sc / floor_t > 3.0 {
                        kept.insert(c.clone());
                    }
                }
            }
            for (u, v) in &self.required {
                if u == &target_focus || v == &target_focus {
                    kept.insert(u.clone());
                    kept.insert(v.clone());
                }
            }
            target_pruned_cols = active_cols
                .iter()
                .filter(|c| !kept.contains(*c))
                .cloned()
                .collect();
            active_cols.retain(|c| kept.contains(c));
            precomputed_target_oat = Some(oat_t);
        }

        // --- Stage 1: OAT Experimental Design Markov-Blanket Screening ---
        let oat = if active_cols.len() < 2 {
            precomputed_target_oat.unwrap_or(OatStageResult {
                sens: HashMap::new(),
                inter: HashMap::new(),
                mono: HashMap::new(),
                shape_map: HashMap::new(),
                null_max: HashMap::new(),
            })
        } else if let Some(oat_t) = precomputed_target_oat
            && target_pruned_cols.is_empty()
        {
            let target_focus = self.options.target.as_deref().unwrap_or("");
            let other_targets: Vec<String> = active_cols
                .iter()
                .filter(|c| c.as_str() != target_focus)
                .cloned()
                .collect();
            let mut combined = self.stage1_oat_for_targets(&other_targets, &active_cols)?;
            combined.sens.extend(oat_t.sens);
            combined.inter.extend(oat_t.inter);
            combined.mono.extend(oat_t.mono);
            combined.shape_map.extend(oat_t.shape_map);
            combined.null_max.extend(oat_t.null_max);
            combined
        } else {
            self.stage1_oat_for_targets(&active_cols, &active_cols)?
        };

        let OatStageResult {
            sens,
            inter,
            mono,
            shape_map,
            null_max,
        } = oat;

        let req_undir: HashSet<(String, String)> = self
            .required
            .iter()
            .map(|(u, v)| ordered_pair(u, v))
            .collect();

        let mut adj: HashMap<String, BTreeSet<String>> = active_cols
            .iter()
            .map(|c| (c.clone(), BTreeSet::new()))
            .collect();
        for (i, u) in active_cols.iter().enumerate() {
            for v in &active_cols[i + 1..] {
                if self.forbidden.contains(&(u.clone(), v.clone()))
                    && self.forbidden.contains(&(v.clone(), u.clone()))
                {
                    continue;
                }
                let s_uv = sens.get(&(u.clone(), v.clone())).copied().unwrap_or(0.0);
                let s_vu = sens.get(&(v.clone(), u.clone())).copied().unwrap_or(0.0);
                let r_uv = s_uv / null_max.get(v).copied().unwrap_or(1e-6).max(1e-6);
                let r_vu = s_vu / null_max.get(u).copied().unwrap_or(1e-6).max(1e-6);
                if req_undir.contains(&ordered_pair(u, v))
                    || (s_uv > 0.04 && r_uv > 3.0)
                    || (s_vu > 0.04 && r_vu > 3.0)
                {
                    adj.get_mut(u).unwrap().insert(v.clone());
                    adj.get_mut(v).unwrap().insert(u.clone());
                }
            }
        }

        // --- Stage 2: PC-Stable On-Manifold Conditional Independence Pruning ---
        let mut sepset: HashMap<(String, String), Vec<String>> = HashMap::new();
        let mut pruned_info: HashMap<(String, String), (Vec<String>, f64, f64)> = HashMap::new();
        let mut edge_ci_evidence: HashMap<(String, String), (f64, f64)> = HashMap::new();

        if let Some(t) = self.options.target.clone() {
            // Phase 2a: prune target-incident edges across all conditioning sizes first.
            for cond_size in 0..=self.options.max_cond_size {
                let adj_snap = adj.clone();
                let t_edges: Vec<(String, String)> = adj[&t]
                    .iter()
                    .filter(|v| !req_undir.contains(&ordered_pair(&t, v)))
                    .map(|v| (t.clone(), v.clone()))
                    .collect();
                self.prune_edge_list(
                    t_edges,
                    &adj_snap,
                    cond_size,
                    &sens,
                    &mut adj,
                    &mut sepset,
                    &mut pruned_info,
                    &mut edge_ci_evidence,
                )?;
            }
            // Phase 2b: test pairs among surviving neighbors of `target`, keeping full_snap
            // so pruned common ancestors remain available as separating sets.
            let surviving_nbrs: Vec<String> = adj[&t].iter().cloned().collect();
            let full_snap = adj.clone();
            for cond_size in 0..=self.options.max_cond_size {
                let mut nbr_edges = Vec::new();
                for (i, u) in surviving_nbrs.iter().enumerate() {
                    for v in &surviving_nbrs[i + 1..] {
                        if adj[u].contains(v) && !req_undir.contains(&ordered_pair(u, v)) {
                            nbr_edges.push((u.clone(), v.clone()));
                        }
                    }
                }
                self.prune_edge_list(
                    nbr_edges,
                    &full_snap,
                    cond_size,
                    &sens,
                    &mut adj,
                    &mut sepset,
                    &mut pruned_info,
                    &mut edge_ci_evidence,
                )?;
            }
            // Restrict local graph to `{target} | adj[target]`.
            let mut local_keep: HashSet<String> = adj[&t].iter().cloned().collect();
            local_keep.insert(t.clone());
            let prev_active = active_cols.clone();
            for c in &prev_active {
                if !local_keep.contains(c) {
                    let nbrs: Vec<String> = adj[c].iter().cloned().collect();
                    for other in nbrs {
                        if let Some(set) = adj.get_mut(&other) {
                            set.remove(c);
                        }
                    }
                    adj.get_mut(c).unwrap().clear();
                    if !target_pruned_cols.contains(c) {
                        target_pruned_cols.push(c.clone());
                    }
                }
            }
            active_cols.retain(|c| local_keep.contains(c));
        } else {
            for cond_size in 0..=self.options.max_cond_size {
                let adj_snap = adj.clone();
                let mut all_edges = Vec::new();
                for (i, u) in active_cols.iter().enumerate() {
                    for v in &active_cols[i + 1..] {
                        if adj[u].contains(v) && !req_undir.contains(&ordered_pair(u, v)) {
                            all_edges.push((u.clone(), v.clone()));
                        }
                    }
                }
                self.prune_edge_list(
                    all_edges,
                    &adj_snap,
                    cond_size,
                    &sens,
                    &mut adj,
                    &mut sepset,
                    &mut pruned_info,
                    &mut edge_ci_evidence,
                )?;
            }
        }

        // --- Stage 3: Priors + Conservative PC (CPC) V-Structures + Meek Rules R1–R4 ---
        let mut directed: BTreeMap<(String, String), String> = BTreeMap::new();

        // 3a. Required edges.
        for (u, v) in &self.required {
            if adj.get(u).is_some_and(|s| s.contains(v))
                && can_orient(u, v, &directed, &self.forbidden)
            {
                directed.insert((u.clone(), v.clone()), "required_prior".to_string());
            }
        }

        // 3b. Temporal / forbidden single-direction priors.
        for u in &active_cols {
            let nbrs: Vec<String> = adj[u].iter().cloned().collect();
            for v in nbrs {
                if !is_undir(u, &v, &adj, &directed) {
                    continue;
                }
                if self.forbidden.contains(&(v.clone(), u.clone()))
                    && can_orient(u, &v, &directed, &self.forbidden)
                {
                    let method = match (self.tier.get(u), self.tier.get(&v)) {
                        (Some(&tu), Some(&tv)) if tu < tv => "temporal_prior",
                        _ => "forbidden_prior",
                    };
                    directed.insert((u.clone(), v), method.to_string());
                }
            }
        }

        // 3c. Conservative PC (CPC, Ramsey et al. 2006) v-structure confirmation,
        // ordered strongest-first. A triple (u, w, v) is oriented as u -> w <- v
        // only when:
        //   1. Conditioning on w genuinely opens the path (dep_with_w and opening bar), AND
        //   2. No conditioning set S containing w (up to max_cond_size, from adj(u) or adj(v))
        //      separates u and v — rejecting false colliders where w opened a backdoor path
        //      through a common neighbor (e.g. X1 -> X3 <- X2 -> X5).
        let mut v_candidates: Vec<(f64, String, String, String)> = Vec::new();
        for w in &active_cols {
            let nbrs: Vec<String> = adj[w].iter().cloned().collect();
            for (i, u) in nbrs.iter().enumerate() {
                for v in &nbrs[i + 1..] {
                    if adj[u].contains(v) {
                        continue;
                    }
                    let sep = sepset
                        .get(&(u.clone(), v.clone()))
                        .cloned()
                        .unwrap_or_default();
                    if sep.iter().any(|s| s == w) {
                        continue;
                    }
                    let key = ordered_pair(u, v);
                    let g_without = pruned_info.get(&key).map_or(0.0, |x| x.1);
                    let mut sep_with_w = sep.clone();
                    sep_with_w.push(w.clone());
                    let (dep_with_w, g_with_w, _) = self.test_ci(u, v, &sep_with_w, None)?;
                    let opening = g_with_w - g_without.max(0.0);
                    if !dep_with_w || opening < 0.015_f64.max(0.5 * self.options.min_skill) {
                        continue;
                    }

                    // CPC faithfulness check: verify no subset containing w separates u and v.
                    let mut separated_with_w = false;
                    if self.options.max_cond_size >= 2 {
                        let mut tested_s: HashSet<Vec<String>> = HashSet::new();
                        let mut base_canon = sep_with_w.clone();
                        base_canon.sort();
                        tested_s.insert(base_canon);

                        let mut pool_u: Vec<String> = adj[u]
                            .iter()
                            .filter(|z| z.as_str() != v.as_str() && z.as_str() != w.as_str())
                            .cloned()
                            .collect();
                        let mut pool_v: Vec<String> = adj[v]
                            .iter()
                            .filter(|z| z.as_str() != u.as_str() && z.as_str() != w.as_str())
                            .cloned()
                            .collect();
                        // Prioritize neighbors of w first so backdoor parents of w are checked immediately.
                        pool_u.sort_by_key(|z| !adj[w].contains(z));
                        pool_v.sort_by_key(|z| !adj[w].contains(z));

                        'cpc_check: for extra_k in 1..self.options.max_cond_size {
                            for pool in [&pool_u, &pool_v] {
                                if pool.len() < extra_k {
                                    continue;
                                }
                                for extra in combinations(pool, extra_k) {
                                    let mut cand = Vec::with_capacity(1 + extra.len());
                                    cand.push(w.clone());
                                    cand.extend(extra);
                                    let mut canon = cand.clone();
                                    canon.sort();
                                    if !tested_s.insert(canon) {
                                        continue;
                                    }
                                    let (dep_s, _, _) = self.test_ci(u, v, &cand, None)?;
                                    if !dep_s {
                                        separated_with_w = true;
                                        break 'cpc_check;
                                    }
                                }
                            }
                        }
                    }

                    if !separated_with_w {
                        v_candidates.push((opening, u.clone(), w.clone(), v.clone()));
                    }
                }
            }
        }
        v_candidates.sort_by(|a, b| b.0.total_cmp(&a.0));
        for (_, u, w, v) in v_candidates {
            if can_orient(&u, &w, &directed, &self.forbidden)
                && can_orient(&v, &w, &directed, &self.forbidden)
            {
                if is_undir(&u, &w, &adj, &directed) {
                    directed.insert((u, w.clone()), "v_structure".to_string());
                }
                if is_undir(&v, &w, &adj, &directed) {
                    directed.insert((v, w), "v_structure".to_string());
                }
            }
        }

        apply_meek_rules(&active_cols, &adj, &mut directed, &self.forbidden);

        // --- Stage 4: Cross-Fitted Kumo ANM + Location-Scale Residual Orientation ---
        let mut orient_cands: Vec<(f64, String, String, &'static str)> = Vec::new();
        let mut anm_pvals: HashMap<(String, String), (f64, f64)> = HashMap::new();
        let mut edge_notes: HashMap<(String, String), String> = HashMap::new();

        for (i, u) in active_cols.iter().enumerate() {
            for v in &active_cols[i + 1..] {
                if !is_undir(u, v, &adj, &directed) {
                    continue;
                }
                let key = ordered_pair(u, v);
                if self.is_cat(u) || self.is_cat(v) {
                    edge_notes.insert(key, "categorical_endpoint".to_string());
                    continue;
                }

                let mut pa_v: Vec<String> = adj[v]
                    .iter()
                    .filter(|p| p.as_str() != u.as_str() && is_dir(p, v, &directed))
                    .cloned()
                    .collect();
                pa_v.push(u.clone());
                let mut pa_u: Vec<String> = adj[u]
                    .iter()
                    .filter(|p| p.as_str() != v.as_str() && is_dir(p, u, &directed))
                    .cloned()
                    .collect();
                pa_u.push(v.clone());

                let (m_v0, q_v0, y_v0, _) = self.eval_fold(0, v, &pa_v)?;
                let (m_v1, q_v1, y_v1, _) = self.eval_fold(1, v, &pa_v)?;
                let (m_u0, q_u0, y_u0, _) = self.eval_fold(0, u, &pa_u)?;
                let (m_u1, q_u1, y_u1, _) = self.eval_fold(1, u, &pa_u)?;

                let x_u = self.aligned_cause(u, v);
                let x_v = self.aligned_cause(v, u);
                let y_v = concat_slices(&y_v0, &y_v1);
                let y_u = concat_slices(&y_u0, &y_u1);
                let m_v = concat_slices(&m_v0, &m_v1);
                let m_u = concat_slices(&m_u0, &m_u1);

                let r_v: Vec<f64> = y_v.iter().zip(&m_v).map(|(a, b)| a - b).collect();
                let r_u: Vec<f64> = y_u.iter().zip(&m_u).map(|(a, b)| a - b).collect();
                let (h_uv, p_uv) = hsic_rbf_gamma(&r_v, &x_u);
                let (h_vu, p_vu) = hsic_rbf_gamma(&r_u, &x_v);
                anm_pvals.insert((u.clone(), v.clone()), (p_uv, p_vu));
                anm_pvals.insert((v.clone(), u.clone()), (p_vu, p_uv));

                // Location-scale standardized residuals using q15, q50, q85 (indices 2, 9, 16).
                let z_v = standardized_quantile_residuals(
                    &y_v,
                    &concat_slices(&q_v0[2], &q_v1[2]),
                    &concat_slices(&q_v0[9], &q_v1[9]),
                    &concat_slices(&q_v0[16], &q_v1[16]),
                );
                let z_u = standardized_quantile_residuals(
                    &y_u,
                    &concat_slices(&q_u0[2], &q_u1[2]),
                    &concat_slices(&q_u0[9], &q_u1[9]),
                    &concat_slices(&q_u0[16], &q_u1[16]),
                );
                let (hz_uv, pz_uv) = hsic_rbf_gamma(&z_v, &x_u);
                let (hz_vu, pz_vu) = hsic_rbf_gamma(&z_u, &x_v);

                let alpha_o = self.options.alpha_orient;
                let mut choice: Option<(String, String, &'static str, f64)> = None;
                if p_vu < alpha_o && p_uv >= 0.05 && h_vu > 2.5 * h_uv.max(1e-4) {
                    choice = Some((u.clone(), v.clone(), "anm_residual", h_vu / h_uv.max(1e-4)));
                } else if p_uv < alpha_o && p_vu >= 0.05 && h_uv > 2.5 * h_vu.max(1e-4) {
                    choice = Some((v.clone(), u.clone(), "anm_residual", h_uv / h_vu.max(1e-4)));
                } else if p_uv < alpha_o && p_vu < alpha_o {
                    if pz_vu < alpha_o && pz_uv >= 0.05 && hz_vu > 2.0 * hz_uv.max(1e-4) {
                        choice = Some((
                            u.clone(),
                            v.clone(),
                            "location_scale_residual",
                            hz_vu / hz_uv.max(1e-4),
                        ));
                    } else if pz_uv < alpha_o && pz_vu >= 0.05 && hz_uv > 2.0 * hz_vu.max(1e-4) {
                        choice = Some((
                            v.clone(),
                            u.clone(),
                            "location_scale_residual",
                            hz_uv / hz_vu.max(1e-4),
                        ));
                    } else {
                        edge_notes.insert(
                            key,
                            format!(
                                "ambiguous_residuals (possible latent confounder; p={p_uv:.2e}, {p_vu:.2e})"
                            ),
                        );
                    }
                } else {
                    edge_notes.insert(key, format!("markov_equivalent (p={p_uv:.2e}, {p_vu:.2e})"));
                }

                if let Some((src, dst, method, score)) = choice
                    && can_orient(&src, &dst, &directed, &self.forbidden)
                {
                    orient_cands.push((score, src, dst, method));
                }
            }
        }

        orient_cands.sort_by(|a, b| b.0.total_cmp(&a.0));
        for (_, src, dst, method) in orient_cands {
            if is_undir(&src, &dst, &adj, &directed)
                && can_orient(&src, &dst, &directed, &self.forbidden)
            {
                directed.insert((src, dst), method.to_string());
                apply_meek_rules(&active_cols, &adj, &mut directed, &self.forbidden);
            }
        }

        // --- Stage 5: Clean Structural Mechanism Experimental Design ---
        let mut direct_effect: HashMap<(String, String), f64> = HashMap::new();
        let mut direct_inter: HashMap<(String, String), f64> = HashMap::new();
        let mut direct_mono: HashMap<(String, String), Option<f64>> = HashMap::new();
        let mut direct_shape: HashMap<(String, String), (String, String)> = HashMap::new();
        let mut node_explained_skill: HashMap<String, Option<f64>> = HashMap::new();
        let mut node_explained_r2: HashMap<String, Option<f64>> = HashMap::new();
        let mut response_curves: Vec<ResponseCurveRecord> = Vec::new();

        if self.options.compute_mechanisms {
            let n_b = self.fold_b[&self.columns[0]].len();
            let base_n = self.options.oat_baselines.min(n_b);
            let base_idx: Vec<usize> = (0..base_n).collect();
            let mech_nodes: Vec<String> = match &self.options.target {
                Some(t) => active_cols
                    .iter()
                    .filter(|n| n.as_str() == t.as_str() || is_dir(t, n, &directed))
                    .cloned()
                    .collect(),
                None => active_cols.clone(),
            };

            for node in mech_nodes {
                let pa: Vec<String> = adj[&node]
                    .iter()
                    .filter(|p| is_dir(p, &node, &directed))
                    .cloned()
                    .collect();
                let un: Vec<String> = adj[&node]
                    .iter()
                    .filter(|p| is_undir(p, &node, &adj, &directed))
                    .cloned()
                    .collect();
                let inputs = if !pa.is_empty() { pa } else { un };
                if inputs.is_empty() || !self.can_predict(&node) {
                    node_explained_skill.insert(node.clone(), None);
                    node_explained_r2.insert(node, None);
                    continue;
                }

                let (_, _, _, s_base0) = self.eval_fold(0, &node, &[])?;
                let (_, _, _, s_base1) = self.eval_fold(1, &node, &[])?;
                let (m0, _, y0, s_mod0) = self.eval_fold(0, &node, &inputs)?;
                let (m1, _, y1, s_mod1) = self.eval_fold(1, &node, &inputs)?;
                let base_sum: f64 = s_base0.iter().chain(&s_base1).sum();
                let mod_sum: f64 = s_mod0.iter().chain(&s_mod1).sum();
                node_explained_skill.insert(
                    node.clone(),
                    Some((base_sum - mod_sum) / base_sum.max(1e-12)),
                );

                if !self.is_cat(&node) {
                    let y_all = concat_slices(&y0, &y1);
                    let m_all = concat_slices(&m0, &m1);
                    let y_mean = y_all.iter().sum::<f64>() / y_all.len().max(1) as f64;
                    let sst: f64 = y_all.iter().map(|v| (v - y_mean) * (v - y_mean)).sum();
                    let sse: f64 = y_all
                        .iter()
                        .zip(&m_all)
                        .map(|(a, b)| (a - b) * (a - b))
                        .sum();
                    node_explained_r2.insert(node.clone(), Some(1.0 - sse / sst.max(1e-12)));

                    let tr_target = &self.fold_a[&node];
                    let tr_rows: Vec<usize> = (0..tr_target.len())
                        .filter(|&r| tr_target.is_valid_at(r))
                        .collect();
                    if tr_rows.len() >= 2 {
                        let raw = build_raw_table(&self.fold_a, &node, &inputs, &tr_rows);
                        let mut named_specs = Vec::with_capacity(inputs.len());
                        let mut indexed_specs = Vec::with_capacity(inputs.len());
                        for (idx, f) in inputs.iter().enumerate() {
                            let grid = self.fold_a[f].to_factor_grid(self.options.oat_grid);
                            named_specs.push((f.clone(), grid.clone()));
                            indexed_specs.push((idx, grid));
                        }
                        let base_rows = build_query_cells(&self.fold_b, &inputs, &base_idx);
                        let doe_rows = build_oat_query_rows(&base_rows, &indexed_specs);
                        let mut cols = self.oracle.predict_regression(
                            raw,
                            doe_rows,
                            DEFAULT_OAT_PROBS,
                            self.options.num_estimators,
                            self.options.seed,
                        )?;
                        self.kumo_fits += 1;
                        let means_all = cols.remove(0);
                        let y_scale = {
                            let sd = std_dev(&self.fold_a[&node].finite_floats());
                            if sd > 1e-12 { sd } else { 1.0 }
                        };
                        let rep = summarize_oat_regression(
                            &node,
                            &named_specs,
                            base_n,
                            y_scale,
                            DEFAULT_OAT_PROBS,
                            &means_all,
                            &cols,
                        );
                        for row in rep.summary {
                            direct_effect
                                .insert((row.feature.clone(), node.clone()), row.oat_sensitivity);
                            direct_inter
                                .insert((row.feature.clone(), node.clone()), row.ice_interaction);
                            direct_mono
                                .insert((row.feature.clone(), node.clone()), row.monotonicity);
                            direct_shape.insert((row.feature, node.clone()), (row.shape, row.sign));
                        }
                        for c in rep.curves {
                            response_curves.push(ResponseCurveRecord {
                                source: c.feature,
                                target: node.clone(),
                                grid_value: c.grid_value,
                                grid_quantile: c.grid_quantile,
                                predicted_mean: c.predicted_mean,
                                predicted_q10: c.predicted_q10,
                                predicted_q50: c.predicted_q50,
                                predicted_q90: c.predicted_q90,
                                ice_std: c.ice_std,
                            });
                        }
                    }
                } else {
                    node_explained_r2.insert(node, None);
                }
            }
        }

        let elapsed = t0.elapsed().as_secs_f64();

        // Assemble output records.
        let mut edges = Vec::new();
        for ((u, v), method) in &directed {
            let key = ordered_pair(u, v);
            let (ci_skill, ci_p) = edge_ci_evidence
                .get(&key)
                .map_or((None, None), |&(g, p)| (Some(g), Some(p)));
            let (p_fwd, p_rev) = anm_pvals
                .get(&(u.clone(), v.clone()))
                .map_or((None, None), |&(a, b)| (Some(a), Some(b)));
            let (sh, sg) = direct_shape
                .get(&(u.clone(), v.clone()))
                .cloned()
                .unwrap_or_else(|| {
                    let (s, g) = classify_shape(
                        self.is_cat(u) || self.is_cat(v),
                        sens.get(&(u.clone(), v.clone())).copied().unwrap_or(0.0),
                        mono.get(&(u.clone(), v.clone())).copied().flatten(),
                    );
                    (s.to_string(), g.to_string())
                });
            edges.push(EdgeRecord {
                source: u.clone(),
                target: v.clone(),
                directed: true,
                orientation_method: method.clone(),
                direct_effect: direct_effect
                    .get(&(u.clone(), v.clone()))
                    .or_else(|| sens.get(&(u.clone(), v.clone())))
                    .copied(),
                crps_skill: ci_skill,
                ci_p_value: ci_p,
                interaction_strength: direct_inter
                    .get(&(u.clone(), v.clone()))
                    .or_else(|| inter.get(&(u.clone(), v.clone())))
                    .copied(),
                monotonicity: direct_mono
                    .get(&(u.clone(), v.clone()))
                    .or_else(|| mono.get(&(u.clone(), v.clone())))
                    .copied()
                    .flatten(),
                shape: sh,
                sign: sg,
                anm_p_forward: p_fwd,
                anm_p_reverse: p_rev,
                note: String::new(),
            });
        }
        for (i, u) in active_cols.iter().enumerate() {
            for v in &active_cols[i + 1..] {
                if !is_undir(u, v, &adj, &directed) {
                    continue;
                }
                let key = ordered_pair(u, v);
                let (ci_skill, ci_p) = edge_ci_evidence
                    .get(&key)
                    .map_or((None, None), |&(g, p)| (Some(g), Some(p)));
                let (p_fwd, p_rev) = anm_pvals
                    .get(&(u.clone(), v.clone()))
                    .map_or((None, None), |&(a, b)| (Some(a), Some(b)));
                let eff_uv = direct_effect
                    .get(&(u.clone(), v.clone()))
                    .or_else(|| sens.get(&(u.clone(), v.clone())))
                    .copied()
                    .unwrap_or(0.0);
                let eff_vu = direct_effect
                    .get(&(v.clone(), u.clone()))
                    .or_else(|| sens.get(&(v.clone(), u.clone())))
                    .copied()
                    .unwrap_or(0.0);
                let intr_uv = direct_inter
                    .get(&(u.clone(), v.clone()))
                    .or_else(|| inter.get(&(u.clone(), v.clone())))
                    .copied()
                    .unwrap_or(0.0);
                let intr_vu = direct_inter
                    .get(&(v.clone(), u.clone()))
                    .or_else(|| inter.get(&(v.clone(), u.clone())))
                    .copied()
                    .unwrap_or(0.0);
                edges.push(EdgeRecord {
                    source: u.clone(),
                    target: v.clone(),
                    directed: false,
                    orientation_method: "undirected".to_string(),
                    direct_effect: Some(eff_uv.max(eff_vu)),
                    crps_skill: ci_skill,
                    ci_p_value: ci_p,
                    interaction_strength: Some(intr_uv.max(intr_vu)),
                    monotonicity: direct_mono
                        .get(&(u.clone(), v.clone()))
                        .or_else(|| mono.get(&(u.clone(), v.clone())))
                        .copied()
                        .flatten(),
                    shape: shape_map
                        .get(&(u.clone(), v.clone()))
                        .cloned()
                        .unwrap_or_default(),
                    sign: "undirected".to_string(),
                    anm_p_forward: p_fwd,
                    anm_p_reverse: p_rev,
                    note: edge_notes.get(&key).cloned().unwrap_or_default(),
                });
            }
        }

        let mut nodes = Vec::with_capacity(active_cols.len());
        for node in &active_cols {
            let pa: Vec<String> = adj[node]
                .iter()
                .filter(|p| is_dir(p, node, &directed))
                .cloned()
                .collect();
            let ch: Vec<String> = adj[node]
                .iter()
                .filter(|c| is_dir(node, c, &directed))
                .cloned()
                .collect();
            let un: Vec<String> = adj[node]
                .iter()
                .filter(|p| is_undir(p, node, &adj, &directed))
                .cloned()
                .collect();
            nodes.push(NodeRecord {
                node: node.clone(),
                dtype: self.fold_a[node].dtype.clone(),
                kind: if self.is_cat(node) {
                    "categorical"
                } else {
                    "numeric"
                }
                .to_string(),
                parents: pa,
                children: ch,
                undirected_neighbors: un,
                explained_skill: node_explained_skill.get(node).copied().flatten(),
                explained_r2: node_explained_r2.get(node).copied().flatten(),
                oat_null_floor: null_max.get(node).copied(),
            });
        }

        let mut sensitivity: Vec<SensitivityEdgeRecord> = sens
            .iter()
            .map(|((f, t), &sc)| SensitivityEdgeRecord {
                feature: f.clone(),
                target: t.clone(),
                oat_sensitivity: sc,
                null_ratio: sc / null_max.get(t).copied().unwrap_or(1e-6).max(1e-6),
                ice_interaction: inter.get(&(f.clone(), t.clone())).copied().unwrap_or(0.0),
                monotonicity: mono.get(&(f.clone(), t.clone())).copied().flatten(),
                shape: shape_map
                    .get(&(f.clone(), t.clone()))
                    .cloned()
                    .unwrap_or_default(),
            })
            .collect();
        sensitivity.sort_by(|a, b| b.oat_sensitivity.total_cmp(&a.oat_sensitivity));

        let mut pruned_sorted: Vec<_> = pruned_info.into_iter().collect();
        pruned_sorted.sort_by(|a, b| a.0.cmp(&b.0));
        let mut pruned_edges = Vec::with_capacity(pruned_sorted.len());
        for ((u, v), (sep_t, gain, pval)) in pruned_sorted {
            let has_common_child = adj.get(&u).into_iter().flatten().any(|w| {
                adj.get(&v).is_some_and(|sv| sv.contains(w))
                    && is_dir(&u, w, &directed)
                    && is_dir(&v, w, &directed)
                    && !sep_t.iter().any(|s| s == w)
            });
            pruned_edges.push(PrunedEdgeRecord {
                u,
                v,
                separating_set: sep_t,
                crps_skill: gain,
                ci_p_value: pval,
                reason: if has_common_child {
                    "collider_spouse"
                } else {
                    "indirect_or_confounded"
                }
                .to_string(),
            });
        }

        let coverage = CausalCoverage {
            rows_total: self.rows_total,
            rows_used: self.rows_used,
            columns_analyzed: active_cols,
            columns_skipped: self.columns_skipped.clone(),
            target_focused: self.options.target.clone(),
            target_pruned_columns: target_pruned_cols,
            kumo_fits: self.kumo_fits,
            device: self.oracle.device_name().to_string(),
            elapsed_seconds: (elapsed * 10_000.0).round() / 10_000.0,
            num_estimators: self.options.num_estimators,
            alpha_ci: self.options.alpha_ci,
            min_skill: self.options.min_skill,
            alpha_orient: self.options.alpha_orient,
            max_cond_size: self.options.max_cond_size,
            seed: self.options.seed,
            classifier_used: self.oracle.has_classifier(),
            priors_applied: !self.tier.is_empty()
                || !self.forbidden.is_empty()
                || !self.required.is_empty(),
        };

        Ok(CausalGraphData {
            edges,
            nodes,
            sensitivity,
            pruned_edges,
            response_curves,
            coverage,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn prune_edge_list(
        &mut self,
        mut edge_pairs: Vec<(String, String)>,
        adj_snap: &HashMap<String, BTreeSet<String>>,
        cond_size: usize,
        sens: &HashMap<(String, String), f64>,
        adj: &mut HashMap<String, BTreeSet<String>>,
        sepset: &mut HashMap<(String, String), Vec<String>>,
        pruned_info: &mut HashMap<(String, String), (Vec<String>, f64, f64)>,
        edge_ci_evidence: &mut HashMap<(String, String), (f64, f64)>,
    ) -> PyResult<()> {
        edge_pairs.sort_by(|a, b| {
            let sa = sens
                .get(&(a.0.clone(), a.1.clone()))
                .copied()
                .unwrap_or(0.0)
                .max(
                    sens.get(&(a.1.clone(), a.0.clone()))
                        .copied()
                        .unwrap_or(0.0),
                );
            let sb = sens
                .get(&(b.0.clone(), b.1.clone()))
                .copied()
                .unwrap_or(0.0)
                .max(
                    sens.get(&(b.1.clone(), b.0.clone()))
                        .copied()
                        .unwrap_or(0.0),
                );
            sa.total_cmp(&sb)
        });

        for (u, v) in edge_pairs {
            if !adj[&u].contains(&v) {
                continue;
            }
            let max_uv_tier = match (self.tier.get(&u), self.tier.get(&v)) {
                (Some(&tu), Some(&tv)) => Some(tu.max(tv)),
                _ => None,
            };
            let allowed_cond = |w: &str| -> bool {
                !matches!(
                    (max_uv_tier, self.tier.get(w)),
                    (Some(max_t), Some(&tw)) if tw > max_t
                )
            };

            let mut common: Vec<String> = adj_snap[&u]
                .intersection(&adj_snap[&v])
                .filter(|w| allowed_cond(w))
                .cloned()
                .collect();
            common.sort_by(|a, b| {
                let sa = sens
                    .get(&(a.clone(), u.clone()))
                    .copied()
                    .unwrap_or(0.0)
                    .max(sens.get(&(a.clone(), v.clone())).copied().unwrap_or(0.0));
                let sb = sens
                    .get(&(b.clone(), u.clone()))
                    .copied()
                    .unwrap_or(0.0)
                    .max(sens.get(&(b.clone(), v.clone())).copied().unwrap_or(0.0));
                sb.total_cmp(&sa)
            });
            let common_set: HashSet<&str> = common.iter().map(String::as_str).collect();

            let mut rest_u: Vec<String> = adj_snap[&u]
                .iter()
                .filter(|w| {
                    w.as_str() != v.as_str() && !common_set.contains(w.as_str()) && allowed_cond(w)
                })
                .cloned()
                .collect();
            rest_u.sort_by(|a, b| {
                let sa = sens
                    .get(&(a.clone(), u.clone()))
                    .copied()
                    .unwrap_or(0.0)
                    .max(sens.get(&(u.clone(), a.clone())).copied().unwrap_or(0.0));
                let sb = sens
                    .get(&(b.clone(), u.clone()))
                    .copied()
                    .unwrap_or(0.0)
                    .max(sens.get(&(u.clone(), b.clone())).copied().unwrap_or(0.0));
                sb.total_cmp(&sa)
            });
            let mut cand_u = common.clone();
            cand_u.extend(rest_u);

            let mut rest_v: Vec<String> = adj_snap[&v]
                .iter()
                .filter(|w| {
                    w.as_str() != u.as_str() && !common_set.contains(w.as_str()) && allowed_cond(w)
                })
                .cloned()
                .collect();
            rest_v.sort_by(|a, b| {
                let sa = sens
                    .get(&(a.clone(), v.clone()))
                    .copied()
                    .unwrap_or(0.0)
                    .max(sens.get(&(v.clone(), a.clone())).copied().unwrap_or(0.0));
                let sb = sens
                    .get(&(b.clone(), v.clone()))
                    .copied()
                    .unwrap_or(0.0)
                    .max(sens.get(&(v.clone(), b.clone())).copied().unwrap_or(0.0));
                sb.total_cmp(&sa)
            });
            let mut cand_v = common.clone();
            cand_v.extend(rest_v);

            let mut seen_sets: HashSet<Vec<String>> = HashSet::new();
            let mut subsets: Vec<Vec<String>> = Vec::new();
            let mut pools: Vec<&[String]> = Vec::with_capacity(3);
            if common.len() >= cond_size {
                pools.push(&common);
            }
            pools.push(&cand_u);
            pools.push(&cand_v);
            for pool in pools {
                if pool.len() >= cond_size {
                    for comb in combinations(pool, cond_size) {
                        let mut canon = comb.clone();
                        canon.sort();
                        if seen_sets.insert(canon) {
                            subsets.push(comb);
                        }
                    }
                }
            }

            let pref = if sens.get(&(u.clone(), v.clone())).copied().unwrap_or(0.0)
                >= sens.get(&(v.clone(), u.clone())).copied().unwrap_or(0.0)
            {
                v.as_str()
            } else {
                u.as_str()
            };
            let key = ordered_pair(&u, &v);
            for s_set in subsets {
                let (dep, gain, pval) = self.test_ci(&u, &v, &s_set, Some(pref))?;
                if !dep {
                    adj.get_mut(&u).unwrap().remove(&v);
                    adj.get_mut(&v).unwrap().remove(&u);
                    let mut sep_t = s_set;
                    sep_t.sort();
                    sepset.insert((u.clone(), v.clone()), sep_t.clone());
                    sepset.insert((v.clone(), u.clone()), sep_t.clone());
                    pruned_info.insert(key, (sep_t, gain, pval));
                    break;
                }
                let update = match edge_ci_evidence.get(&key) {
                    None => true,
                    Some(&(prev_gain, _)) => gain < prev_gain,
                };
                if update {
                    edge_ci_evidence.insert(key.clone(), (gain, pval));
                }
            }
        }
        Ok(())
    }
}

fn build_raw_table(
    cols: &HashMap<String, ColData>,
    target: &str,
    features: &[String],
    rows: &[usize],
) -> RawTable {
    let categorical: Vec<bool> = features.iter().map(|f| cols[f].is_cat()).collect();
    let feat_refs: Vec<&ColData> = features.iter().map(|f| &cols[f]).collect();
    let tgt_col = &cols[target];
    let mut context = Vec::with_capacity(rows.len());
    let mut targets = Vec::with_capacity(rows.len());
    for &r in rows {
        let row_cells = feat_refs.iter().map(|c| c.cell_at(r)).collect();
        context.push(row_cells);
        targets.push(tgt_col.cell_at(r));
    }
    RawTable {
        context,
        targets,
        categorical,
    }
}

fn build_query_cells(
    cols: &HashMap<String, ColData>,
    features: &[String],
    rows: &[usize],
) -> Vec<Vec<Cell>> {
    let feat_refs: Vec<&ColData> = features.iter().map(|f| &cols[f]).collect();
    rows.iter()
        .map(|&r| feat_refs.iter().map(|c| c.cell_at(r)).collect())
        .collect()
}

fn ordered_pair(u: &str, v: &str) -> (String, String) {
    if u <= v {
        (u.to_string(), v.to_string())
    } else {
        (v.to_string(), u.to_string())
    }
}

fn is_dir(a: &str, b: &str, directed: &BTreeMap<(String, String), String>) -> bool {
    directed.contains_key(&(a.to_string(), b.to_string()))
}

fn is_undir(
    a: &str,
    b: &str,
    adj: &HashMap<String, BTreeSet<String>>,
    directed: &BTreeMap<(String, String), String>,
) -> bool {
    adj.get(a).is_some_and(|s| s.contains(b)) && !is_dir(a, b, directed) && !is_dir(b, a, directed)
}

fn creates_cycle(src: &str, dst: &str, directed: &BTreeMap<(String, String), String>) -> bool {
    let mut stack = vec![dst];
    let mut visited = HashSet::new();
    while let Some(cur) = stack.pop() {
        if cur == src {
            return true;
        }
        if !visited.insert(cur) {
            continue;
        }
        for (a, b) in directed.keys() {
            if a == cur && !visited.contains(b.as_str()) {
                stack.push(b.as_str());
            }
        }
    }
    false
}

fn can_orient(
    src: &str,
    dst: &str,
    directed: &BTreeMap<(String, String), String>,
    forbidden: &HashSet<(String, String)>,
) -> bool {
    !forbidden.contains(&(src.to_string(), dst.to_string()))
        && !is_dir(dst, src, directed)
        && !creates_cycle(src, dst, directed)
}

fn apply_meek_rules(
    active_cols: &[String],
    adj: &HashMap<String, BTreeSet<String>>,
    directed: &mut BTreeMap<(String, String), String>,
    forbidden: &HashSet<(String, String)>,
) {
    let mut changed = true;
    while changed {
        changed = false;
        for u in active_cols {
            let nbrs: Vec<String> = adj[u].iter().cloned().collect();
            for v in nbrs {
                if !is_undir(u, &v, adj, directed) || !can_orient(u, &v, directed, forbidden) {
                    continue;
                }
                // R1: a -> u - v and a not adj v => u -> v
                if adj[u]
                    .iter()
                    .any(|a| is_dir(a, u, directed) && a != &v && !adj[&v].contains(a))
                {
                    directed.insert((u.clone(), v), "meek_r1".to_string());
                    changed = true;
                    continue;
                }
                // R2: u -> c -> v and u - v => u -> v
                if adj[u]
                    .intersection(&adj[&v])
                    .any(|c| is_dir(u, c, directed) && is_dir(c, &v, directed))
                {
                    directed.insert((u.clone(), v), "meek_r2".to_string());
                    changed = true;
                    continue;
                }
                // R3: u - c -> v, u - d -> v, c not adj d => u -> v
                let cands: Vec<&String> = adj[u]
                    .intersection(&adj[&v])
                    .filter(|c| is_undir(u, c, adj, directed) && is_dir(c, &v, directed))
                    .collect();
                let mut found_r3 = false;
                'r3: for (idx_c, &c) in cands.iter().enumerate() {
                    for &d in &cands[idx_c + 1..] {
                        if !adj[c].contains(d) {
                            found_r3 = true;
                            break 'r3;
                        }
                    }
                }
                if found_r3 {
                    directed.insert((u.clone(), v), "meek_r3".to_string());
                    changed = true;
                    continue;
                }
                // R4: u - c -> d -> v, c not adj v, u adj d => u -> v
                let mut found_r4 = false;
                'r4: for c in &adj[u] {
                    if c == &v || adj[&v].contains(c) || !is_undir(u, c, adj, directed) {
                        continue;
                    }
                    for d in adj[u].intersection(&adj[&v]) {
                        if d != c && is_dir(c, d, directed) && is_dir(d, &v, directed) {
                            found_r4 = true;
                            break 'r4;
                        }
                    }
                }
                if found_r4 {
                    directed.insert((u.clone(), v), "meek_r4".to_string());
                    changed = true;
                }
            }
        }
    }
}

fn combinations(items: &[String], k: usize) -> Vec<Vec<String>> {
    if k == 0 {
        return vec![Vec::new()];
    }
    if k > items.len() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut cur = Vec::with_capacity(k);
    fn rec(
        items: &[String],
        start: usize,
        k: usize,
        cur: &mut Vec<String>,
        out: &mut Vec<Vec<String>>,
    ) {
        if cur.len() == k {
            out.push(cur.clone());
            return;
        }
        let need = k - cur.len();
        for i in start..=(items.len() - need) {
            cur.push(items[i].clone());
            rec(items, i + 1, k, cur, out);
            cur.pop();
        }
    }
    rec(items, 0, k, &mut cur, &mut out);
    out
}

fn concat_slices(a: &[f64], b: &[f64]) -> Vec<f64> {
    let mut out = Vec::with_capacity(a.len() + b.len());
    out.extend_from_slice(a);
    out.extend_from_slice(b);
    out
}

fn standardized_quantile_residuals(y: &[f64], q15: &[f64], q50: &[f64], q85: &[f64]) -> Vec<f64> {
    let floor = (1e-6 * std_dev(y)).max(1e-9);
    y.iter()
        .zip(q15)
        .zip(q50)
        .zip(q85)
        .map(|(((&yv, &ql), &qm), &qh)| (yv - qm) / (qh - ql).max(floor))
        .collect()
}

fn next_unit_f64(rng: &mut ChaCha8Rng) -> f64 {
    ((rng.next_u64() >> 11) as f64) / ((1u64 << 53) as f64)
}

fn sample_uniforms(rng: &mut ChaCha8Rng, n: usize) -> Vec<f64> {
    (0..n).map(|_| next_unit_f64(rng) * 2.0 - 1.0).collect()
}

fn sample_normals(rng: &mut ChaCha8Rng, n: usize) -> Vec<f64> {
    let mut out = Vec::with_capacity(n);
    while out.len() < n {
        let u1 = next_unit_f64(rng).max(1e-15);
        let u2 = next_unit_f64(rng);
        let r = (-2.0 * u1.ln()).sqrt();
        let theta = std::f64::consts::TAU * u2;
        out.push(r * theta.cos());
        if out.len() < n {
            out.push(r * theta.sin());
        }
    }
    out
}

/// Live Kumo oracle backed by the native Rust `Engine` (GPU or CPU).
pub(crate) struct KumoEngineOracle<'a> {
    pub regressor: &'a crate::Engine,
    pub classifier: Option<&'a crate::Engine>,
    pub device: &'static str,
}

impl<'a> CausalOracle for KumoEngineOracle<'a> {
    fn device_name(&self) -> &str {
        self.device
    }

    fn has_classifier(&self) -> bool {
        self.classifier.is_some()
    }

    fn predict_regression(
        &self,
        context: RawTable,
        query: Vec<Vec<Cell>>,
        probs: &[f64],
        num_estimators: usize,
        seed: u64,
    ) -> PyResult<Vec<Vec<f64>>> {
        let levels = probs
            .iter()
            .map(|&p| level_index(p))
            .collect::<PyResult<Vec<_>>>()?;
        self.regressor
            .predict_regression(context, query, levels, num_estimators, seed)
    }

    fn predict_classification(
        &self,
        context: RawTable,
        query: Vec<Vec<Cell>>,
        num_estimators: usize,
        seed: u64,
    ) -> PyResult<(Vec<String>, Vec<Vec<f64>>)> {
        let clf = self.classifier.ok_or_else(|| {
            PyValueError::new_err("classification target requires a classifier KumoModel")
        })?;
        clf.predict_classification(context, query, num_estimators, seed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Simple Ridge + degree-2 polynomial mock oracle for pure-Rust unit tests.
    /// Captures linear, quadratic, and multiplicative interactions with Gaussian
    /// predictive quantiles, allowing fast offline end-to-end tests of all 5 stages.
    struct PolyMockOracle;

    fn normal_quantile(p: f64) -> f64 {
        // Acklam rational approximation to Phi^{-1}(p).
        let p = p.clamp(1e-6, 1.0 - 1e-6);
        let a = [
            -3.969_683_028_665_376e1,
            2.209_460_984_245_205e2,
            -2.759_285_104_469_687e2,
            1.383_577_518_672_69e2,
            -3.066_479_806_614_716e1,
            2.506_628_277_459_239,
        ];
        let b = [
            -5.447_609_879_822_406e1,
            1.615_858_368_580_409e2,
            -1.556_989_798_598_866e2,
            6.680_131_188_771_972e1,
            -1.328_068_155_288_572e1,
        ];
        let c = [
            -7.784_894_002_430_293e-3,
            -3.223_964_580_411_365e-1,
            -2.400_758_277_161_838,
            -2.549_732_539_343_734,
            4.374_664_141_464_968,
            2.938_163_982_698_783,
        ];
        let d = [
            7.784_695_709_041_462e-3,
            3.224_671_290_700_398e-1,
            2.445_134_137_142_996,
            3.754_408_661_907_416,
        ];
        let plow = 0.02425;
        let phigh = 1.0 - plow;
        if p < plow {
            let q = (-2.0 * p.ln()).sqrt();
            (((((c[0] * q + c[1]) * q + c[2]) * q + c[3]) * q + c[4]) * q + c[5])
                / ((((d[0] * q + d[1]) * q + d[2]) * q + d[3]) * q + 1.0)
        } else if p <= phigh {
            let q = p - 0.5;
            let r = q * q;
            (((((a[0] * r + a[1]) * r + a[2]) * r + a[3]) * r + a[4]) * r + a[5]) * q
                / (((((b[0] * r + b[1]) * r + b[2]) * r + b[3]) * r + b[4]) * r + 1.0)
        } else {
            let q = (-2.0 * (1.0 - p).ln()).sqrt();
            -(((((c[0] * q + c[1]) * q + c[2]) * q + c[3]) * q + c[4]) * q + c[5])
                / ((((d[0] * q + d[1]) * q + d[2]) * q + d[3]) * q + 1.0)
        }
    }

    fn poly_features(row: &[Cell]) -> Vec<f64> {
        let xs: Vec<f64> = row
            .iter()
            .map(|c| match c {
                Cell::Number(v) if v.is_finite() => *v,
                _ => 0.0,
            })
            .collect();
        let mut phi = Vec::with_capacity(1 + 2 * xs.len());
        phi.push(1.0);
        for &x in &xs {
            phi.push(x);
            phi.push(x * x);
        }
        phi
    }

    fn solve_ridge(x: &[Vec<f64>], y: &[f64], lambda: f64) -> Vec<f64> {
        let d = x[0].len();
        let mut a = vec![vec![0.0; d]; d];
        let mut b = vec![0.0; d];
        for (row, &yi) in x.iter().zip(y) {
            for i in 0..d {
                b[i] += row[i] * yi;
                for j in 0..d {
                    a[i][j] += row[i] * row[j];
                }
            }
        }
        for (i, row) in a.iter_mut().enumerate() {
            row[i] += if i == 0 { 1e-6 } else { lambda };
        }
        // Gaussian elimination with partial pivoting.
        for col in 0..d {
            let mut piv = col;
            for r in (col + 1)..d {
                if a[r][col].abs() > a[piv][col].abs() {
                    piv = r;
                }
            }
            a.swap(col, piv);
            b.swap(col, piv);
            let diag = a[col][col];
            if diag.abs() < 1e-12 {
                continue;
            }
            for r in (col + 1)..d {
                let factor = a[r][col] / diag;
                for c in col..d {
                    a[r][c] -= factor * a[col][c];
                }
                b[r] -= factor * b[col];
            }
        }
        let mut w = vec![0.0; d];
        for i in (0..d).rev() {
            let mut sum = b[i];
            for j in (i + 1)..d {
                sum -= a[i][j] * w[j];
            }
            w[i] = if a[i][i].abs() < 1e-12 {
                0.0
            } else {
                sum / a[i][i]
            };
        }
        w
    }

    impl CausalOracle for PolyMockOracle {
        fn device_name(&self) -> &str {
            "mock"
        }

        fn has_classifier(&self) -> bool {
            false
        }

        fn predict_regression(
            &self,
            context: RawTable,
            query: Vec<Vec<Cell>>,
            probs: &[f64],
            _num_estimators: usize,
            _seed: u64,
        ) -> PyResult<Vec<Vec<f64>>> {
            let x_tr: Vec<Vec<f64>> = context.context.iter().map(|r| poly_features(r)).collect();
            let y_tr: Vec<f64> = context
                .targets
                .iter()
                .map(|c| match c {
                    Cell::Number(v) => *v,
                    _ => 0.0,
                })
                .collect();
            let w = solve_ridge(&x_tr, &y_tr, 2.0);
            let resid: Vec<f64> = x_tr
                .iter()
                .zip(&y_tr)
                .map(|(phi, &yi)| {
                    let pred: f64 = phi.iter().zip(&w).map(|(a, b)| a * b).sum();
                    yi - pred
                })
                .collect();
            let sigma = std_dev(&resid).max(1e-3);

            let mut out = vec![Vec::with_capacity(query.len()); probs.len() + 1];
            let zs: Vec<f64> = probs.iter().map(|&p| normal_quantile(p)).collect();
            for row in &query {
                let phi = poly_features(row);
                let pred: f64 = phi.iter().zip(&w).map(|(a, b)| a * b).sum();
                out[0].push(pred);
                for (qi, &z) in zs.iter().enumerate() {
                    out[qi + 1].push(pred + sigma * z);
                }
            }
            Ok(out)
        }

        fn predict_classification(
            &self,
            _context: RawTable,
            _query: Vec<Vec<Cell>>,
            _num_estimators: usize,
            _seed: u64,
        ) -> PyResult<(Vec<String>, Vec<Vec<f64>>)> {
            Err(PyValueError::new_err("no classifier in PolyMockOracle"))
        }
    }

    fn num_col(name: &str, vals: Vec<f64>) -> ColData {
        ColData {
            name: name.to_string(),
            dtype: "Float64".to_string(),
            values: ColValues::Numeric(vals.into_iter().map(Some).collect()),
        }
    }

    #[test]
    fn collider_and_meek_r1_recover_exact_dag() {
        // A -> C <- B, C -> D (nonlinear quadratic/linear SCM)
        let mut rng = ChaCha8Rng::seed_from_u64(42);
        let n = 400;
        let a = sample_normals(&mut rng, n);
        let b = sample_normals(&mut rng, n);
        let nc = sample_normals(&mut rng, n);
        let nd = sample_normals(&mut rng, n);
        let c: Vec<f64> = (0..n)
            .map(|i| 0.9 * a[i] - 0.85 * b[i] + 0.35 * nc[i])
            .collect();
        let d: Vec<f64> = (0..n).map(|i| 0.9 * c[i] + 0.65 * nd[i]).collect();

        let cols = vec![
            num_col("A", a),
            num_col("B", b),
            num_col("C", c),
            num_col("D", d),
        ];
        let g = run_causal_discovery(
            &PolyMockOracle,
            cols,
            BTreeMap::new(),
            n,
            CausalOptions::default(),
        )
        .expect("discovery succeeded");

        let dir: BTreeSet<(String, String)> = g.directed_edges().into_iter().collect();
        let expected: BTreeSet<(String, String)> = [
            ("A".into(), "C".into()),
            ("B".into(), "C".into()),
            ("C".into(), "D".into()),
        ]
        .into_iter()
        .collect();
        assert_eq!(
            dir,
            expected,
            "directed={dir:?}, undir={:?}",
            g.undirected_edges()
        );
        assert!(g.undirected_edges().is_empty());
        assert_eq!(g.parents("C"), vec!["A", "B"]);
        assert_eq!(g.children("C"), vec!["D"]);
        assert_eq!(
            g.markov_blanket("A"),
            ["B".to_string(), "C".to_string()].into_iter().collect()
        );
        assert!(g.to_dot().contains("\"A\" -> \"C\""));
        assert!(g.to_mermaid().contains("flowchart LR"));
        assert!(g.to_json(false).unwrap().contains("v_structure"));
        assert!(g.to_digest().contains("A -> C"));
    }

    #[test]
    fn nonlinear_anm_orients_chain_and_linear_gaussian_abstains() {
        let mut rng = ChaCha8Rng::seed_from_u64(7);
        let n = 400;
        let x = sample_normals(&mut rng, n);
        let e1 = sample_normals(&mut rng, n);
        let y: Vec<f64> = (0..n).map(|i| x[i] * x[i] + 0.35 * e1[i]).collect();

        let g = run_causal_discovery(
            &PolyMockOracle,
            vec![num_col("X", x), num_col("Y", y)],
            BTreeMap::new(),
            n,
            CausalOptions::default(),
        )
        .unwrap();
        assert_eq!(g.directed_edges(), vec![("X".to_string(), "Y".to_string())]);

        // Linear-Gaussian pair must abstain honestly.
        let lx = sample_normals(&mut rng, n);
        let le = sample_normals(&mut rng, n);
        let ly: Vec<f64> = (0..n).map(|i| 0.9 * lx[i] + 0.5 * le[i]).collect();
        let g_lin = run_causal_discovery(
            &PolyMockOracle,
            vec![num_col("X", lx), num_col("Y", ly)],
            BTreeMap::new(),
            n,
            CausalOptions::default(),
        )
        .unwrap();
        assert!(g_lin.directed_edges().is_empty());
        assert_eq!(g_lin.undirected_edges().len(), 1);
    }

    #[test]
    fn target_focus_prunes_unrelated_columns() {
        let mut rng = ChaCha8Rng::seed_from_u64(99);
        let n = 400;
        let x = sample_normals(&mut rng, n);
        let e = sample_normals(&mut rng, n);
        let y: Vec<f64> = (0..n).map(|i| x[i] * x[i] + 0.3 * e[i]).collect();
        let mut cols = vec![num_col("X", x), num_col("Y", y)];
        for k in 0..8 {
            cols.push(num_col(&format!("noise_{k}"), sample_normals(&mut rng, n)));
        }
        let opts = CausalOptions {
            target: Some("Y".to_string()),
            ..CausalOptions::default()
        };
        let g = run_causal_discovery(&PolyMockOracle, cols, BTreeMap::new(), n, opts).unwrap();
        assert_eq!(g.directed_edges(), vec![("X".to_string(), "Y".to_string())]);
        assert_eq!(g.coverage.target_focused.as_deref(), Some("Y"));
        assert_eq!(g.coverage.target_pruned_columns.len(), 8);
    }

    #[test]
    fn temporal_prior_orients_linear_pair() {
        let mut rng = ChaCha8Rng::seed_from_u64(13);
        let n = 400;
        let x = sample_normals(&mut rng, n);
        let e = sample_normals(&mut rng, n);
        let y: Vec<f64> = (0..n).map(|i| 0.9 * x[i] + 0.4 * e[i]).collect();
        let opts = CausalOptions {
            temporal_order: Some(vec![vec!["X".to_string()], vec!["Y".to_string()]]),
            ..CausalOptions::default()
        };
        let g = run_causal_discovery(
            &PolyMockOracle,
            vec![num_col("X", x), num_col("Y", y)],
            BTreeMap::new(),
            n,
            opts,
        )
        .unwrap();
        assert_eq!(g.directed_edges(), vec![("X".to_string(), "Y".to_string())]);
        assert_eq!(g.edges[0].orientation_method, "temporal_prior");
    }
}
