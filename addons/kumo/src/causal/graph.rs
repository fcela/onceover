//! Pure-Rust result data structures, graph queries, Polars frame builders, and renderers.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use polars::prelude::*;
use serde::Serialize;

#[derive(Clone, Debug, Serialize)]
pub(crate) struct SensitivitySummaryRow {
    pub feature: String,
    pub oat_sensitivity: f64,
    pub oat_mean_rms: f64,
    pub oat_quantile_rms: f64,
    pub ice_interaction: f64,
    pub monotonicity: Option<f64>,
    pub shape: String,
    pub sign: String,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct SensitivityCurveRow {
    pub feature: String,
    pub grid_value: String,
    pub grid_quantile: Option<f64>,
    pub predicted_mean: f64,
    pub predicted_q10: f64,
    pub predicted_q50: f64,
    pub predicted_q90: f64,
    pub ice_std: f64,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct SensitivityReportData {
    pub target: String,
    pub baseline_rows: usize,
    pub summary: Vec<SensitivitySummaryRow>,
    pub curves: Vec<SensitivityCurveRow>,
}

impl SensitivityReportData {
    pub(crate) fn summary_frame(&self) -> PolarsResult<DataFrame> {
        let mut features = Vec::with_capacity(self.summary.len());
        let mut oat_sens = Vec::with_capacity(self.summary.len());
        let mut oat_mean = Vec::with_capacity(self.summary.len());
        let mut oat_quant = Vec::with_capacity(self.summary.len());
        let mut ice_inter = Vec::with_capacity(self.summary.len());
        let mut mono = Vec::with_capacity(self.summary.len());
        let mut shapes = Vec::with_capacity(self.summary.len());
        let mut signs = Vec::with_capacity(self.summary.len());
        for r in &self.summary {
            features.push(r.feature.as_str());
            oat_sens.push(r.oat_sensitivity);
            oat_mean.push(r.oat_mean_rms);
            oat_quant.push(r.oat_quantile_rms);
            ice_inter.push(r.ice_interaction);
            mono.push(r.monotonicity);
            shapes.push(r.shape.as_str());
            signs.push(r.sign.as_str());
        }
        DataFrame::new_infer_height(vec![
            Column::new("feature".into(), features),
            Column::new("oat_sensitivity".into(), oat_sens),
            Column::new("oat_mean_rms".into(), oat_mean),
            Column::new("oat_quantile_rms".into(), oat_quant),
            Column::new("ice_interaction".into(), ice_inter),
            Column::new("monotonicity".into(), mono),
            Column::new("shape".into(), shapes),
            Column::new("sign".into(), signs),
        ])
    }

    pub(crate) fn curves_frame(&self) -> PolarsResult<DataFrame> {
        let mut features = Vec::with_capacity(self.curves.len());
        let mut grid_values = Vec::with_capacity(self.curves.len());
        let mut grid_quantiles = Vec::with_capacity(self.curves.len());
        let mut pred_mean = Vec::with_capacity(self.curves.len());
        let mut pred_q10 = Vec::with_capacity(self.curves.len());
        let mut pred_q50 = Vec::with_capacity(self.curves.len());
        let mut pred_q90 = Vec::with_capacity(self.curves.len());
        let mut ice_std = Vec::with_capacity(self.curves.len());
        for r in &self.curves {
            features.push(r.feature.as_str());
            grid_values.push(r.grid_value.as_str());
            grid_quantiles.push(r.grid_quantile);
            pred_mean.push(r.predicted_mean);
            pred_q10.push(r.predicted_q10);
            pred_q50.push(r.predicted_q50);
            pred_q90.push(r.predicted_q90);
            ice_std.push(r.ice_std);
        }
        DataFrame::new_infer_height(vec![
            Column::new("feature".into(), features),
            Column::new("grid_value".into(), grid_values),
            Column::new("grid_quantile".into(), grid_quantiles),
            Column::new("predicted_mean".into(), pred_mean),
            Column::new("predicted_q10".into(), pred_q10),
            Column::new("predicted_q50".into(), pred_q50),
            Column::new("predicted_q90".into(), pred_q90),
            Column::new("ice_std".into(), ice_std),
        ])
    }

    pub(crate) fn to_digest(&self) -> String {
        let mut lines = vec![format!(
            "Kumo OAT sensitivity for {:?} ({} baseline rows):",
            self.target, self.baseline_rows
        )];
        for r in &self.summary {
            let mono = match r.monotonicity {
                Some(m) => format!(", spearman={m:+.2}"),
                None => String::new(),
            };
            lines.push(format!(
                "  - {}: sensitivity={:.3}, ice_interaction={:.3}, shape={}{mono}",
                r.feature, r.oat_sensitivity, r.ice_interaction, r.shape
            ));
        }
        lines.join("\n")
    }
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct EdgeRecord {
    pub source: String,
    pub target: String,
    pub directed: bool,
    pub orientation_method: String,
    pub direct_effect: Option<f64>,
    pub crps_skill: Option<f64>,
    pub ci_p_value: Option<f64>,
    pub interaction_strength: Option<f64>,
    pub monotonicity: Option<f64>,
    pub shape: String,
    pub sign: String,
    pub anm_p_forward: Option<f64>,
    pub anm_p_reverse: Option<f64>,
    pub note: String,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct NodeRecord {
    pub node: String,
    pub dtype: String,
    pub kind: String,
    pub parents: Vec<String>,
    pub children: Vec<String>,
    pub undirected_neighbors: Vec<String>,
    pub explained_skill: Option<f64>,
    pub explained_r2: Option<f64>,
    pub oat_null_floor: Option<f64>,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct SensitivityEdgeRecord {
    pub feature: String,
    pub target: String,
    pub oat_sensitivity: f64,
    pub null_ratio: f64,
    pub ice_interaction: f64,
    pub monotonicity: Option<f64>,
    pub shape: String,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct PrunedEdgeRecord {
    pub u: String,
    pub v: String,
    pub separating_set: Vec<String>,
    pub crps_skill: f64,
    pub ci_p_value: f64,
    pub reason: String,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct ResponseCurveRecord {
    pub source: String,
    pub target: String,
    pub grid_value: String,
    pub grid_quantile: Option<f64>,
    pub predicted_mean: f64,
    pub predicted_q10: f64,
    pub predicted_q50: f64,
    pub predicted_q90: f64,
    pub ice_std: f64,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct CausalCoverage {
    pub rows_total: usize,
    pub rows_used: usize,
    pub columns_analyzed: Vec<String>,
    pub columns_skipped: BTreeMap<String, String>,
    pub target_focused: Option<String>,
    pub target_pruned_columns: Vec<String>,
    pub kumo_fits: usize,
    pub device: String,
    pub elapsed_seconds: f64,
    pub num_estimators: usize,
    pub alpha_ci: f64,
    pub min_skill: f64,
    pub alpha_orient: f64,
    pub max_cond_size: usize,
    pub seed: u64,
    pub classifier_used: bool,
    pub priors_applied: bool,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct CausalGraphData {
    pub edges: Vec<EdgeRecord>,
    pub nodes: Vec<NodeRecord>,
    pub sensitivity: Vec<SensitivityEdgeRecord>,
    pub pruned_edges: Vec<PrunedEdgeRecord>,
    pub response_curves: Vec<ResponseCurveRecord>,
    pub coverage: CausalCoverage,
}

fn string_list_column(name: &str, rows: &[Vec<String>]) -> Column {
    let series: Vec<Series> = rows
        .iter()
        .map(|items| Series::new("".into(), items.as_slice()))
        .collect();
    Column::new(name.into(), series)
}

impl CausalGraphData {
    pub(crate) fn directed_edges(&self) -> Vec<(String, String)> {
        self.edges
            .iter()
            .filter(|e| e.directed)
            .map(|e| (e.source.clone(), e.target.clone()))
            .collect()
    }

    pub(crate) fn undirected_edges(&self) -> Vec<(String, String)> {
        self.edges
            .iter()
            .filter(|e| !e.directed)
            .map(|e| (e.source.clone(), e.target.clone()))
            .collect()
    }

    pub(crate) fn parents(&self, node: &str) -> Vec<String> {
        let mut out: Vec<String> = self
            .edges
            .iter()
            .filter(|e| e.directed && e.target == node)
            .map(|e| e.source.clone())
            .collect();
        out.sort();
        out
    }

    pub(crate) fn children(&self, node: &str) -> Vec<String> {
        let mut out: Vec<String> = self
            .edges
            .iter()
            .filter(|e| e.directed && e.source == node)
            .map(|e| e.target.clone())
            .collect();
        out.sort();
        out
    }

    pub(crate) fn undirected_neighbors(&self, node: &str) -> Vec<String> {
        let mut out: Vec<String> = self
            .edges
            .iter()
            .filter(|e| !e.directed)
            .filter_map(|e| {
                if e.source == node {
                    Some(e.target.clone())
                } else if e.target == node {
                    Some(e.source.clone())
                } else {
                    None
                }
            })
            .collect();
        out.sort();
        out
    }

    pub(crate) fn neighbors(&self, node: &str) -> Vec<String> {
        let mut set = BTreeSet::new();
        for p in self.parents(node) {
            set.insert(p);
        }
        for c in self.children(node) {
            set.insert(c);
        }
        for u in self.undirected_neighbors(node) {
            set.insert(u);
        }
        set.into_iter().collect()
    }

    pub(crate) fn ancestors(&self, node: &str) -> BTreeSet<String> {
        let mut seen = BTreeSet::new();
        let mut stack = self.parents(node);
        while let Some(cur) = stack.pop() {
            if seen.insert(cur.clone()) {
                stack.extend(self.parents(&cur));
            }
        }
        seen
    }

    pub(crate) fn descendants(&self, node: &str) -> BTreeSet<String> {
        let mut seen = BTreeSet::new();
        let mut stack = self.children(node);
        while let Some(cur) = stack.pop() {
            if seen.insert(cur.clone()) {
                stack.extend(self.children(&cur));
            }
        }
        seen
    }

    pub(crate) fn markov_blanket(&self, node: &str) -> BTreeSet<String> {
        let mut mb = BTreeSet::new();
        for p in self.parents(node) {
            mb.insert(p);
        }
        let kids = self.children(node);
        for c in &kids {
            mb.insert(c.clone());
            for spouse in self.parents(c) {
                if spouse != node {
                    mb.insert(spouse);
                }
            }
        }
        for u in self.undirected_neighbors(node) {
            mb.insert(u);
        }
        mb.remove(node);
        mb
    }

    pub(crate) fn edges_frame(&self) -> PolarsResult<DataFrame> {
        let n = self.edges.len();
        let mut source = Vec::with_capacity(n);
        let mut target = Vec::with_capacity(n);
        let mut directed = Vec::with_capacity(n);
        let mut method = Vec::with_capacity(n);
        let mut direct_effect = Vec::with_capacity(n);
        let mut crps_skill = Vec::with_capacity(n);
        let mut ci_p = Vec::with_capacity(n);
        let mut inter = Vec::with_capacity(n);
        let mut mono = Vec::with_capacity(n);
        let mut shape = Vec::with_capacity(n);
        let mut sign = Vec::with_capacity(n);
        let mut p_fwd = Vec::with_capacity(n);
        let mut p_rev = Vec::with_capacity(n);
        let mut note = Vec::with_capacity(n);
        for e in &self.edges {
            source.push(e.source.as_str());
            target.push(e.target.as_str());
            directed.push(e.directed);
            method.push(e.orientation_method.as_str());
            direct_effect.push(e.direct_effect);
            crps_skill.push(e.crps_skill);
            ci_p.push(e.ci_p_value);
            inter.push(e.interaction_strength);
            mono.push(e.monotonicity);
            shape.push(e.shape.as_str());
            sign.push(e.sign.as_str());
            p_fwd.push(e.anm_p_forward);
            p_rev.push(e.anm_p_reverse);
            note.push(e.note.as_str());
        }
        DataFrame::new_infer_height(vec![
            Column::new("source".into(), source),
            Column::new("target".into(), target),
            Column::new("directed".into(), directed),
            Column::new("orientation_method".into(), method),
            Column::new("direct_effect".into(), direct_effect),
            Column::new("crps_skill".into(), crps_skill),
            Column::new("ci_p_value".into(), ci_p),
            Column::new("interaction_strength".into(), inter),
            Column::new("monotonicity".into(), mono),
            Column::new("shape".into(), shape),
            Column::new("sign".into(), sign),
            Column::new("anm_p_forward".into(), p_fwd),
            Column::new("anm_p_reverse".into(), p_rev),
            Column::new("note".into(), note),
        ])
    }

    pub(crate) fn nodes_frame(&self) -> PolarsResult<DataFrame> {
        let n = self.nodes.len();
        let mut node = Vec::with_capacity(n);
        let mut dtype = Vec::with_capacity(n);
        let mut kind = Vec::with_capacity(n);
        let mut parents = Vec::with_capacity(n);
        let mut children = Vec::with_capacity(n);
        let mut undir = Vec::with_capacity(n);
        let mut skill = Vec::with_capacity(n);
        let mut r2 = Vec::with_capacity(n);
        let mut floor = Vec::with_capacity(n);
        for r in &self.nodes {
            node.push(r.node.as_str());
            dtype.push(r.dtype.as_str());
            kind.push(r.kind.as_str());
            parents.push(r.parents.clone());
            children.push(r.children.clone());
            undir.push(r.undirected_neighbors.clone());
            skill.push(r.explained_skill);
            r2.push(r.explained_r2);
            floor.push(r.oat_null_floor);
        }
        DataFrame::new_infer_height(vec![
            Column::new("node".into(), node),
            Column::new("dtype".into(), dtype),
            Column::new("kind".into(), kind),
            string_list_column("parents", &parents),
            string_list_column("children", &children),
            string_list_column("undirected_neighbors", &undir),
            Column::new("explained_skill".into(), skill),
            Column::new("explained_r2".into(), r2),
            Column::new("oat_null_floor".into(), floor),
        ])
    }

    pub(crate) fn sensitivity_frame(&self) -> PolarsResult<DataFrame> {
        let n = self.sensitivity.len();
        let mut feature = Vec::with_capacity(n);
        let mut target = Vec::with_capacity(n);
        let mut sens = Vec::with_capacity(n);
        let mut ratio = Vec::with_capacity(n);
        let mut inter = Vec::with_capacity(n);
        let mut mono = Vec::with_capacity(n);
        let mut shape = Vec::with_capacity(n);
        for r in &self.sensitivity {
            feature.push(r.feature.as_str());
            target.push(r.target.as_str());
            sens.push(r.oat_sensitivity);
            ratio.push(r.null_ratio);
            inter.push(r.ice_interaction);
            mono.push(r.monotonicity);
            shape.push(r.shape.as_str());
        }
        DataFrame::new_infer_height(vec![
            Column::new("feature".into(), feature),
            Column::new("target".into(), target),
            Column::new("oat_sensitivity".into(), sens),
            Column::new("null_ratio".into(), ratio),
            Column::new("ice_interaction".into(), inter),
            Column::new("monotonicity".into(), mono),
            Column::new("shape".into(), shape),
        ])
    }

    pub(crate) fn pruned_edges_frame(&self) -> PolarsResult<DataFrame> {
        let n = self.pruned_edges.len();
        let mut u = Vec::with_capacity(n);
        let mut v = Vec::with_capacity(n);
        let mut seps = Vec::with_capacity(n);
        let mut skill = Vec::with_capacity(n);
        let mut pval = Vec::with_capacity(n);
        let mut reason = Vec::with_capacity(n);
        for r in &self.pruned_edges {
            u.push(r.u.as_str());
            v.push(r.v.as_str());
            seps.push(r.separating_set.clone());
            skill.push(r.crps_skill);
            pval.push(r.ci_p_value);
            reason.push(r.reason.as_str());
        }
        DataFrame::new_infer_height(vec![
            Column::new("u".into(), u),
            Column::new("v".into(), v),
            string_list_column("separating_set", &seps),
            Column::new("crps_skill".into(), skill),
            Column::new("ci_p_value".into(), pval),
            Column::new("reason".into(), reason),
        ])
    }

    pub(crate) fn response_curves_frame(&self) -> PolarsResult<DataFrame> {
        let n = self.response_curves.len();
        let mut source = Vec::with_capacity(n);
        let mut target = Vec::with_capacity(n);
        let mut gv = Vec::with_capacity(n);
        let mut gq = Vec::with_capacity(n);
        let mut pm = Vec::with_capacity(n);
        let mut q10 = Vec::with_capacity(n);
        let mut q50 = Vec::with_capacity(n);
        let mut q90 = Vec::with_capacity(n);
        let mut ice = Vec::with_capacity(n);
        for r in &self.response_curves {
            source.push(r.source.as_str());
            target.push(r.target.as_str());
            gv.push(r.grid_value.as_str());
            gq.push(r.grid_quantile);
            pm.push(r.predicted_mean);
            q10.push(r.predicted_q10);
            q50.push(r.predicted_q50);
            q90.push(r.predicted_q90);
            ice.push(r.ice_std);
        }
        DataFrame::new_infer_height(vec![
            Column::new("source".into(), source),
            Column::new("target".into(), target),
            Column::new("grid_value".into(), gv),
            Column::new("grid_quantile".into(), gq),
            Column::new("predicted_mean".into(), pm),
            Column::new("predicted_q10".into(), q10),
            Column::new("predicted_q50".into(), q50),
            Column::new("predicted_q90".into(), q90),
            Column::new("ice_std".into(), ice),
        ])
    }

    pub(crate) fn adjacency_matrix(&self) -> PolarsResult<DataFrame> {
        let names: Vec<&str> = self.nodes.iter().map(|n| n.node.as_str()).collect();
        let idx: HashMap<&str, usize> = names
            .iter()
            .enumerate()
            .map(|(i, &name)| (name, i))
            .collect();
        let n = names.len();
        let mut mat = vec![vec![0i64; n]; n];
        for e in &self.edges {
            if let (Some(&i), Some(&j)) = (idx.get(e.source.as_str()), idx.get(e.target.as_str())) {
                mat[i][j] = 1;
                if !e.directed {
                    mat[j][i] = 1;
                }
            }
        }
        let mut cols = Vec::with_capacity(n + 1);
        cols.push(Column::new("node".into(), names.clone()));
        for (j, &name) in names.iter().enumerate() {
            let col: Vec<i64> = (0..n).map(|i| mat[i][j]).collect();
            cols.push(Column::new(name.into(), col));
        }
        DataFrame::new_infer_height(cols)
    }

    pub(crate) fn to_dot(&self) -> String {
        let mut lines = vec!["digraph KumoCausalGraph {".to_string()];
        for n in &self.nodes {
            let esc = n.node.replace('"', "\\\"");
            lines.push(format!("  \"{esc}\";"));
        }
        for e in &self.edges {
            let u = e.source.replace('"', "\\\"");
            let v = e.target.replace('"', "\\\"");
            let method = if e.orientation_method.is_empty() {
                "undirected"
            } else {
                e.orientation_method.as_str()
            };
            let label = match e.direct_effect {
                Some(eff) => format!("{method} ({eff:.2})"),
                None => method.to_string(),
            };
            if e.directed {
                lines.push(format!("  \"{u}\" -> \"{v}\" [label=\"{label}\"];"));
            } else {
                lines.push(format!(
                    "  \"{u}\" -> \"{v}\" [dir=none, style=dashed, label=\"{label}\"];"
                ));
            }
        }
        lines.push("}".to_string());
        lines.join("\n")
    }

    pub(crate) fn to_mermaid(&self) -> String {
        let mut lines = vec!["flowchart LR".to_string()];
        let mut ids = HashMap::with_capacity(self.nodes.len());
        for (i, n) in self.nodes.iter().enumerate() {
            let id = format!("n{i}");
            let esc = n.node.replace('"', "'");
            lines.push(format!("  {id}[\"{esc}\"]"));
            ids.insert(n.node.as_str(), id);
        }
        for e in &self.edges {
            if let (Some(u), Some(v)) = (ids.get(e.source.as_str()), ids.get(e.target.as_str())) {
                let method = if e.orientation_method.is_empty() {
                    "undirected"
                } else {
                    e.orientation_method.as_str()
                };
                if e.directed {
                    lines.push(format!("  {u} -->|{method}| {v}"));
                } else {
                    lines.push(format!("  {u} -.->|{method}| {v}"));
                }
            }
        }
        lines.join("\n")
    }

    pub(crate) fn to_json(&self, pretty: bool) -> Result<String, String> {
        #[derive(Serialize)]
        struct Payload<'a> {
            edges: &'a [EdgeRecord],
            nodes: &'a [NodeRecord],
            pruned_edges: &'a [PrunedEdgeRecord],
            sensitivity: &'a [SensitivityEdgeRecord],
            coverage: &'a CausalCoverage,
        }
        let payload = Payload {
            edges: &self.edges,
            nodes: &self.nodes,
            pruned_edges: &self.pruned_edges,
            sensitivity: &self.sensitivity,
            coverage: &self.coverage,
        };
        if pretty {
            serde_json::to_string_pretty(&payload).map_err(|err| err.to_string())
        } else {
            serde_json::to_string(&payload).map_err(|err| err.to_string())
        }
    }

    pub(crate) fn to_digest(&self) -> String {
        let dir: Vec<&EdgeRecord> = self.edges.iter().filter(|e| e.directed).collect();
        let undir: Vec<&EdgeRecord> = self.edges.iter().filter(|e| !e.directed).collect();
        let cov = &self.coverage;
        let mut lines = vec![
            format!(
                "Kumo candidate causal graph: {} variables, {} directed edges, {} undirected edges ({}/{} rows, {} Kumo fits, {:.2}s on {}).",
                self.nodes.len(),
                dir.len(),
                undir.len(),
                cov.rows_used,
                cov.rows_total,
                cov.kumo_fits,
                cov.elapsed_seconds,
                cov.device
            ),
            "Note: observational causal hypotheses under causal sufficiency & faithfulness; verify with domain knowledge or intervention.".to_string(),
        ];
        if !dir.is_empty() {
            lines.push(String::new());
            lines.push("Directed edges:".to_string());
            for r in &dir {
                let eff = r
                    .direct_effect
                    .map(|v| format!(", effect={v:.2}"))
                    .unwrap_or_default();
                let shape = if r.shape.is_empty() {
                    String::new()
                } else {
                    format!(", {}", r.shape)
                };
                let inter = match r.interaction_strength {
                    Some(v) if v >= 0.12 => format!(", interaction={v:.2}"),
                    _ => String::new(),
                };
                lines.push(format!(
                    "  {} -> {}  [{}{eff}{shape}{inter}]",
                    r.source, r.target, r.orientation_method
                ));
            }
        }
        if !undir.is_empty() {
            lines.push(String::new());
            lines.push("Undirected edges (direction not identified):".to_string());
            for r in &undir {
                let note = if r.note.is_empty() {
                    String::new()
                } else {
                    format!(" — {}", r.note)
                };
                lines.push(format!("  {} -- {}{note}", r.source, r.target));
            }
        }
        if dir.is_empty() && undir.is_empty() {
            lines.push(String::new());
            lines.push("No edges cleared the conditional-independence bars.".to_string());
        }
        if !self.pruned_edges.is_empty() {
            let colliders = self
                .pruned_edges
                .iter()
                .filter(|r| r.reason == "collider_spouse")
                .count();
            let indirect = self.pruned_edges.len() - colliders;
            lines.push(String::new());
            lines.push(format!(
                "Pruned candidate links: {} ({indirect} indirect/confounded, {colliders} collider-induced spouses).",
                self.pruned_edges.len()
            ));
        }
        if !cov.columns_skipped.is_empty() {
            let skipped: Vec<String> = cov
                .columns_skipped
                .iter()
                .map(|(k, v)| format!("{k} ({v})"))
                .collect();
            lines.push(format!("Skipped columns: {}", skipped.join(", ")));
        }
        lines.join("\n")
    }
}
