//! Pure-Rust Data-Generating Process (DGP) specification discovery on Kumo Tabular.
//!
//! Uses a single KV-cached `KumoFitted` context (plus a lightweight 2-fold OOF
//! quantile check) to reverse-engineer the functional structure of `P(Y | X)`:
//!
//! 1. **Shadow-null variable screening**: OAT/ICE sensitivity calibrated against
//!    3 permuted noise columns to separate active predictors from distractors.
//! 2. **Conditional distribution diagnosis**: 2-fold OOF quantile spread vs mean
//!    (variance-mean law, tail ratio, heteroscedasticity, family recommendation).
//! 3. **1D on-manifold ALE functional forms**: linearity ($R^2$), log-input
//!    linearization, monotonicity, quantile-knot safety, ARD relevance weights,
//!    and additive fidelity ceiling ($R^2_{\text{add}}$).
//! 4. **Targeted pairwise fANOVA**: 2nd-order ALE (numeric × numeric) and
//!    level-stratified ALE contrasts (numeric × categorical) on high-ICE
//!    variables, certifying the glass-box ceiling ($R^2_{\text{GA2M}}$).
//! 5. **Sparse active-subspace indices** (Constantine 2015): when
//!    $R^2_{\text{GA2M}} < 0.96$, central-difference gradients on the cached
//!    context extract 1–2 sparse oblique / power-law combinations.

use super::residual_pairs::{Values, check_pairs};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::time::Instant;

use paddock_models::kumo::recipe::Cell;
use polars::prelude::*;
use pyo3::PyResult;
use pyo3::exceptions::PyValueError;
use rand::SeedableRng;
use rand::seq::SliceRandom;
use rand_chacha::ChaCha8Rng;
use serde::Serialize;

use crate::Engine;
use crate::causal::doe::{DEFAULT_OAT_PROBS, inspect_fitted_frame};
use crate::causal::stats::std_dev;
use crate::fitted::KumoFitted;
use crate::prediction::{MAX_CELLS, MAX_CONTEXT, cells, label_columns, level_index};
use crate::scoring::polars_error;

const OOF_QUANTILES: &[f64] = &[0.05, 0.16, 0.25, 0.50, 0.75, 0.84, 0.95];

#[derive(Clone, Debug)]
pub(crate) struct DgpSpecOptions {
    pub(crate) num_estimators: usize,
    pub(crate) max_rows: usize,
    pub(crate) seed: u64,
    pub(crate) include_interactions: bool,
    pub(crate) include_indices: bool,
    pub(crate) max_features: usize,
    pub(crate) max_interactions: usize,
    pub(crate) max_indices: usize,
    pub(crate) shadow_factor: f64,
    pub(crate) min_sensitivity: f64,
    pub(crate) min_interaction_share: f64,
    pub(crate) ale_bins: usize,
    pub(crate) ale2_bins: usize,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct DgpFeatureSpec {
    pub(crate) feature: String,
    pub(crate) kind: String, // "numeric" | "categorical"
    pub(crate) n_unique: usize,
    pub(crate) importance: f64,
    pub(crate) oat_mean_rms: f64,
    pub(crate) oat_quantile_rms: f64,
    pub(crate) ice_interaction: f64,
    pub(crate) ard_weight: f64,
    pub(crate) monotonicity: Option<f64>,
    pub(crate) r2_linear: f64,
    pub(crate) shape: String,
    pub(crate) transform: String, // "identity" | "log"
    pub(crate) learner: String,   // "bols" | "bmono_inc" | "bmono_dec" | "bbs" | "brandom"
    pub(crate) df: usize,
    pub(crate) can_quantile_knots: bool,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct DgpInteractionSpec {
    pub(crate) var1: String,
    pub(crate) var2: String,
    pub(crate) kind: String, // "num_num" | "num_cat" | "cat_cat"
    pub(crate) variance_share: f64,
    pub(crate) term_type: String, // "tensor_spline" | "varying_coeff" | "linear_interaction" | "level_table"
    /// "kumo" for a pair read off Kumo's predictions, "data" for one that only
    /// the check against the data found.
    pub(crate) source: String,
}

impl DgpInteractionSpec {
    /// Name of the column that `apply_transforms` adds for two label columns.
    pub(crate) fn joint_column(&self) -> String {
        format!("{}_x_{}", self.var1, self.var2)
    }
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct IndexComponent {
    pub(crate) feature: String,
    pub(crate) weight: f64,
    pub(crate) scale_mode: String, // "log" | "sd"
    pub(crate) center: f64,
    pub(crate) scale: f64,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct DgpIndexSpec {
    pub(crate) name: String,
    pub(crate) eig_share: f64,
    pub(crate) expression: String,
    pub(crate) components: Vec<IndexComponent>,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct DgpDistributionSpec {
    pub(crate) target_transform: String, // "identity" | "log"
    pub(crate) mean_var_slope: f64,
    pub(crate) mean_var_r2: f64,
    pub(crate) tail_ratio: f64,
    pub(crate) scale_cv: f64,
    pub(crate) heteroscedastic: bool,
    pub(crate) recommended_family: String,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct DgpFidelitySpec {
    pub(crate) r2_additive: f64,
    pub(crate) r2_ga2m: f64,
    /// Held-out R² on the data of an additive model in binned columns with
    /// the pairs of this specification.
    pub(crate) r2_data: f64,
    /// Pairs the data still follow beyond this specification.
    pub(crate) unexplained_pairs: Vec<String>,
    /// Whether the main effects and pairs reproduce Kumo's predictions
    /// (`r2_ga2m >= 0.95`) and no pair is left in the data.
    pub(crate) glass_box_sufficient: bool,
    pub(crate) residual_share: f64,
    pub(crate) higher_order_features: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct DgpCoverage {
    pub(crate) n_rows_input: usize,
    pub(crate) n_rows_context: usize,
    pub(crate) p_input: usize,
    pub(crate) p_selected: usize,
    pub(crate) p_dropped: usize,
    pub(crate) estimators_screening: usize,
    pub(crate) estimators_main: usize,
    pub(crate) shadow_mean_floor: f64,
    pub(crate) shadow_ice_floor: f64,
    pub(crate) fallback_triggered: bool,
    pub(crate) timings_seconds: BTreeMap<String, f64>,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct DgpSpecData {
    pub(crate) target: String,
    pub(crate) all_features: Vec<String>,
    pub(crate) selected_features: Vec<String>,
    pub(crate) dropped_features: Vec<String>,
    pub(crate) distribution: DgpDistributionSpec,
    pub(crate) features: Vec<DgpFeatureSpec>,
    pub(crate) interactions: Vec<DgpInteractionSpec>,
    pub(crate) indices: Vec<DgpIndexSpec>,
    pub(crate) fidelity: DgpFidelitySpec,
    pub(crate) coverage: DgpCoverage,
}

impl DgpSpecData {
    pub(crate) fn features_frame(&self) -> PolarsResult<DataFrame> {
        let feature: Vec<&str> = self.features.iter().map(|f| f.feature.as_str()).collect();
        let kind: Vec<&str> = self.features.iter().map(|f| f.kind.as_str()).collect();
        let n_unique: Vec<u32> = self.features.iter().map(|f| f.n_unique as u32).collect();
        let importance: Vec<f64> = self.features.iter().map(|f| f.importance).collect();
        let oat_mean_rms: Vec<f64> = self.features.iter().map(|f| f.oat_mean_rms).collect();
        let oat_quantile_rms: Vec<f64> = self.features.iter().map(|f| f.oat_quantile_rms).collect();
        let ice_interaction: Vec<f64> = self.features.iter().map(|f| f.ice_interaction).collect();
        let ard_weight: Vec<f64> = self.features.iter().map(|f| f.ard_weight).collect();
        let monotonicity: Vec<Option<f64>> = self.features.iter().map(|f| f.monotonicity).collect();
        let r2_linear: Vec<f64> = self.features.iter().map(|f| f.r2_linear).collect();
        let shape: Vec<&str> = self.features.iter().map(|f| f.shape.as_str()).collect();
        let transform: Vec<&str> = self.features.iter().map(|f| f.transform.as_str()).collect();
        let learner: Vec<&str> = self.features.iter().map(|f| f.learner.as_str()).collect();
        let df: Vec<u32> = self.features.iter().map(|f| f.df as u32).collect();
        let can_qk: Vec<bool> = self.features.iter().map(|f| f.can_quantile_knots).collect();

        DataFrame::new_infer_height(vec![
            Column::new("feature".into(), feature),
            Column::new("kind".into(), kind),
            Column::new("n_unique".into(), n_unique),
            Column::new("importance".into(), importance),
            Column::new("oat_mean_rms".into(), oat_mean_rms),
            Column::new("oat_quantile_rms".into(), oat_quantile_rms),
            Column::new("ice_interaction".into(), ice_interaction),
            Column::new("ard_weight".into(), ard_weight),
            Column::new("monotonicity".into(), monotonicity),
            Column::new("r2_linear".into(), r2_linear),
            Column::new("shape".into(), shape),
            Column::new("transform".into(), transform),
            Column::new("learner".into(), learner),
            Column::new("df".into(), df),
            Column::new("can_quantile_knots".into(), can_qk),
        ])
    }

    pub(crate) fn interactions_frame(&self) -> PolarsResult<DataFrame> {
        let var1: Vec<&str> = self.interactions.iter().map(|i| i.var1.as_str()).collect();
        let var2: Vec<&str> = self.interactions.iter().map(|i| i.var2.as_str()).collect();
        let kind: Vec<&str> = self.interactions.iter().map(|i| i.kind.as_str()).collect();
        let share: Vec<f64> = self.interactions.iter().map(|i| i.variance_share).collect();
        let term_type: Vec<&str> = self
            .interactions
            .iter()
            .map(|i| i.term_type.as_str())
            .collect();
        let source: Vec<&str> = self
            .interactions
            .iter()
            .map(|i| i.source.as_str())
            .collect();

        DataFrame::new_infer_height(vec![
            Column::new("var1".into(), var1),
            Column::new("var2".into(), var2),
            Column::new("kind".into(), kind),
            Column::new("variance_share".into(), share),
            Column::new("term_type".into(), term_type),
            Column::new("source".into(), source),
        ])
    }

    pub(crate) fn indices_frame(&self) -> PolarsResult<DataFrame> {
        let names: Vec<&str> = self.indices.iter().map(|i| i.name.as_str()).collect();
        let shares: Vec<f64> = self.indices.iter().map(|i| i.eig_share).collect();
        let exprs: Vec<&str> = self.indices.iter().map(|i| i.expression.as_str()).collect();
        let weights_json: Vec<String> = self
            .indices
            .iter()
            .map(|i| {
                let map: BTreeMap<&str, f64> = i
                    .components
                    .iter()
                    .map(|c| (c.feature.as_str(), c.weight))
                    .collect();
                serde_json::to_string(&map).unwrap_or_else(|_| "{}".to_string())
            })
            .collect();

        DataFrame::new_infer_height(vec![
            Column::new("index_name".into(), names),
            Column::new("eig_share".into(), shares),
            Column::new("expression".into(), exprs),
            Column::new("weights_json".into(), weights_json),
        ])
    }

    pub(crate) fn ard_weights_map(&self) -> BTreeMap<String, f64> {
        self.features
            .iter()
            .map(|f| (f.feature.clone(), f.ard_weight))
            .collect()
    }

    pub(crate) fn apply_transforms(
        &self,
        df: &DataFrame,
        include_indices: bool,
    ) -> PolarsResult<DataFrame> {
        let mut out = df.clone();
        let n = out.height();
        let mut extra_cols: Vec<Column> = Vec::new();

        for fs in &self.features {
            if fs.transform == "log"
                && let Ok(col) = out.column(&fs.feature)
            {
                let casted = col.cast(&DataType::Float64)?;
                let vals: Vec<Option<f64>> = casted
                    .f64()?
                    .iter()
                    .map(|opt| opt.map(|v| v.max(1e-9).ln()))
                    .collect();
                extra_cols.push(Column::new(format!("log_{}", fs.feature).into(), vals));
            }
        }

        for inter in self.interactions.iter().filter(|i| i.kind == "cat_cat") {
            let (Ok(a), Ok(b)) = (out.column(&inter.var1), out.column(&inter.var2)) else {
                continue;
            };
            let (a, b) = (a.cast(&DataType::String)?, b.cast(&DataType::String)?);
            let vals: Vec<String> = a
                .str()?
                .iter()
                .zip(b.str()?.iter())
                .map(|(a, b)| format!("{}:{}", a.unwrap_or("(missing)"), b.unwrap_or("(missing)")))
                .collect();
            extra_cols.push(Column::new(inter.joint_column().into(), vals));
        }

        if include_indices {
            for idx in &self.indices {
                let mut z = vec![0.0f64; n];
                let mut all_present = true;
                for comp in &idx.components {
                    let Ok(col) = out.column(&comp.feature) else {
                        all_present = false;
                        break;
                    };
                    let casted = col.cast(&DataType::Float64)?;
                    let ca = casted.f64()?;
                    let denom = comp.scale.max(1e-9);
                    let is_log = comp.scale_mode == "log";
                    for (acc, opt) in z.iter_mut().zip(ca.iter()) {
                        let raw = opt.filter(|v| v.is_finite()).unwrap_or(comp.center);
                        let v = if is_log {
                            (raw.max(1e-9).ln() - comp.center) / denom
                        } else {
                            (raw - comp.center) / denom
                        };
                        *acc += comp.weight * v;
                    }
                }
                if all_present {
                    extra_cols.push(Column::new(idx.name.clone().into(), z));
                }
            }
        }

        if !extra_cols.is_empty() {
            out.hstack_mut(&extra_cols)?;
        }
        Ok(out)
    }

    /// Compile the discovered DGP specification into an `mboostrs`-compatible formula string.
    ///
    /// Respects `mboostrs` constraints:
    /// - `knot_placement='quantile'` is emitted only when `can_quantile_knots` is verified.
    /// - `center=TRUE` on `%X%` is emitted only when both margins are `bbs(...)`.
    /// - `bbs(num, by=cat, df=...)` sets `df >= 2 * (levels - 1) + 2` so the penalty null
    ///   space never exceeds `df`.
    pub(crate) fn to_mboostrs_formula(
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
        let resp_raw = response.unwrap_or(&self.target);
        let resp = if use_target_transform && self.distribution.target_transform == "log" {
            format!("log({resp_raw})")
        } else {
            resp_raw.to_string()
        };

        let feat_map: HashMap<&str, &DgpFeatureSpec> = self
            .features
            .iter()
            .map(|f| (f.feature.as_str(), f))
            .collect();

        let col_for = |name: &str| -> String {
            match feat_map.get(name) {
                Some(fs) if fs.transform == "log" => format!("log_{name}"),
                _ => name.to_string(),
            }
        };

        let mut terms: Vec<String> = Vec::new();
        for fs in &self.features {
            let col = col_for(&fs.feature);
            if fs.kind == "categorical" {
                if fs.learner == "brandom" {
                    terms.push(format!("brandom({col})"));
                } else {
                    terms.push(format!("bols({col})"));
                }
            } else if fs.learner == "bols" || fs.n_unique <= 5 {
                terms.push(format!("bols({col})"));
            } else if fs.learner == "bmono_inc" {
                terms.push(format!("bmono({col}, constraint='increasing')"));
            } else if fs.learner == "bmono_dec" {
                terms.push(format!("bmono({col}, constraint='decreasing')"));
            } else if fs.can_quantile_knots {
                let knots = (fs.n_unique / 2).clamp(6, 20);
                terms.push(format!(
                    "bbs({col}, df={}, knots={knots}, knot_placement='quantile')",
                    fs.df
                ));
            } else {
                let knots = fs.n_unique.saturating_sub(2).clamp(4, 10);
                let df = fs.df.min(knots).max(2);
                terms.push(format!("bbs({col}, df={df}, knots={knots})"));
            }
        }

        if include_interactions {
            for inter in &self.interactions {
                let (Some(f1), Some(f2)) = (
                    feat_map.get(inter.var1.as_str()),
                    feat_map.get(inter.var2.as_str()),
                ) else {
                    continue;
                };
                let c1 = col_for(&inter.var1);
                let c2 = col_for(&inter.var2);
                if inter.kind == "num_num" {
                    let both_bbs = f1.n_unique > 5 && f2.n_unique > 5;
                    let c_opt = if both_bbs { ", center=TRUE" } else { "" };
                    let k_max = if inter.variance_share >= 0.05 { 10 } else { 7 };
                    let marg = |col: &str, fs: &DgpFeatureSpec| -> String {
                        if fs.n_unique <= 5 {
                            format!("bols({col})")
                        } else if fs.can_quantile_knots {
                            let k = (fs.n_unique / 3).clamp(5, k_max);
                            format!("bbs({col}, knots={k}, knot_placement='quantile'{c_opt})")
                        } else {
                            let k = fs.n_unique.saturating_sub(2).clamp(4, k_max);
                            format!("bbs({col}, knots={k}{c_opt})")
                        }
                    };
                    terms.push(format!("{} %X% {}", marg(&c1, f1), marg(&c2, f2)));
                } else if inter.kind == "num_cat" {
                    // var1 is numeric, var2 is categorical
                    // Unpenalized null space of factor by= is 2 * (levels - 1) (plus intercept).
                    let min_df = 2 * f2.n_unique.saturating_sub(1) + 2;
                    let df_by = min_df.max(6);
                    if f1.can_quantile_knots && f2.n_unique <= 16 {
                        let k1 = (f1.n_unique / 3).clamp(6, 12);
                        terms.push(format!(
                            "bbs({c1}, by={c2}, df={df_by}, knots={k1}, knot_placement='quantile')"
                        ));
                    } else if f1.n_unique >= 6 && f2.n_unique <= 16 {
                        let k1 = f1.n_unique.saturating_sub(2).clamp(4, 8);
                        terms.push(format!("bbs({c1}, by={c2}, df={df_by}, knots={k1})"));
                    } else {
                        terms.push(format!("bols({c1}, by={c2})"));
                    }
                } else if inter.kind == "cat_cat" {
                    terms.push(format!("bols({})", inter.joint_column()));
                }
            }
        }

        if include_indices && !self.indices.is_empty() {
            for idx in &self.indices {
                terms.push(format!(
                    "bbs({}, df=5, knots=16, knot_placement='quantile')",
                    idx.name
                ));
            }
            if self.indices.len() >= 2 {
                terms.push(format!(
                    "bbs({}, knots=8, knot_placement='quantile', center=TRUE) %X% bbs({}, knots=8, knot_placement='quantile', center=TRUE)",
                    self.indices[0].name, self.indices[1].name
                ));
            }
        }

        if include_radial {
            let num_vars: Vec<String> = self
                .features
                .iter()
                .filter(|f| f.kind == "numeric")
                .take(10)
                .map(|f| col_for(&f.feature))
                .collect();
            if num_vars.len() >= 2 {
                let knots = (self.coverage.n_rows_input / 3).clamp(120, 400);
                let df_r = (knots / 6).clamp(16, 48);
                let w_arg = match radial_weights {
                    Some(sym) if !sym.is_empty() => format!(", weights={sym}"),
                    _ => String::new(),
                };
                terms.push(format!(
                    "brad({}, knots={knots}, df={df_r}, scale=True, kernel='{radial_kernel}', centre_method='density'{w_arg})",
                    num_vars.join(", ")
                ));
            }
        }

        if include_residual_tree && self.fidelity.higher_order_features.len() >= 2 {
            let cols: Vec<String> = self
                .fidelity
                .higher_order_features
                .iter()
                .take(6)
                .map(|v| col_for(v))
                .collect();
            terms.push(format!("btree({}, maxdepth=3)", cols.join(", ")));
        }

        if terms.is_empty() {
            let first = self
                .all_features
                .first()
                .cloned()
                .unwrap_or_else(|| "1".to_string());
            terms.push(format!("bols({first})"));
        }

        format!("{resp} ~ {}", terms.join(" + "))
    }

    pub(crate) fn to_mboostrs_stages(
        &self,
        radial_kernel: &str,
        include_radial: bool,
        include_tree: bool,
        tree_maxdepth: usize,
        max_tree_features: usize,
    ) -> BTreeMap<String, String> {
        let mut stages: BTreeMap<String, String> = BTreeMap::new();
        let feat_map: HashMap<&str, &DgpFeatureSpec> = self
            .features
            .iter()
            .map(|f| (f.feature.as_str(), f))
            .collect();
        let col_for = |name: &str| -> String {
            match feat_map.get(name) {
                Some(f) if f.transform == "log" => format!("log_{name}"),
                _ => name.to_string(),
            }
        };

        let rhs_of = |formula: String| -> String {
            formula
                .split_once('~')
                .map(|(_, rhs)| rhs.trim().to_string())
                .unwrap_or(formula)
        };

        // Stage 1: main (1D terms only)
        let main_rhs = rhs_of(self.to_mboostrs_formula(
            false,
            false,
            false,
            false,
            radial_kernel,
            None,
            false,
            None,
        ));
        if !main_rhs.is_empty() {
            stages.insert("main".to_string(), main_rhs.clone());
        }

        // Stage 2: pairs (fANOVA interactions + ActiveIndex terms beyond main)
        let ga2m_rhs = rhs_of(self.to_mboostrs_formula(
            true,
            true,
            false,
            false,
            radial_kernel,
            None,
            false,
            None,
        ));
        if ga2m_rhs.len() > main_rhs.len() && ga2m_rhs.starts_with(&main_rhs) {
            let tail = ga2m_rhs[main_rhs.len()..]
                .trim()
                .trim_start_matches('+')
                .trim();
            if !tail.is_empty() {
                stages.insert("pairs".to_string(), tail.to_string());
            }
        }

        // Stage 3: surface (Kumo-ARD radial basis)
        if include_radial {
            let num_vars: Vec<String> = self
                .features
                .iter()
                .filter(|f| f.kind == "numeric")
                .take(10)
                .map(|f| col_for(&f.feature))
                .collect();
            if num_vars.len() >= 2 {
                let knots = (self.coverage.n_rows_input / 3).clamp(120, 400);
                let df_r = (knots / 6).clamp(16, 48);
                stages.insert(
                    "surface".to_string(),
                    format!(
                        "brad({}, knots={knots}, df={df_r}, scale=True, kernel='{radial_kernel}', centre_method='density', weights=ard)",
                        num_vars.join(", ")
                    ),
                );
            }
        }

        // Stage 4: tree (residual btree over higher-order + top ARD features)
        if include_tree {
            let mut ranked: Vec<&DgpFeatureSpec> = self.features.iter().collect();
            ranked.sort_by(|a, b| {
                b.ard_weight
                    .partial_cmp(&a.ard_weight)
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            let mut tree_cols: Vec<String> = Vec::new();
            for v in &self.fidelity.higher_order_features {
                let c = col_for(v);
                if !tree_cols.contains(&c) {
                    tree_cols.push(c);
                }
                if tree_cols.len() >= max_tree_features {
                    break;
                }
            }
            for f in ranked {
                if tree_cols.len() >= max_tree_features {
                    break;
                }
                let c = col_for(&f.feature);
                if !tree_cols.contains(&c) {
                    tree_cols.push(c);
                }
            }
            if tree_cols.len() >= 2 {
                stages.insert(
                    "tree".to_string(),
                    format!("btree({}, maxdepth={tree_maxdepth})", tree_cols.join(", ")),
                );
            }
        }

        stages
    }

    pub(crate) fn to_digest(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!(
            "Kumo DGP Specification for `{}` ({} -> {} features, {} dropped)\n",
            self.target, self.coverage.p_input, self.coverage.p_selected, self.coverage.p_dropped
        ));
        out.push_str(&format!(
            "  Share of Kumo's predictions reproduced: main effects {:.3}, with pairs {:.3}{}\n",
            self.fidelity.r2_additive,
            self.fidelity.r2_ga2m,
            if self.fidelity.r2_ga2m >= 0.95 {
                ""
            } else {
                " (three-way or finer structure is left)"
            }
        ));
        out.push_str(&format!(
            "  Against the data: held-out R² {:.3} for binned main effects and these pairs; {}\n",
            self.fidelity.r2_data,
            if self.fidelity.unexplained_pairs.is_empty() {
                "no pair is left in the residuals".to_string()
            } else {
                format!(
                    "pairs still left: {}",
                    self.fidelity.unexplained_pairs.join(", ")
                )
            }
        ));
        out.push_str(
            "  Not checked: earlier values of a column, slopes and shifts of single groups.\n",
        );
        out.push_str(&format!(
            "  Distribution: family={}, target_transform={}, heteroscedastic={} (scale_cv={:.2}, tail_ratio={:.2})\n",
            self.distribution.recommended_family,
            self.distribution.target_transform,
            self.distribution.heteroscedastic,
            self.distribution.scale_cv,
            self.distribution.tail_ratio
        ));
        out.push_str("  Main effects:\n");
        for fs in self.features.iter().take(12) {
            let tf = if fs.transform == "log" { " [log]" } else { "" };
            out.push_str(&format!(
                "    - {:24} {:10}{} (imp={:.3}, ice={:.3}, r2_lin={:.2}, ard={:.3})\n",
                fs.feature,
                fs.learner,
                tf,
                fs.oat_mean_rms,
                fs.ice_interaction,
                fs.r2_linear,
                fs.ard_weight
            ));
        }
        if !self.interactions.is_empty() {
            out.push_str("  Pairwise interactions:\n");
            for inter in &self.interactions {
                out.push_str(&format!(
                    "    - {} × {} ({}, share={:.3}, from {})\n",
                    inter.var1, inter.var2, inter.term_type, inter.variance_share, inter.source
                ));
            }
        }
        if !self.indices.is_empty() {
            out.push_str("  Active-subspace indices:\n");
            for idx in &self.indices {
                out.push_str(&format!(
                    "    - {} (eig_share={:.2}): {}\n",
                    idx.name, idx.eig_share, idx.expression
                ));
            }
        }
        out
    }

    pub(crate) fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }
}

// ============================================================================
// Pure-Rust numerical helpers (OLS, Jacobi eigen, 1D/2D ALE, interpolation)
// ============================================================================

fn quantile_sorted(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let pos = p.clamp(0.0, 1.0) * (sorted.len() - 1) as f64;
    let lo = pos.floor() as usize;
    let hi = pos.ceil() as usize;
    let frac = pos - lo as f64;
    sorted[lo] * (1.0 - frac) + sorted[hi] * frac
}

fn quantile_edges(vals: &[f64], bins: usize) -> Vec<f64> {
    let mut s: Vec<f64> = vals.iter().copied().filter(|v| v.is_finite()).collect();
    if s.is_empty() {
        return vec![0.0, 1.0];
    }
    s.sort_by(f64::total_cmp);
    let mut uniq = s.clone();
    uniq.dedup_by(|a, b| (*a - *b).abs() <= 1e-12);
    if uniq.len() <= bins + 1 {
        if uniq.len() < 2 {
            return vec![uniq[0], uniq[0] + 1e-9];
        }
        return uniq;
    }
    let mut edges: Vec<f64> = Vec::with_capacity(bins + 1);
    for k in 0..=bins {
        let p = k as f64 / bins as f64;
        let q = quantile_sorted(&s, p);
        if edges.last().is_none_or(|&prev| (q - prev).abs() > 1e-12) {
            edges.push(q);
        }
    }
    if edges.len() < 2 {
        vec![s[0], s[s.len() - 1] + 1e-9]
    } else {
        edges
    }
}

fn bin_of(x: f64, edges: &[f64]) -> usize {
    // Returns 1..=edges.len()-1 such that x is in (edges[b-1], edges[b]]
    let idx = edges.partition_point(|&e| e < x);
    idx.clamp(1, edges.len().saturating_sub(1).max(1))
}

fn interp_1d(x: f64, xp: &[f64], fp: &[f64]) -> f64 {
    if xp.is_empty() || fp.is_empty() {
        return 0.0;
    }
    if x <= xp[0] {
        return fp[0];
    }
    let last = xp.len() - 1;
    if x >= xp[last] {
        return fp[last];
    }
    let hi = xp.partition_point(|&v| v < x).clamp(1, last);
    let lo = hi - 1;
    let dx = (xp[hi] - xp[lo]).max(1e-12);
    let t = ((x - xp[lo]) / dx).clamp(0.0, 1.0);
    fp[lo] + t * (fp[hi] - fp[lo])
}

fn bilinear_interp(x1: f64, x2: f64, e1: &[f64], e2: &[f64], z: &[Vec<f64>]) -> f64 {
    let n1 = e1.len();
    let n2 = e2.len();
    if n1 == 0 || n2 == 0 {
        return 0.0;
    }
    let (i0, i1, t1) = if x1 <= e1[0] {
        (0, 0, 0.0)
    } else if x1 >= e1[n1 - 1] {
        (n1 - 1, n1 - 1, 0.0)
    } else {
        let hi = e1.partition_point(|&v| v < x1).clamp(1, n1 - 1);
        let lo = hi - 1;
        (
            lo,
            hi,
            ((x1 - e1[lo]) / (e1[hi] - e1[lo]).max(1e-12)).clamp(0.0, 1.0),
        )
    };
    let (j0, j1, t2) = if x2 <= e2[0] {
        (0, 0, 0.0)
    } else if x2 >= e2[n2 - 1] {
        (n2 - 1, n2 - 1, 0.0)
    } else {
        let hi = e2.partition_point(|&v| v < x2).clamp(1, n2 - 1);
        let lo = hi - 1;
        (
            lo,
            hi,
            ((x2 - e2[lo]) / (e2[hi] - e2[lo]).max(1e-12)).clamp(0.0, 1.0),
        )
    };
    let z00 = z[i0][j0];
    let z10 = z[i1][j0];
    let z01 = z[i0][j1];
    let z11 = z[i1][j1];
    let a = z00 + t1 * (z10 - z00);
    let b = z01 + t1 * (z11 - z01);
    a + t2 * (b - a)
}

fn variance(vals: &[f64]) -> f64 {
    if vals.len() < 2 {
        return 0.0;
    }
    let mean = vals.iter().sum::<f64>() / vals.len() as f64;
    vals.iter().map(|&v| (v - mean) * (v - mean)).sum::<f64>() / vals.len() as f64
}

fn skewness(vals: &[f64]) -> f64 {
    let n = vals.len();
    if n < 3 {
        return 0.0;
    }
    let nf = n as f64;
    let mean = vals.iter().sum::<f64>() / nf;
    let m2 = vals.iter().map(|&v| (v - mean).powi(2)).sum::<f64>() / nf;
    let m3 = vals.iter().map(|&v| (v - mean).powi(3)).sum::<f64>() / nf;
    let sd = m2.sqrt();
    if sd < 1e-12 { 0.0 } else { m3 / (sd * sd * sd) }
}

/// Simple 1D OLS: returns `(slope, r2)` for `y ~ intercept + slope * x`.
fn simple_ols(x: &[f64], y: &[f64]) -> (f64, f64) {
    let n = x.len().min(y.len());
    if n < 3 {
        return (0.0, 0.0);
    }
    let nf = n as f64;
    let mx = x.iter().take(n).sum::<f64>() / nf;
    let my = y.iter().take(n).sum::<f64>() / nf;
    let mut sxx = 0.0;
    let mut syy = 0.0;
    let mut sxy = 0.0;
    for i in 0..n {
        let dx = x[i] - mx;
        let dy = y[i] - my;
        sxx += dx * dx;
        syy += dy * dy;
        sxy += dx * dy;
    }
    if sxx < 1e-18 || syy < 1e-18 {
        return (0.0, 1.0);
    }
    let slope = sxy / sxx;
    let r2 = ((sxy * sxy) / (sxx * syy)).clamp(0.0, 1.0);
    (slope, r2)
}

/// Ridge-stabilized OLS $R^2$ of `y` projected onto columns `cols` (with intercept).
fn multi_ols_r2(cols: &[Vec<f64>], y: &[f64]) -> f64 {
    let n = y.len();
    if n < 4 || cols.is_empty() {
        return 0.0;
    }
    let var_y = variance(y);
    if var_y < 1e-18 {
        return 1.0;
    }
    let my = y.iter().sum::<f64>() / n as f64;
    let yc: Vec<f64> = y.iter().map(|&v| v - my).collect();

    // Center & scale non-constant predictor columns
    let mut xc: Vec<Vec<f64>> = Vec::new();
    for col in cols {
        if col.len() != n {
            continue;
        }
        let m = col.iter().sum::<f64>() / n as f64;
        let v: Vec<f64> = col.iter().map(|&val| val - m).collect();
        let norm = v.iter().map(|&u| u * u).sum::<f64>().sqrt();
        if norm > 1e-10 {
            xc.push(v.into_iter().map(|u| u / norm).collect());
        }
    }
    let p = xc.len();
    if p == 0 {
        return 0.0;
    }

    // Normal equations (X^T X + ridge * I) beta = X^T y
    let mut a = vec![vec![0.0f64; p]; p];
    let mut b = vec![0.0f64; p];
    for i in 0..p {
        let xi = &xc[i];
        b[i] = xi.iter().zip(&yc).map(|(&u, &v)| u * v).sum();
        for j in i..p {
            let dot: f64 = xi.iter().zip(&xc[j]).map(|(&u, &v)| u * v).sum();
            a[i][j] = dot;
            a[j][i] = dot;
        }
        a[i][i] += 1e-8;
    }

    let Some(beta) = solve_linear_system(&mut a, &mut b) else {
        return 0.0;
    };

    let mut rss = 0.0;
    for r in 0..n {
        let mut pred = 0.0;
        for j in 0..p {
            pred += beta[j] * xc[j][r];
        }
        let err = yc[r] - pred;
        rss += err * err;
    }
    let tss = var_y * n as f64;
    (1.0 - rss / tss.max(1e-18)).clamp(0.0, 1.0)
}

fn solve_linear_system(a: &mut [Vec<f64>], b: &mut [f64]) -> Option<Vec<f64>> {
    let n = b.len();
    for col in 0..n {
        // Partial pivoting
        let mut pivot = col;
        let mut max_val = a[col][col].abs();
        for row in (col + 1)..n {
            let v = a[row][col].abs();
            if v > max_val {
                max_val = v;
                pivot = row;
            }
        }
        if max_val < 1e-14 {
            return None;
        }
        if pivot != col {
            a.swap(col, pivot);
            b.swap(col, pivot);
        }
        let diag = a[col][col];
        for row in (col + 1)..n {
            let factor = a[row][col] / diag;
            a[row][col] = 0.0;
            for k in (col + 1)..n {
                a[row][k] -= factor * a[col][k];
            }
            b[row] -= factor * b[col];
        }
    }
    let mut x = vec![0.0f64; n];
    for i in (0..n).rev() {
        let mut sum = b[i];
        for k in (i + 1)..n {
            sum -= a[i][k] * x[k];
        }
        x[i] = sum / a[i][i];
    }
    Some(x)
}

/// Jacobi symmetric eigensolver for small dense symmetric matrices ($d \le 32$).
///
/// Returns eigenvalues sorted descending and corresponding unit eigenvectors (each a `Vec<f64>`).
fn jacobi_symmetric_eigen(mat: &[Vec<f64>]) -> (Vec<f64>, Vec<Vec<f64>>) {
    let n = mat.len();
    if n == 0 {
        return (Vec::new(), Vec::new());
    }
    let mut a: Vec<Vec<f64>> = mat.to_vec();
    let mut v: Vec<Vec<f64>> = (0..n)
        .map(|i| {
            let mut row = vec![0.0; n];
            row[i] = 1.0;
            row
        })
        .collect();

    let max_sweeps = 60 * n * n;
    for _ in 0..max_sweeps {
        let mut p = 0;
        let mut q = 0;
        let mut max_off = 0.0f64;
        for i in 0..n {
            for j in (i + 1)..n {
                let val = a[i][j].abs();
                if val > max_off {
                    max_off = val;
                    p = i;
                    q = j;
                }
            }
        }
        if max_off < 1e-12 {
            break;
        }
        let app = a[p][p];
        let aqq = a[q][q];
        let apq = a[p][q];
        let tau = (aqq - app) / (2.0 * apq);
        let t = if tau >= 0.0 {
            1.0 / (tau + (1.0 + tau * tau).sqrt())
        } else {
            -1.0 / (-tau + (1.0 + tau * tau).sqrt())
        };
        let c = 1.0 / (1.0 + t * t).sqrt();
        let s = t * c;

        a[p][p] = app - t * apq;
        a[q][q] = aqq + t * apq;
        a[p][q] = 0.0;
        a[q][p] = 0.0;

        for k in 0..n {
            if k != p && k != q {
                let akp = a[k][p];
                let akq = a[k][q];
                a[k][p] = c * akp - s * akq;
                a[p][k] = a[k][p];
                a[k][q] = s * akp + c * akq;
                a[q][k] = a[k][q];
            }
            let vkp = v[k][p];
            let vkq = v[k][q];
            v[k][p] = c * vkp - s * vkq;
            v[k][q] = s * vkp + c * vkq;
        }
    }

    let mut pairs: Vec<(f64, Vec<f64>)> = (0..n)
        .map(|i| {
            let vec_i: Vec<f64> = (0..n).map(|r| v[r][i]).collect();
            (a[i][i], vec_i)
        })
        .collect();
    pairs.sort_by(|x, y| y.0.total_cmp(&x.0));
    let vals = pairs.iter().map(|(w, _)| *w).collect();
    let vecs = pairs.into_iter().map(|(_, u)| u).collect();
    (vals, vecs)
}

fn curve_shape_stats(edges: &[f64], acc: &[f64], x: &[f64]) -> (f64, f64, usize) {
    let at: Vec<f64> = x.iter().map(|&xi| interp_1d(xi, edges, acc)).collect();
    let var_f = variance(&at);
    if var_f < 1e-12 {
        return (1.0, 0.0, 4);
    }
    let (_, r2_lin) = simple_ols(x, &at);
    let steps: Vec<f64> = acc.windows(2).map(|w| w[1] - w[0]).collect();
    let abs_sum: f64 = steps.iter().map(|s| s.abs()).sum();
    let mono = if abs_sum > 1e-12 {
        steps.iter().sum::<f64>() / abs_sum
    } else {
        0.0
    };
    let max_step = steps.iter().map(|s| s.abs()).fold(0.0f64, f64::max);
    let mut abs_steps: Vec<f64> = steps.iter().map(|s| s.abs()).collect();
    abs_steps.sort_by(f64::total_cmp);
    let med_step = if abs_steps.is_empty() {
        0.0
    } else {
        quantile_sorted(&abs_steps, 0.5)
    };
    let sig_signs: Vec<f64> = steps
        .iter()
        .copied()
        .filter(|s| s.abs() > 0.05 * max_step)
        .map(|s| if s >= 0.0 { 1.0 } else { -1.0 })
        .collect();
    let turns = sig_signs.windows(2).filter(|w| w[0] != w[1]).count();
    let jump_ratio = max_step / med_step.max(1e-12);
    let df = if turns >= 2 || jump_ratio > 6.0 { 6 } else { 4 };
    (r2_lin, mono, df)
}

// ============================================================================
// DataFrame sampling and safe KumoFitted helper
// ============================================================================

fn sample_rows(df: &DataFrame, max_rows: usize, seed: u64) -> PyResult<DataFrame> {
    let n = df.height();
    if n <= max_rows {
        return Ok(df.clone());
    }
    let mut indices: Vec<u32> = (0..n as u32).collect();
    let mut rng = ChaCha8Rng::seed_from_u64(seed);
    indices.shuffle(&mut rng);
    indices.truncate(max_rows);
    indices.sort_unstable();
    let idx = IdxCa::new("idx".into(), indices);
    df.take(&idx).map_err(polars_error)
}

fn take_indices(df: &DataFrame, indices: &[u32]) -> PyResult<DataFrame> {
    let idx = IdxCa::new("idx".into(), indices);
    df.take(&idx).map_err(polars_error)
}

fn safe_context_cap(n_features: usize, max_rows: usize) -> usize {
    let cell_limit = MAX_CELLS / n_features.max(1);
    let safe_limit = cell_limit.saturating_sub(64).max(32);
    max_rows.min(MAX_CONTEXT).min(safe_limit)
}

fn fit_kumo_safe(
    engine: Arc<Engine>,
    df: &DataFrame,
    target: &str,
    features: &[String],
    preferred_est: usize,
    max_rows: usize,
    seed: u64,
) -> PyResult<(KumoFitted, usize, usize)> {
    let cap = safe_context_cap(features.len() + 1, max_rows);
    let sub = sample_rows(df, cap, seed)?;
    let n_ctx = sub.height();
    let mut cands = Vec::new();
    for e in [preferred_est, 4, 2, 1] {
        if e <= preferred_est && e >= 1 && !cands.contains(&e) {
            cands.push(e);
        }
    }
    for est in cands {
        match KumoFitted::fit(
            Arc::clone(&engine),
            &sub,
            target,
            features.to_vec(),
            est,
            seed,
        ) {
            Ok(fitted) => return Ok((fitted, est, n_ctx)),
            Err(err) => {
                let msg = err.to_string();
                if msg.contains("context-cache budget")
                    || msg.contains("memory")
                    || msg.contains("at most")
                {
                    continue;
                }
                return Err(err);
            }
        }
    }
    // Last resort: halve context and use 1 estimator
    let smaller = sample_rows(df, (cap / 2).max(64), seed)?;
    let n_small = smaller.height();
    let fitted = KumoFitted::fit(engine, &smaller, target, features.to_vec(), 1, seed)?;
    Ok((fitted, 1, n_small))
}

fn numeric_values(df: &DataFrame, col: &str) -> PyResult<Vec<f64>> {
    let s = df
        .column(col)
        .map_err(polars_error)?
        .cast(&DataType::Float64)
        .map_err(polars_error)?;
    let ca = s.f64().map_err(polars_error)?;
    let valid: Vec<f64> = ca.iter().flatten().filter(|v| v.is_finite()).collect();
    let med = if valid.is_empty() {
        0.0
    } else {
        let mut sorted = valid;
        sorted.sort_by(f64::total_cmp);
        quantile_sorted(&sorted, 0.5)
    };
    Ok(ca
        .iter()
        .map(|opt| opt.filter(|v| v.is_finite()).unwrap_or(med))
        .collect())
}

fn string_values(df: &DataFrame, col: &str) -> PyResult<Vec<String>> {
    let s = df
        .column(col)
        .map_err(polars_error)?
        .cast(&DataType::String)
        .map_err(polars_error)?;
    let ca = s.str().map_err(polars_error)?;
    Ok(ca
        .iter()
        .map(|opt| opt.unwrap_or("__MISSING__").to_string())
        .collect())
}

fn looks_like_integer_id(vals: &[f64], n_unique: usize, n_total: usize) -> bool {
    if n_unique < 15 || n_total == 0 {
        return false;
    }
    let all_int = vals
        .iter()
        .all(|&v| v.is_finite() && (v - v.round()).abs() < 1e-9);
    if !all_int {
        return false;
    }
    let mut uniq: Vec<i64> = vals.iter().map(|&v| v.round() as i64).collect();
    uniq.sort_unstable();
    uniq.dedup();
    if uniq.len() < 15 {
        return false;
    }
    let span = (uniq[uniq.len() - 1] - uniq[0] + 1).max(1) as usize;
    // Sequential 1..K or 0..K-1 integer codes with dense coverage (like subject# 1..42)
    let contiguous = uniq[0] >= 0 && uniq[0] <= 1 && span == uniq.len() && uniq.len() <= 200;
    let almost_unique = n_unique as f64 / n_total as f64 > 0.9;
    contiguous || almost_unique
}

// ============================================================================
// Core 5-layer discovery algorithm
// ============================================================================

pub(crate) fn run_dgp_spec_discovery(
    engine: Arc<Engine>,
    df: &DataFrame,
    target: &str,
    features: Option<Vec<String>>,
    opts: DgpSpecOptions,
) -> PyResult<DgpSpecData> {
    if df.height() < 20 {
        return Err(PyValueError::new_err(
            "discover_dgp_spec requires at least 20 rows",
        ));
    }
    let target_col = df
        .column(target)
        .map_err(|_| PyValueError::new_err(format!("target column {target:?} not found")))?;
    if !target_col.dtype().is_primitive_numeric() {
        return Err(PyValueError::new_err(format!(
            "target column {target:?} must be numeric for regression DGP discovery"
        )));
    }

    // Filter to rows with finite target
    let target_f64 = target_col.cast(&DataType::Float64).map_err(polars_error)?;
    let valid_idx: Vec<u32> = target_f64
        .f64()
        .map_err(polars_error)?
        .iter()
        .enumerate()
        .filter_map(|(i, v)| v.filter(|x| x.is_finite()).map(|_| i as u32))
        .collect();
    if valid_idx.len() < 20 {
        return Err(PyValueError::new_err(
            "discover_dgp_spec requires at least 20 rows with finite target",
        ));
    }
    let clean_df = take_indices(df, &valid_idx)?;
    let n_input = clean_df.height();

    // Resolve feature columns (skip constant columns)
    let raw_feats: Vec<String> = match features {
        Some(fs) => {
            if fs.is_empty() {
                return Err(PyValueError::new_err("features must not be empty"));
            }
            for f in &fs {
                if f == target {
                    return Err(PyValueError::new_err("features must not contain target"));
                }
                clean_df
                    .column(f)
                    .map_err(|_| PyValueError::new_err(format!("feature {f:?} not found")))?;
            }
            fs
        }
        None => clean_df
            .get_column_names()
            .into_iter()
            .filter(|&c| c.as_str() != target)
            .map(|c| c.to_string())
            .collect(),
    };

    let mut all_feats = Vec::new();
    for f in raw_feats {
        let col = clean_df.column(&f).map_err(polars_error)?;
        if col.n_unique().unwrap_or(0) >= 2 {
            all_feats.push(f);
        }
    }
    if all_feats.is_empty() {
        return Err(PyValueError::new_err(
            "no non-constant features available for DGP discovery",
        ));
    }

    let mut timings = BTreeMap::new();
    let median_level = level_index(0.5)?;
    let oof_levels: Vec<usize> = OOF_QUANTILES
        .iter()
        .map(|&q| level_index(q))
        .collect::<PyResult<_>>()?;

    // =========================================================================
    // Layer 1: Shadow-Null OAT/ICE Feature Screening
    // =========================================================================
    let t0 = Instant::now();
    let screen_cap = safe_context_cap(all_feats.len() + 4, opts.max_rows);
    let screen_df = sample_rows(&clean_df, screen_cap, opts.seed)?;
    let mut rng = ChaCha8Rng::seed_from_u64(opts.seed.wrapping_add(101));
    let mut aug_df = screen_df.clone();
    let mut shadow_names = Vec::with_capacity(3);
    for k in 0..3 {
        let src_name = &all_feats[k % all_feats.len()];
        let mut perm: Vec<u32> = (0..screen_df.height() as u32).collect();
        perm.shuffle(&mut rng);
        let idx = IdxCa::new("perm".into(), perm);
        let sh_name = format!("__kumo_shadow_{k}");
        let sh_col = screen_df
            .column(src_name)
            .map_err(polars_error)?
            .take(&idx)
            .map_err(polars_error)?
            .with_name(sh_name.clone().into());
        aug_df.hstack_mut(&[sh_col]).map_err(polars_error)?;
        shadow_names.push(sh_name);
    }
    let mut aug_feats = all_feats.clone();
    aug_feats.extend(shadow_names.iter().cloned());

    let pref_screen = if all_feats.len() <= 25 {
        opts.num_estimators.min(4)
    } else {
        opts.num_estimators.min(2)
    };
    let (fitted_sc, est_screen, _) = fit_kumo_safe(
        Arc::clone(&engine),
        &aug_df,
        target,
        &aug_feats,
        pref_screen,
        screen_cap,
        opts.seed,
    )?;
    let base_sc = sample_rows(&aug_df, 48.min(aug_df.height()), opts.seed.wrapping_add(1))?;
    let sens_sc = inspect_fitted_frame(&fitted_sc, &base_sc, Some(&aug_df), 7, DEFAULT_OAT_PROBS)?;
    drop(fitted_sc);

    let sh_set: HashSet<&str> = shadow_names.iter().map(String::as_str).collect();
    let sh_mean_max = sens_sc
        .summary
        .iter()
        .filter(|r| sh_set.contains(r.feature.as_str()))
        .map(|r| r.oat_mean_rms)
        .fold(0.0f64, f64::max);
    let sh_ice_max = sens_sc
        .summary
        .iter()
        .filter(|r| sh_set.contains(r.feature.as_str()))
        .map(|r| r.ice_interaction)
        .fold(0.0f64, f64::max);

    let mean_thresh = (sh_mean_max * opts.shadow_factor).max(opts.min_sensitivity);
    let ice_thresh = (sh_ice_max * opts.shadow_factor).max(opts.min_sensitivity);

    let mut kept: Vec<(String, f64)> = sens_sc
        .summary
        .iter()
        .filter(|r| !sh_set.contains(r.feature.as_str()))
        .filter(|r| r.oat_mean_rms > mean_thresh || r.ice_interaction > ice_thresh)
        .map(|r| (r.feature.clone(), r.oat_mean_rms.max(r.ice_interaction)))
        .collect();
    kept.sort_by(|a, b| b.1.total_cmp(&a.1));
    kept.truncate(opts.max_features.max(1));

    let mut fallback_triggered = false;
    let selected_features: Vec<String> = if kept.is_empty() {
        fallback_triggered = true;
        let mut all_ranked: Vec<(String, f64)> = sens_sc
            .summary
            .iter()
            .filter(|r| !sh_set.contains(r.feature.as_str()))
            .map(|r| (r.feature.clone(), r.oat_sensitivity))
            .collect();
        all_ranked.sort_by(|a, b| b.1.total_cmp(&a.1));
        all_ranked
            .into_iter()
            .take(all_feats.len().min(5))
            .map(|(f, _)| f)
            .collect()
    } else {
        kept.into_iter().map(|(f, _)| f).collect()
    };

    // Pairs in the data, over all columns: a column that matters only together
    // with another shows no main effect and may have been left out above.
    let check_df = sample_rows(&clean_df, 20_000, opts.seed.wrapping_add(31))?;
    let check_y = numeric_values(&check_df, target)?;
    let check_labels = label_columns(&check_df, &all_feats)?;
    let mut check_columns = Vec::with_capacity(all_feats.len());
    for (f, &label) in all_feats.iter().zip(&check_labels) {
        check_columns.push(if label {
            Values::Label(string_values(&check_df, f)?)
        } else {
            Values::Number(numeric_values(&check_df, f)?)
        });
    }
    let mut check_order: Vec<usize> = (0..check_y.len()).collect();
    check_order.shuffle(&mut ChaCha8Rng::seed_from_u64(opts.seed.wrapping_add(32)));
    let max_pairs = if opts.include_interactions {
        opts.max_interactions
    } else {
        0
    };
    let in_data = check_pairs(&check_y, &check_columns, &[], &check_order, max_pairs);
    let mut selected_features = selected_features;
    for pair in &in_data.found {
        for j in [pair.left, pair.right] {
            if !selected_features.contains(&all_feats[j]) {
                selected_features.push(all_feats[j].clone());
            }
        }
    }

    let sel_set: HashSet<&str> = selected_features.iter().map(String::as_str).collect();
    let dropped_features: Vec<String> = all_feats
        .iter()
        .filter(|f| !sel_set.contains(f.as_str()))
        .cloned()
        .collect();
    timings.insert("layer1_screen".to_string(), t0.elapsed().as_secs_f64());

    // =========================================================================
    // Layer 2: 2-Fold OOF Conditional Distribution Probe
    // =========================================================================
    let t0 = Instant::now();
    let n_oof = n_input.min(800);
    let oof_df = sample_rows(&clean_df, n_oof, opts.seed.wrapping_add(10))?;
    let mut perm: Vec<u32> = (0..oof_df.height() as u32).collect();
    let mut rng_oof = ChaCha8Rng::seed_from_u64(opts.seed.wrapping_add(11));
    perm.shuffle(&mut rng_oof);
    let half = perm.len() / 2;

    let mut oof_mu = vec![0.0f64; oof_df.height()];
    let mut oof_q = vec![vec![0.0f64; OOF_QUANTILES.len()]; oof_df.height()];
    let oof_labels = label_columns(&oof_df, &selected_features)?;

    for fold in 0..2 {
        let (val_i, trn_i) = if fold == 0 {
            (&perm[..half], &perm[half..])
        } else {
            (&perm[half..], &perm[..half])
        };
        let ctx_f = take_indices(&oof_df, trn_i)?;
        let qry_f = take_indices(&oof_df, val_i)?;
        let (fitted_f, _, _) = fit_kumo_safe(
            Arc::clone(&engine),
            &ctx_f,
            target,
            &selected_features,
            opts.num_estimators.min(2),
            ctx_f.height(),
            opts.seed.wrapping_add(fold as u64 + 12),
        )?;
        let q_rows = cells(&qry_f, &selected_features, &oof_labels)?;
        let mut pred_cols = fitted_f.query(q_rows, &oof_levels)?;
        drop(fitted_f);
        let means = pred_cols.remove(0);
        for (local_i, &orig_idx) in val_i.iter().enumerate() {
            let oi = orig_idx as usize;
            oof_mu[oi] = means[local_i];
            let mut qs: Vec<f64> = pred_cols.iter().map(|c| c[local_i]).collect();
            qs.sort_by(f64::total_cmp);
            oof_q[oi] = qs;
        }
    }

    let oof_sd: Vec<f64> = oof_q
        .iter()
        .map(|q| ((q[5] - q[1]) * 0.5).max(1e-9))
        .collect();
    let mut tail_ratios: Vec<f64> = oof_q
        .iter()
        .map(|q| (q[6] - q[0]).max(1e-9) / (q[4] - q[2]).max(1e-9))
        .collect();
    tail_ratios.sort_by(f64::total_cmp);
    let tail_ratio = quantile_sorted(&tail_ratios, 0.5);
    let log_sds: Vec<f64> = oof_sd.iter().map(|&s| s.ln()).collect();
    let scale_cv = std_dev(&log_sds);
    let heteroscedastic = scale_cv > 0.35;

    let y_all = numeric_values(&clean_df, target)?;
    let y_min = y_all.iter().copied().fold(f64::INFINITY, f64::min);
    let y_max = y_all.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let y_skew = skewness(&y_all);

    let mut mean_var_slope = 0.0;
    let mut mean_var_r2 = 0.0;
    let mut target_transform = "identity".to_string();
    if y_min > 0.0 && (y_max / y_min) > 5.0 && y_skew > 1.0 {
        let mut lm = Vec::new();
        let mut ls = Vec::new();
        for (&m, &s) in oof_mu.iter().zip(&oof_sd) {
            if m > 0.0 && s > 0.0 && m.is_finite() && s.is_finite() {
                lm.push(m.ln());
                ls.push(s.ln());
            }
        }
        if lm.len() >= 30 {
            let (sl, r2) = simple_ols(&lm, &ls);
            mean_var_slope = sl;
            mean_var_r2 = r2;
            if (0.65..=1.55).contains(&sl) && r2 >= 0.35 {
                target_transform = "log".to_string();
            }
        }
    }
    let recommended_family = if target_transform == "log" {
        "Lognormal".to_string()
    } else if tail_ratio >= 3.3 {
        "Huber".to_string()
    } else {
        "Gaussian".to_string()
    };

    let distribution = DgpDistributionSpec {
        target_transform,
        mean_var_slope,
        mean_var_r2,
        tail_ratio,
        scale_cv,
        heteroscedastic,
        recommended_family,
    };
    timings.insert("layer2_dist".to_string(), t0.elapsed().as_secs_f64());

    // =========================================================================
    // Layer 3: Single Cached KumoFitted -> Sensitivity + 1D On-Manifold ALE
    // =========================================================================
    let t0 = Instant::now();
    let (fitted_main, est_main, n_ctx_main) = fit_kumo_safe(
        Arc::clone(&engine),
        &clean_df,
        target,
        &selected_features,
        opts.num_estimators,
        opts.max_rows,
        opts.seed.wrapping_add(20),
    )?;
    let sel_labels = fitted_main.label_flags().to_vec();

    let base_sens = sample_rows(&clean_df, 48.min(n_input), opts.seed.wrapping_add(21))?;
    let sens_main = inspect_fitted_frame(
        &fitted_main,
        &base_sens,
        Some(&clean_df),
        9,
        DEFAULT_OAT_PROBS,
    )?;
    let sens_map: HashMap<&str, _> = sens_main
        .summary
        .iter()
        .map(|r| (r.feature.as_str(), r))
        .collect();

    let base_ale = sample_rows(&clean_df, 260.min(n_input), opts.seed.wrapping_add(22))?;
    let base_ale_cells = cells(&base_ale, &selected_features, &sel_labels)?;
    let n_ale = base_ale_cells.len();

    let f_kumo_base = fitted_main
        .query(base_ale_cells.clone(), &[median_level])?
        .remove(0);

    let mut feature_specs = Vec::with_capacity(selected_features.len());
    let mut ale1_at: HashMap<String, Vec<f64>> = HashMap::new();

    for (f_idx, feat) in selected_features.iter().enumerate() {
        let is_cat = sel_labels[f_idx];
        let sf = sens_map.get(feat.as_str());
        let imp = sf.map_or(0.0, |r| r.oat_sensitivity);
        let oat_m = sf.map_or(0.0, |r| r.oat_mean_rms);
        let oat_q = sf.map_or(0.0, |r| r.oat_quantile_rms);
        let ice_i = sf.map_or(0.0, |r| r.ice_interaction);
        let ard_w = (oat_m * oat_m + ice_i * ice_i).sqrt().max(0.03);
        let shape_str = sf.map_or_else(|| "flat".to_string(), |r| r.shape.clone());
        let n_uniq = clean_df
            .column(feat)
            .map_err(polars_error)?
            .n_unique()
            .unwrap_or(0);

        if !is_cat {
            let x_all = numeric_values(&clean_df, feat)?;
            let x_base = numeric_values(&base_ale, feat)?;
            let edges = quantile_edges(&x_base, opts.ale_bins);
            let bins_idx: Vec<usize> = x_base.iter().map(|&v| bin_of(v, &edges)).collect();

            // Batched hi & lo queries on cached KumoFitted
            let mut q_rows = Vec::with_capacity(2 * n_ale);
            for (r, &b) in bins_idx.iter().enumerate() {
                let mut row = base_ale_cells[r].clone();
                row[f_idx] = Cell::Number(edges[b]);
                q_rows.push(row);
            }
            for (r, &b) in bins_idx.iter().enumerate() {
                let mut row = base_ale_cells[r].clone();
                row[f_idx] = Cell::Number(edges[b - 1]);
                q_rows.push(row);
            }
            let pred = fitted_main.query(q_rows, &[median_level])?.remove(0);

            let k_bins = edges.len().saturating_sub(1);
            let mut bin_sum = vec![0.0f64; k_bins];
            let mut bin_cnt = vec![0usize; k_bins];
            for (r, &b) in bins_idx.iter().enumerate() {
                bin_sum[b - 1] += pred[r] - pred[n_ale + r];
                bin_cnt[b - 1] += 1;
            }
            let mut acc = Vec::with_capacity(edges.len());
            acc.push(0.0);
            let mut running = 0.0;
            for k in 0..k_bins {
                if bin_cnt[k] > 0 {
                    running += bin_sum[k] / bin_cnt[k] as f64;
                }
                acc.push(running);
            }
            let mut at: Vec<f64> = x_base.iter().map(|&v| interp_1d(v, &edges, &acc)).collect();
            let shift = at.iter().sum::<f64>() / n_ale.max(1) as f64;
            for v in &mut acc {
                *v -= shift;
            }
            for v in &mut at {
                *v -= shift;
            }

            let (r2_raw, mono, df_j) = curve_shape_stats(&edges, &acc, &x_base);

            // Check log(x) linearization on strictly positive skewed numeric columns
            let x_min = x_all.iter().copied().fold(f64::INFINITY, f64::min);
            let x_max = x_all.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            let x_skew = skewness(&x_all);
            let mut transform = "identity".to_string();
            let mut r2_best = r2_raw;
            if x_min > 0.0 && (x_max / x_min) > 10.0 && x_skew > 1.5 && n_uniq > 10 {
                let le: Vec<f64> = edges.iter().map(|&e| e.max(1e-9).ln()).collect();
                let lx: Vec<f64> = x_base.iter().map(|&v| v.max(1e-9).ln()).collect();
                let (r2_log, _, _) = curve_shape_stats(&le, &acc, &lx);
                if r2_log >= r2_raw + 0.05 {
                    transform = "log".to_string();
                    r2_best = r2_log;
                }
            }

            // Check quantile-knot safety (avoid tie collapse)
            let can_qk = if n_uniq >= 12 {
                let mut sorted = x_all.clone();
                sorted.sort_by(f64::total_cmp);
                let mut qs: Vec<f64> = (0..8)
                    .map(|k| quantile_sorted(&sorted, 0.05 + 0.90 * k as f64 / 7.0))
                    .collect();
                qs.dedup_by(|a, b| (*a - *b).abs() <= 1e-12);
                qs.len() >= 5
            } else {
                false
            };

            let (learner, final_df) = if n_uniq <= 5 || r2_best >= 0.985 {
                ("bols".to_string(), 1)
            } else if mono.abs() >= 0.96 && n_uniq >= 8 && can_qk {
                (
                    if mono > 0.0 {
                        "bmono_inc".to_string()
                    } else {
                        "bmono_dec".to_string()
                    },
                    df_j,
                )
            } else {
                ("bbs".to_string(), df_j)
            };

            ale1_at.insert(feat.clone(), at);
            feature_specs.push(DgpFeatureSpec {
                feature: feat.clone(),
                kind: "numeric".to_string(),
                n_unique: n_uniq,
                importance: imp,
                oat_mean_rms: oat_m,
                oat_quantile_rms: oat_q,
                ice_interaction: ice_i,
                ard_weight: ard_w,
                monotonicity: Some(mono),
                r2_linear: r2_best,
                shape: shape_str,
                transform,
                learner,
                df: final_df,
                can_quantile_knots: can_qk,
            });
        } else {
            // Categorical main effect (group-centered Kumo predictions)
            let cats = string_values(&base_ale, feat)?;
            let mut sums: HashMap<String, (f64, usize)> = HashMap::new();
            for (c, &fk) in cats.iter().zip(&f_kumo_base) {
                let e = sums.entry(c.clone()).or_insert((0.0, 0));
                e.0 += fk;
                e.1 += 1;
            }
            let mut at: Vec<f64> = cats
                .iter()
                .map(|c| {
                    let (s, cnt) = sums[c];
                    s / cnt.max(1) as f64
                })
                .collect();
            let shift = at.iter().sum::<f64>() / n_ale.max(1) as f64;
            for v in &mut at {
                *v -= shift;
            }
            ale1_at.insert(feat.clone(), at);
            let learner = if n_uniq > 12 {
                "brandom".to_string()
            } else {
                "bols".to_string()
            };
            feature_specs.push(DgpFeatureSpec {
                feature: feat.clone(),
                kind: "categorical".to_string(),
                n_unique: n_uniq,
                importance: imp,
                oat_mean_rms: oat_m,
                oat_quantile_rms: oat_q,
                ice_interaction: ice_i,
                ard_weight: ard_w,
                monotonicity: None,
                r2_linear: 0.0,
                shape: shape_str,
                transform: "identity".to_string(),
                learner,
                df: n_uniq.min(6).max(1),
                can_quantile_knots: false,
            });
        }
    }

    let add_cols: Vec<Vec<f64>> = selected_features
        .iter()
        .filter_map(|f| ale1_at.get(f).cloned())
        .collect();
    let r2_additive = multi_ols_r2(&add_cols, &f_kumo_base);
    timings.insert("layer3_main".to_string(), t0.elapsed().as_secs_f64());

    // =========================================================================
    // Layer 4: Targeted Pairwise fANOVA (2nd-order ALE & num×cat contrasts)
    // =========================================================================
    let t0 = Instant::now();
    let mut inter_ranked: Vec<usize> = (0..feature_specs.len()).collect();
    inter_ranked.sort_by(|&a, &b| {
        feature_specs[b]
            .ice_interaction
            .total_cmp(&feature_specs[a].ice_interaction)
    });
    let mut top_inter_idx: Vec<usize> = inter_ranked
        .iter()
        .copied()
        .take(8)
        .filter(|&i| feature_specs[i].ice_interaction >= 0.025)
        .collect();
    if top_inter_idx.len() < 2 {
        top_inter_idx = inter_ranked
            .iter()
            .copied()
            .take(5)
            .filter(|&i| feature_specs[i].ice_interaction >= 0.015)
            .collect();
    }

    let mut raw_inters: Vec<(DgpInteractionSpec, Vec<f64>)> = Vec::new();
    let var_f_base = variance(&f_kumo_base).max(1e-12);

    if opts.include_interactions && top_inter_idx.len() >= 2 {
        // Reuse the first min(180, n_ale) rows of base_ale so all main + pair vectors align!
        let n2 = n_ale.min(180);
        let base2_cells = &base_ale_cells[..n2];
        let var_f2 = variance(&f_kumo_base[..n2]).max(1e-12);

        for a_i in 0..top_inter_idx.len() {
            for b_i in (a_i + 1)..top_inter_idx.len() {
                let i1 = top_inter_idx[a_i];
                let i2 = top_inter_idx[b_i];
                let f1 = &feature_specs[i1];
                let f2 = &feature_specs[i2];

                if f1.kind == "numeric" && f2.kind == "numeric" {
                    let x1 = &numeric_values(&base_ale, &f1.feature)?[..n2];
                    let x2 = &numeric_values(&base_ale, &f2.feature)?[..n2];
                    let e1 = quantile_edges(x1, opts.ale2_bins);
                    let e2 = quantile_edges(x2, opts.ale2_bins);
                    if e1.len() < 3 || e2.len() < 3 {
                        continue;
                    }
                    let b1: Vec<usize> = x1.iter().map(|&v| bin_of(v, &e1)).collect();
                    let b2: Vec<usize> = x2.iter().map(|&v| bin_of(v, &e2)).collect();

                    let mut q_rows = Vec::with_capacity(4 * n2);
                    for corner in 0..4 {
                        for r in 0..n2 {
                            let mut row = base2_cells[r].clone();
                            row[i1] = Cell::Number(if corner == 0 || corner == 1 {
                                e1[b1[r]]
                            } else {
                                e1[b1[r] - 1]
                            });
                            row[i2] = Cell::Number(if corner == 0 || corner == 2 {
                                e2[b2[r]]
                            } else {
                                e2[b2[r] - 1]
                            });
                            q_rows.push(row);
                        }
                    }
                    let pred = fitted_main.query(q_rows, &[median_level])?.remove(0);

                    let k1 = e1.len() - 1;
                    let k2 = e2.len() - 1;
                    let mut c_sum = vec![vec![0.0f64; k2]; k1];
                    let mut c_cnt = vec![vec![0.0f64; k2]; k1];
                    for r in 0..n2 {
                        let d12 = pred[r] - pred[n2 + r] - pred[2 * n2 + r] + pred[3 * n2 + r];
                        c_sum[b1[r] - 1][b2[r] - 1] += d12;
                        c_cnt[b1[r] - 1][b2[r] - 1] += 1.0;
                    }
                    let mut z = vec![vec![0.0f64; k2 + 1]; k1 + 1];
                    for ii in 0..k1 {
                        let mut row_acc = 0.0;
                        for jj in 0..k2 {
                            let cm = if c_cnt[ii][jj] > 0.0 {
                                c_sum[ii][jj] / c_cnt[ii][jj]
                            } else {
                                0.0
                            };
                            row_acc += cm;
                            z[ii + 1][jj + 1] = z[ii][jj + 1] + row_acc;
                        }
                    }
                    // Center row and column weighted means so z is pure 2-way interaction
                    let mut w_grid = vec![vec![0.0f64; k2 + 1]; k1 + 1];
                    for ii in 0..k1 {
                        for jj in 0..k2 {
                            let w = 0.25 * c_cnt[ii][jj];
                            w_grid[ii][jj] += w;
                            w_grid[ii + 1][jj] += w;
                            w_grid[ii][jj + 1] += w;
                            w_grid[ii + 1][jj + 1] += w;
                        }
                    }
                    for _ in 0..2 {
                        for ii in 0..=k1 {
                            let rw: f64 = w_grid[ii].iter().sum();
                            if rw > 0.0 {
                                let rm: f64 =
                                    (0..=k2).map(|jj| z[ii][jj] * w_grid[ii][jj]).sum::<f64>() / rw;
                                for jj in 0..=k2 {
                                    z[ii][jj] -= rm;
                                }
                            }
                        }
                        for jj in 0..=k2 {
                            let cw: f64 = (0..=k1).map(|ii| w_grid[ii][jj]).sum();
                            if cw > 0.0 {
                                let cm: f64 =
                                    (0..=k1).map(|ii| z[ii][jj] * w_grid[ii][jj]).sum::<f64>() / cw;
                                for ii in 0..=k1 {
                                    z[ii][jj] -= cm;
                                }
                            }
                        }
                    }
                    let mut vals: Vec<f64> = (0..n2)
                        .map(|r| bilinear_interp(x1[r], x2[r], &e1, &e2, &z))
                        .collect();
                    let vm = vals.iter().sum::<f64>() / n2.max(1) as f64;
                    for v in &mut vals {
                        *v -= vm;
                    }
                    let share = variance(&vals) / var_f2;
                    if share >= opts.min_interaction_share {
                        let term_type = if f1.n_unique > 5 && f2.n_unique > 5 {
                            "tensor_spline"
                        } else {
                            "linear_interaction"
                        };
                        raw_inters.push((
                            DgpInteractionSpec {
                                var1: f1.feature.clone(),
                                var2: f2.feature.clone(),
                                kind: "num_num".to_string(),
                                variance_share: share,
                                term_type: term_type.to_string(),
                                source: "kumo".to_string(),
                            },
                            vals,
                        ));
                    }
                } else if f1.kind != f2.kind {
                    let (in_idx, ic_idx) = if f1.kind == "numeric" {
                        (i1, i2)
                    } else {
                        (i2, i1)
                    };
                    let fn_spec = &feature_specs[in_idx];
                    let fc_spec = &feature_specs[ic_idx];
                    let x = &numeric_values(&base_ale, &fn_spec.feature)?[..n2];
                    let cats = &string_values(&base_ale, &fc_spec.feature)?[..n2];

                    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
                    for c in cats {
                        *counts.entry(c.as_str()).or_insert(0) += 1;
                    }
                    let mut levels: Vec<(&str, usize)> =
                        counts.into_iter().filter(|&(_, cnt)| cnt >= 8).collect();
                    levels.sort_by(|a, b| b.1.cmp(&a.1));
                    levels.truncate(8);
                    if levels.len() < 2 {
                        continue;
                    }

                    let e = quantile_edges(x, opts.ale2_bins + 1);
                    let b: Vec<usize> = x.iter().map(|&v| bin_of(v, &e)).collect();
                    let mut q_rows = Vec::with_capacity(2 * n2);
                    for r in 0..n2 {
                        let mut row = base2_cells[r].clone();
                        row[in_idx] = Cell::Number(e[b[r]]);
                        q_rows.push(row);
                    }
                    for r in 0..n2 {
                        let mut row = base2_cells[r].clone();
                        row[in_idx] = Cell::Number(e[b[r] - 1]);
                        q_rows.push(row);
                    }
                    let pred = fitted_main.query(q_rows, &[median_level])?.remove(0);
                    let diffs: Vec<f64> = (0..n2).map(|r| pred[r] - pred[n2 + r]).collect();

                    let kb = e.len() - 1;
                    let mut g_means = vec![0.0f64; kb];
                    for k in 0..kb {
                        let mut s = 0.0;
                        let mut c = 0usize;
                        for r in 0..n2 {
                            if b[r] == k + 1 {
                                s += diffs[r];
                                c += 1;
                            }
                        }
                        if c > 0 {
                            g_means[k] = s / c as f64;
                        }
                    }

                    let mut vals = vec![0.0f64; n2];
                    for (lv, _) in levels {
                        let mut lv_acc = Vec::with_capacity(e.len());
                        lv_acc.push(0.0);
                        let mut run = 0.0;
                        for k in 0..kb {
                            let mut s = 0.0;
                            let mut c = 0usize;
                            for r in 0..n2 {
                                if cats[r] == lv && b[r] == k + 1 {
                                    s += diffs[r];
                                    c += 1;
                                }
                            }
                            let lm = if c > 0 { s / c as f64 } else { g_means[k] };
                            run += lm - g_means[k];
                            lv_acc.push(run);
                        }
                        let mask_idx: Vec<usize> = (0..n2).filter(|&r| cats[r] == lv).collect();
                        let at_lv: Vec<f64> = mask_idx
                            .iter()
                            .map(|&r| interp_1d(x[r], &e, &lv_acc))
                            .collect();
                        let m_lv = at_lv.iter().sum::<f64>() / at_lv.len().max(1) as f64;
                        for (&r, &v) in mask_idx.iter().zip(&at_lv) {
                            vals[r] = v - m_lv;
                        }
                    }
                    let share = variance(&vals) / var_f2;
                    if share >= opts.min_interaction_share {
                        raw_inters.push((
                            DgpInteractionSpec {
                                var1: fn_spec.feature.clone(),
                                var2: fc_spec.feature.clone(),
                                kind: "num_cat".to_string(),
                                variance_share: share,
                                term_type: "varying_coeff".to_string(),
                                source: "kumo".to_string(),
                            },
                            vals,
                        ));
                    }
                }
            }
        }
    }

    raw_inters.sort_by(|a, b| b.0.variance_share.total_cmp(&a.0.variance_share));
    let cap_inter = if n_input < 800 {
        opts.max_interactions.min(5)
    } else {
        opts.max_interactions
    };
    raw_inters.truncate(cap_inter);

    let r2_ga2m = if raw_inters.is_empty() {
        r2_additive
    } else {
        let n2 = n_ale.min(180);
        let mut cols: Vec<Vec<f64>> = selected_features
            .iter()
            .filter_map(|f| ale1_at.get(f).map(|v| v[..n2].to_vec()))
            .collect();
        for (_, iv) in &raw_inters {
            cols.push(iv.clone());
        }
        multi_ols_r2(&cols, &f_kumo_base[..n2]).max(r2_additive)
    };
    let mut interactions: Vec<DgpInteractionSpec> =
        raw_inters.into_iter().map(|(spec, _)| spec).collect();
    let place = |name: &str| all_feats.iter().position(|f| f == name);
    for pair in &in_data.found {
        let (a, b) = (&all_feats[pair.left], &all_feats[pair.right]);
        if interactions
            .iter()
            .any(|i| (&i.var1 == a && &i.var2 == b) || (&i.var1 == b && &i.var2 == a))
        {
            continue;
        }
        let (label_a, label_b) = (check_labels[pair.left], check_labels[pair.right]);
        let levels = |name: &str| {
            feature_specs
                .iter()
                .find(|f| f.feature == name)
                .map_or(0, |f| f.n_unique)
        };
        let (var1, var2, kind, term_type) = match (label_a, label_b) {
            (true, true) => (a, b, "cat_cat", "level_table"),
            (true, false) => (b, a, "num_cat", "varying_coeff"),
            (false, true) => (a, b, "num_cat", "varying_coeff"),
            (false, false) if levels(a) > 5 && levels(b) > 5 => (a, b, "num_num", "tensor_spline"),
            (false, false) => (a, b, "num_num", "linear_interaction"),
        };
        interactions.push(DgpInteractionSpec {
            var1: var1.clone(),
            var2: var2.clone(),
            kind: kind.to_string(),
            variance_share: pair.share,
            term_type: term_type.to_string(),
            source: "data".to_string(),
        });
    }
    let known: Vec<(usize, usize)> = interactions
        .iter()
        .filter_map(|i| Some((place(&i.var1)?, place(&i.var2)?)))
        .collect();
    let after = check_pairs(&check_y, &check_columns, &known, &check_order, 5);
    let unexplained_pairs: Vec<String> = after
        .found
        .iter()
        .map(|p| format!("{} × {}", all_feats[p.left], all_feats[p.right]))
        .collect();
    timings.insert("layer4_inter".to_string(), t0.elapsed().as_secs_f64());

    // =========================================================================
    // Layer 5: Sparse Active-Subspace Derived Indices (when R²_GA2M < 0.96)
    // =========================================================================
    let t0 = Instant::now();
    let mut indices: Vec<DgpIndexSpec> = Vec::new();
    let num_candidates: Vec<(usize, &DgpFeatureSpec)> = feature_specs
        .iter()
        .enumerate()
        .filter(|(_, fs)| fs.kind == "numeric" && fs.n_unique >= 8)
        .filter(|(_, fs)| {
            numeric_values(&clean_df, &fs.feature)
                .map(|v| !looks_like_integer_id(&v, fs.n_unique, n_input))
                .unwrap_or(false)
        })
        .take(12)
        .collect();

    if opts.include_indices
        && opts.max_indices > 0
        && r2_ga2m < 0.96
        && num_candidates.len() >= 2
        && var_f_base > 1e-12
    {
        let ng = n_ale.min(160);
        let base_g_cells = &base_ale_cells[..ng];
        let d = num_candidates.len();
        let mut grad = vec![vec![0.0f64; d]; ng];
        let mut meta_scales: Vec<(String, String, f64, f64)> = Vec::with_capacity(d);
        let h = 0.08;

        for (k, &(f_idx, fs)) in num_candidates.iter().enumerate() {
            let x_all = numeric_values(&clean_df, &fs.feature)?;
            let x_g = &numeric_values(&base_ale, &fs.feature)?[..ng];
            let x_min = x_all.iter().copied().fold(f64::INFINITY, f64::min);
            let x_max = x_all.iter().copied().fold(f64::NEG_INFINITY, f64::max);

            let (mode, center, scale, ups, dns) = if x_min > 0.0 && (x_max / x_min) > 5.0 {
                let lx: Vec<f64> = x_all.iter().map(|&v| v.max(1e-9).ln()).collect();
                let cm = lx.iter().sum::<f64>() / lx.len().max(1) as f64;
                let cs = std_dev(&lx).max(1e-9);
                let u: Vec<f64> = x_g.iter().map(|&v| v * (h * cs).exp()).collect();
                let dn: Vec<f64> = x_g.iter().map(|&v| v * (-h * cs).exp()).collect();
                ("log".to_string(), cm, cs, u, dn)
            } else {
                let cm = x_all.iter().sum::<f64>() / x_all.len().max(1) as f64;
                let cs = std_dev(&x_all).max(1e-9);
                let u: Vec<f64> = x_g.iter().map(|&v| v + h * cs).collect();
                let dn: Vec<f64> = x_g.iter().map(|&v| v - h * cs).collect();
                ("sd".to_string(), cm, cs, u, dn)
            };
            meta_scales.push((fs.feature.clone(), mode, center, scale));

            let mut q_rows = Vec::with_capacity(2 * ng);
            for r in 0..ng {
                let mut row = base_g_cells[r].clone();
                row[f_idx] = Cell::Number(ups[r]);
                q_rows.push(row);
            }
            for r in 0..ng {
                let mut row = base_g_cells[r].clone();
                row[f_idx] = Cell::Number(dns[r]);
                q_rows.push(row);
            }
            let pg = fitted_main.query(q_rows, &[median_level])?.remove(0);
            for r in 0..ng {
                grad[r][k] = (pg[r] - pg[ng + r]) / (2.0 * h);
            }
        }

        // C = (1 / ng) * G^T G
        let mut c_mat = vec![vec![0.0f64; d]; d];
        for r in 0..ng {
            for i in 0..d {
                for j in i..d {
                    c_mat[i][j] += grad[r][i] * grad[r][j];
                }
            }
        }
        let inv_ng = 1.0 / ng.max(1) as f64;
        for i in 0..d {
            for j in i..d {
                c_mat[i][j] *= inv_ng;
                c_mat[j][i] = c_mat[i][j];
            }
        }

        let (eigs, vecs) = jacobi_symmetric_eigen(&c_mat);
        let eig_tot: f64 = eigs.iter().map(|&w| w.max(0.0)).sum::<f64>() + 1e-12;

        for m_idx in 0..opts.max_indices.min(d) {
            let share = eigs[m_idx].max(0.0) / eig_tot;
            if share < 0.08 {
                continue;
            }
            let mut vec = vecs[m_idx].clone();
            let max_i = (0..d)
                .max_by(|&a, &b| vec[a].abs().total_cmp(&vec[b].abs()))
                .unwrap_or(0);
            if vec[max_i] < 0.0 {
                for v in &mut vec {
                    *v = -*v;
                }
            }
            let max_abs = vec[max_i].abs();
            let thresh = 0.18 * max_abs;
            for v in &mut vec {
                if v.abs() < thresh {
                    *v = 0.0;
                }
            }
            let nz: Vec<usize> = (0..d).filter(|&i| vec[i] != 0.0).collect();
            if nz.len() < 2 {
                continue;
            }
            let norm = nz
                .iter()
                .map(|&i| vec[i] * vec[i])
                .sum::<f64>()
                .sqrt()
                .max(1e-12);
            let mut comps = Vec::with_capacity(nz.len());
            let mut parts = Vec::with_capacity(nz.len());
            for &ii in &nz {
                let w = ((vec[ii] / norm) * 1000.0).round() / 1000.0;
                let (ref fname, ref mode, center, scale) = meta_scales[ii];
                let term = if mode == "log" {
                    format!("{:+.3}*log({})", w, fname)
                } else {
                    format!("{:+.3}*{}", w, fname)
                };
                parts.push(term);
                comps.push(IndexComponent {
                    feature: fname.clone(),
                    weight: w,
                    scale_mode: mode.clone(),
                    center,
                    scale,
                });
            }
            indices.push(DgpIndexSpec {
                name: format!("as_z{}", indices.len() + 1),
                eig_share: share,
                expression: parts.join(" "),
                components: comps,
            });
        }
    }
    drop(fitted_main);
    timings.insert("layer5_indices".to_string(), t0.elapsed().as_secs_f64());

    let higher_order_features: Vec<String> = top_inter_idx
        .iter()
        .take(6)
        .map(|&i| feature_specs[i].feature.clone())
        .collect();
    let fidelity = DgpFidelitySpec {
        r2_additive,
        r2_ga2m,
        r2_data: after.r2,
        glass_box_sufficient: r2_ga2m >= 0.95 && unexplained_pairs.is_empty(),
        unexplained_pairs,
        residual_share: (1.0 - r2_ga2m).max(0.0),
        higher_order_features,
    };

    let coverage = DgpCoverage {
        n_rows_input: n_input,
        n_rows_context: n_ctx_main,
        p_input: all_feats.len(),
        p_selected: selected_features.len(),
        p_dropped: dropped_features.len(),
        estimators_screening: est_screen,
        estimators_main: est_main,
        shadow_mean_floor: sh_mean_max,
        shadow_ice_floor: sh_ice_max,
        fallback_triggered,
        timings_seconds: timings,
    };

    Ok(DgpSpecData {
        target: target.to_string(),
        all_features: all_feats,
        selected_features,
        dropped_features,
        distribution,
        features: feature_specs,
        interactions,
        indices,
        fidelity,
        coverage,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jacobi_recovers_exact_eigenpairs() {
        // Symmetric 3x3 with exact eigenvalues 4 + sqrt(2), 4 - sqrt(2), 2.0
        let m = vec![
            vec![4.0, 1.0, 1.0],
            vec![1.0, 3.0, 1.0],
            vec![1.0, 1.0, 3.0],
        ];
        let (vals, vecs) = jacobi_symmetric_eigen(&m);
        let s2 = 2.0f64.sqrt();
        assert!((vals[0] - (4.0 + s2)).abs() < 1e-9, "got {}", vals[0]);
        assert!((vals[1] - (4.0 - s2)).abs() < 1e-9, "got {}", vals[1]);
        assert!((vals[2] - 2.0).abs() < 1e-9, "got {}", vals[2]);
        // Verify A * v_i == lambda_i * v_i and orthonormality
        for i in 0..3 {
            for r in 0..3 {
                let av: f64 = (0..3).map(|c| m[r][c] * vecs[i][c]).sum();
                assert!((av - vals[i] * vecs[i][r]).abs() < 1e-9);
            }
            for j in 0..3 {
                let dot: f64 = (0..3).map(|k| vecs[i][k] * vecs[j][k]).sum();
                let expected = if i == j { 1.0 } else { 0.0 };
                assert!((dot - expected).abs() < 1e-9);
            }
        }
    }

    #[test]
    fn multi_ols_r2_is_exact_on_linear_combination() {
        let x1: Vec<f64> = (0..50).map(|i| i as f64 * 0.1).collect();
        let x2: Vec<f64> = (0..50).map(|i| ((i as f64) * 0.3).sin()).collect();
        let y: Vec<f64> = (0..50).map(|i| 2.5 + 3.0 * x1[i] - 1.5 * x2[i]).collect();
        let r2 = multi_ols_r2(&[x1, x2], &y);
        assert!((r2 - 1.0).abs() < 1e-6, "got r2={r2}");
    }

    #[test]
    fn formula_generation_respects_mboostrs_constraints() {
        let spec = DgpSpecData {
            target: "charges".to_string(),
            all_features: vec!["age".into(), "bmi".into(), "smoker".into(), "region".into()],
            selected_features: vec!["age".into(), "bmi".into(), "smoker".into()],
            dropped_features: vec!["region".into()],
            distribution: DgpDistributionSpec {
                target_transform: "identity".into(),
                mean_var_slope: 0.1,
                mean_var_r2: 0.1,
                tail_ratio: 2.5,
                scale_cv: 0.2,
                heteroscedastic: false,
                recommended_family: "Gaussian".into(),
            },
            features: vec![
                DgpFeatureSpec {
                    feature: "age".into(),
                    kind: "numeric".into(),
                    n_unique: 45,
                    importance: 0.3,
                    oat_mean_rms: 0.3,
                    oat_quantile_rms: 0.3,
                    ice_interaction: 0.01,
                    ard_weight: 0.3,
                    monotonicity: Some(0.99),
                    r2_linear: 0.94,
                    shape: "increasing".into(),
                    transform: "identity".into(),
                    learner: "bmono_inc".into(),
                    df: 4,
                    can_quantile_knots: true,
                },
                DgpFeatureSpec {
                    feature: "bmi".into(),
                    kind: "numeric".into(),
                    n_unique: 50,
                    importance: 0.26,
                    oat_mean_rms: 0.26,
                    oat_quantile_rms: 0.26,
                    ice_interaction: 0.24,
                    ard_weight: 0.35,
                    monotonicity: Some(0.98),
                    r2_linear: 0.88,
                    shape: "increasing".into(),
                    transform: "identity".into(),
                    learner: "bmono_inc".into(),
                    df: 4,
                    can_quantile_knots: true,
                },
                DgpFeatureSpec {
                    feature: "smoker".into(),
                    kind: "categorical".into(),
                    n_unique: 5,
                    importance: 1.0,
                    oat_mean_rms: 1.0,
                    oat_quantile_rms: 1.0,
                    ice_interaction: 0.39,
                    ard_weight: 1.07,
                    monotonicity: None,
                    r2_linear: 0.0,
                    shape: "categorical".into(),
                    transform: "identity".into(),
                    learner: "bols".into(),
                    df: 5,
                    can_quantile_knots: false,
                },
            ],
            interactions: vec![DgpInteractionSpec {
                var1: "bmi".into(),
                var2: "smoker".into(),
                kind: "num_cat".into(),
                variance_share: 0.14,
                term_type: "varying_coeff".into(),
                source: "kumo".into(),
            }],
            indices: vec![],
            fidelity: DgpFidelitySpec {
                r2_additive: 0.89,
                r2_ga2m: 0.99,
                r2_data: 0.8,
                unexplained_pairs: vec![],
                glass_box_sufficient: true,
                residual_share: 0.01,
                higher_order_features: vec!["smoker".into(), "bmi".into()],
            },
            coverage: DgpCoverage {
                n_rows_input: 1000,
                n_rows_context: 1000,
                p_input: 4,
                p_selected: 3,
                p_dropped: 1,
                estimators_screening: 4,
                estimators_main: 4,
                shadow_mean_floor: 0.004,
                shadow_ice_floor: 0.002,
                fallback_triggered: false,
                timings_seconds: BTreeMap::new(),
            },
        };
        let f = spec.to_mboostrs_formula(true, false, false, false, "matern32", None, false, None);
        assert!(f.contains("bmono(age, constraint='increasing')"));
        assert!(f.contains("bols(smoker)"));
        // 5 levels -> min_df = 2*(5-1)+2 = 10 >= 8 unpenalized null space!
        assert!(f.contains("bbs(bmi, by=smoker, df=10, knots=12, knot_placement='quantile')"));
        let fr = spec.to_mboostrs_formula(
            false,
            false,
            false,
            true,
            "matern12",
            Some("ard"),
            false,
            None,
        );
        assert!(fr.contains("brad(age, bmi, knots=333, df=48, scale=True, kernel='matern12', centre_method='density', weights=ard)"));
        let st = spec.to_mboostrs_stages("matern32", true, true, 5, 12);
        assert!(
            st.get("main")
                .unwrap()
                .contains("bmono(age, constraint='increasing')")
        );
        assert!(st.get("pairs").unwrap().contains("bbs(bmi, by=smoker"));
        assert!(st.get("surface").unwrap().starts_with("brad(age, bmi"));
        assert!(st.get("tree").unwrap().starts_with("btree("));
    }

    #[test]
    fn integer_id_detector_flags_sequential_subject_ids() {
        let ids: Vec<f64> = (0..200).map(|i| ((i % 42) + 1) as f64).collect();
        assert!(looks_like_integer_id(&ids, 42, 200));
        let continuous: Vec<f64> = (0..200).map(|i| 10.0 + i as f64 * 0.13).collect();
        assert!(!looks_like_integer_id(&continuous, 200, 200));
    }
}
