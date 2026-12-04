# Kumo causal discovery and experimental-design inspection (2026-12-04)

`onceover-kumo` adds model inspection via experimental design (`KumoFitted.sensitivity`, `KumoFitted.intervene`) and a five-stage observational causal discovery procedure (`KumoModel.discover_causal_graph`, `onceover_kumo.discover_causal_graph`). The entire engine — OAT/ICE and factorial experimental design, five-stage causal discovery (including `target=` Markov-blanket acceleration, Ramsey–Zhang–Spirtes Conservative PC collider confirmation, Meek rules R1–R4, and ANM/location-scale orientation), `CausalGraph` / `SensitivityReport` data structures and renderers, and all statistical kernels (median-heuristic RBF-HSIC with Gretton/Kazi-Aoual Gamma approximation, quantile CRPS, one-sided paired Student-$t$, and tie-aware Spearman rank correlation) — executes natively in Rust (`addons/kumo/src/causal/`) with the GIL released, leaving Python (`addons/kumo/python/onceover_kumo/__init__.py`) as a thin re-export layer with no added dependencies beyond Polars.

## Protocol

The benchmark (`benchmarks/kumo_causal.py`) generates nine synthetic datasets (`n = 768` rows, `num_estimators = 2`, `seed = 0`) on Apple Silicon (`macOS-27.2.1-arm64`, Metal backend, cached Kumo small regression checkpoint):

1. `empty_5` — five independent variables (Gaussian, Uniform, Exponential); negative control expecting 0 edges.
2. `chain_lin_gauss` — linear-Gaussian chain $A \to B \to C$; observationally Markov-equivalent, expecting 2 undirected edges and 0 directed edges.
3. `chain_nonlin` — nonlinear chain $A \to B = \sin(1.5A)+\varepsilon_B \to C = 0.8B^2+\varepsilon_C$.
4. `fork_nonlin` — nonlinear confounder $A \leftarrow B \to C$ ($A = 2\tanh(1.5B)+\varepsilon_A$, $C = 0.7B^2+\varepsilon_C$).
5. `collider_lin` — linear collider $A \to B \leftarrow C$ ($B = 1.1A - 1.1C + \varepsilon_B$).
6. `collider_prod` — multiplicative interaction collider $B = 1.2 A \cdot C + \varepsilon_B$ (zero linear marginal correlation on all pairs).
7. `diamond_8pct_null` — 4-node diamond ($A \to B, A \to C, B \to D, C \to D$) with 8% MCAR nulls across every column.
8. `latent_confounder` — nonlinear unobserved confounder $X \leftarrow U \to Y$ ($U$ omitted); expects undirected edge with mutually dependent residuals rather than a false orientation.
9. `dag_6_plus_2noise` — 6-node mixed linear, quadratic, $\tanh$, and multiplicative DAG plus 2 independent noise distractors (8 columns, 7 true edges).

```sh
python benchmarks/kumo_causal.py
```

## Results

Model load (cached Metal shaders): `0.53 s`. Exact match across the suite: **9 / 9** (`total_skeleton_fp = 0`, `total_directed_reversed = 0`), completing in **32.35 s** total across all nine scenarios (down from 59.65 s prior to moving the orchestrator and experimental-design cell assembly into pure Rust — a ~1.84× end-to-end wall-clock speedup).

| Case | Cols | Exact | Skeleton TP / Exp | FP | FN | Dir Right / Rev | Undir | Kumo Fits | Wall (s) |
| --- | ---: | :---: | :---: | ---: | ---: | :---: | ---: | ---: | ---: |
| `empty_5` | 5 | yes | 0 / 0 | 0 | 0 | 0 / 0 | 0 | 5 | 0.96 |
| `chain_lin_gauss` | 3 | yes | 2 / 2 | 0 | 0 | 0 / 0 | 2 | 20 | 2.28 |
| `chain_nonlin` | 3 | yes | 2 / 2 | 0 | 0 | 2 / 0 | 0 | 19 | 2.14 |
| `fork_nonlin` | 3 | yes | 2 / 2 | 0 | 0 | 2 / 0 | 0 | 17 | 1.96 |
| `collider_lin` | 3 | yes | 2 / 2 | 0 | 0 | 2 / 0 | 0 | 12 | 1.41 |
| `collider_prod` | 3 | yes | 2 / 2 | 0 | 0 | 2 / 0 | 0 | 14 | 1.52 |
| `diamond_8pct_null` | 4 | yes | 4 / 4 | 0 | 0 | 4 / 0 | 0 | 39 | 3.93 |
| `latent_confounder` | 2 | yes | 1 / 1 | 0 | 0 | 0 / 0 | 1 | 8 | 0.78 |
| `dag_6_plus_2noise` | 8 | yes | 7 / 7 | 0 | 0 | 7 / 0 | 0 | 154 | 17.37 |

## External causal discovery benchmarks

In addition to the nine controlled SCM scenarios above, `KumoModel.discover_causal_graph` was evaluated zero-shot on two canonical real-world community benchmarks and a zero-shot ADIA-protocol 8-role benchmark (all on Apple Silicon Metal, `num_estimators = 2` unless noted).

### 1. Sachs Protein Signaling Network (Sachs et al., *Science* 2005)

Single-cell human T-cell flow cytometry (`11` phosphorylated proteins, `17` canonical DAG edges / `18` consensus links including `PIP2↔PIP3`, `CausalDiscoveryToolbox` `cyto_full_data.csv` & `cyto_full_target.csv`).

| Variant | Rows | Fits | Wall (s) | Skeleton TP / Exp | FP | Prec | Rec | F1 | Dir Right / Rev | Undir on true | CPDAG-SHD |
| --- | ---: | ---: | ---: | :---: | ---: | ---: | ---: | ---: | :---: | ---: | ---: |
| Observational (`log1p`, vs 18-edge consensus) | 852 | 67 | 32.8 | 7 / 18 | 2 | 0.778 | 0.389 | 0.519 | 2 / 1\* | 4 | 14 |
| Observational (raw, vs 17-edge DAG) | 852 | 69 | 35.9 | 6 / 17 | 3 | 0.667 | 0.353 | 0.462 | 2 / 0 | 4 | 14 |
| Pooled interventional (`log1p`, 1 est, vs 18-edge) | 768 / 7,466 | 840 | 102.3 | 9 / 18 | 3 | 0.750 | 0.500 | 0.600 | 1 / 3 | 5 | 15 |

\*In Sachs Fig. 2 the biological PTEN arrow is `PIP3 → PIP2` (which Kumo oriented correctly alongside `PKC → P38` and `plcg → PIP2`); `cyto_full_target.csv` encodes `PIP2 → PIP3`. Mixing 9 interventional perturbation regimes into the pooled table without an intervention indicator introduces regime-switching confounding around `PKC`, reversing `P38 → PKC`, `pjnk → PKC`, and `pmek → PKC` while increasing skeleton F1 to `0.600`.

### 2. Tübingen Cause-Effect Pairs (Mooij et al., *JMLR* 2016)

All `102` scalar real-world bivariate pairs from MPI (`webdav.tuebingen.mpg.de/cause-effect/`, `max_rows = 512`, `num_estimators = 2`, alternating column placement by pair index to avoid any order bias; `103.4 s` total = `1.01 s / pair`).

| Metric | Value | Notes |
| --- | ---: | --- |
| Decided accuracy (unweighted) | **16 / 18 (88.9%)** | Only 2 reversals across all 102 real-world pairs (`pair0017`, `pair0087`) |
| Decided accuracy (weighted) | **81.7%** | Official `pairmeta.txt` weights (`8.22 / 38.50` decided weight) |
| Decision rate | **17.6%** (18 / 102) | 65 abstained (`ambiguous_residuals` / `markov_equivalent`), 19 below CI bar |
| Forced-choice accuracy (weighted / unw) | 57.5% / 48.0% | Tie-breaking abstained pairs by larger HSIC $p$-value |

Both `anm_residual` (e.g., Abalone age → length, concrete age → strength, age → height) and `location_scale_residual` (e.g., Auto MPG displacement → MPG, weight → MPG) fired cleanly on real-world data. Forcing orientation on abstained pairs — where omitted confounders render both residual directions dependent — drops accuracy sharply, empirically validating honest abstention.

### 3. Zero-Shot ADIA-Protocol 8-Role Causal Classification

Because the official ADIA Lab Causal Discovery Challenge files (`X_train.pickle` / `y_train.pickle`) require a CrunchDAO competition login, we evaluated Kumo zero-shot (no `X → Y` prior and no supervised training on labeled DAGs) under ADIA's exact 8-class variable-role taxonomy and macro-averaged balanced accuracy metric across `20` random 7-node nonlinear/non-Gaussian DAGs (`100` auxiliary variables, `n = 640`, `num_estimators = 2`).

- **Skeleton:** `128 TP`, `2 FP`, `15 FN` → **Precision = 0.985**, **Recall = 0.895**, **F1 = 0.938**
- **Directed orientation:** **116 / 123 (94.3%)** correct (`7` reversed, `5` undirected)
- **8-Class Accuracy:** **81.0% overall**, **81.4% macro-averaged balanced accuracy** (random chance = `12.5%`): `Independent` `100.0%` (12/12), `Consequence of Y` `100.0%` (13/13), `Cause of X` `92.9%` (13/14), `Consequence of X` `92.3%` (12/13), `Cause of Y` `87.5%` (7/8), `Confounder` `64.3%` (9/14), `Collider` `64.3%` (9/14), `Mediator` `50.0%` (6/12).

## Scope and limitations

- **Observational identifiability:** Without domain/temporal priors, linear-Gaussian structures without colliders are identifiable only up to their Markov equivalence class (CPDAG); the procedure leaves such edges undirected rather than guessing.
- **Unobserved confounders:** When latent common causes are missing from the table (as seen in exploratory probes on hourly Bike Sharing without `season`), spurious v-structures can still arise; passing `temporal_order`, `forbidden_edges`, or `required_edges` constrains orientations accordingly.
- **Pure-synergy binary XOR:** Three-way synergistic functions with strictly identical marginals violate adjacency faithfulness and can be pruned at conditioning size 0.
- **Categorical targets:** Predicting categorical targets requires passing an optional `classifier=KumoModel(task="classification")`; without it, categorical columns still participate as features into numeric targets.

## Provenance

- Code: `addons/kumo/src/causal/{discovery.rs,doe.rs,graph.rs,stats.rs,mod.rs}`, `addons/kumo/src/fitted.rs`, `addons/kumo/src/prediction.rs`, `addons/kumo/src/classification.rs`, `addons/kumo/src/lib.rs`, and thin Python re-exports in `addons/kumo/python/onceover_kumo/__init__.py`.
- Tests: `cargo test --lib` in `addons/kumo` (14 / 14 Rust unit tests passing, including analytic mock-oracle end-to-end tests) and `ONCEOVER_KUMO_TEST_LIVE=1 pytest addons/kumo/tests/` (17 / 17 offline + live Kumo tests passing).
- Benchmark script: `benchmarks/kumo_causal.py`.
