# onceover-kumo

Score numeric values that are unusual given the other fields in their row.
A native Rust extension runs Kumo Tabular inference inside your Python
process. The wheel embeds Paddock and the CPU backend. GPU inference uses
native Metal or CUDA kernels. Python provides the API and prepares the
local regression or classification checkpoint.

## Install and use

Install onceover with the Kumo extra into your Python environment.

```sh
python -m pip install 'onceover[kumo]>=0.1.11'
```

`onceover.KumoModel()` downloads and caches the small NVIDIA regression checkpoint
from Hugging Face on first use. Subsequent runs reuse the prepared weights.
`onceover.KumoModel()` uses an available Metal or CUDA backend and falls back to native CPU inference for the
small regressor. Select the CPU explicitly with `onceover.KumoModel(device="cpu")`
and read `model.device` to see which backend loaded. The Apple Silicon
wheel targets macOS 26 or newer. The Intel Mac wheel uses the CPU backend.
[NVIDIA checkpoint](https://huggingface.co/nvidia/Kumo-Tabular/tree/3c3e10bbdb590ace29e7026847f92db3c603096d/small)

```python
import onceover

model = onceover.KumoModel()
scores = model.anomalies(
    df,
    target="invoice_total",
    features=["product", "quantity", "discount"],
)
flagged = scores.filter("is_anomaly")
```

Keep the `KumoModel` instance to reuse the loaded checkpoint between calls.

The first Metal load compiles Paddock's shaders. The
[Apple M4 benchmark](https://github.com/fcela/onceover/blob/main/docs/benchmarks/2026-12-01-embedded-kumo.md)
measured 219 seconds for that initial load and 0.24–0.47 seconds in later
processes with cached shaders.
The feature list specifies exactly what may be used to predict the target.
Exclude columns derived from the target or recorded after it. String,
categorical, enum, and boolean features are treated as labels. Cast numeric
codes to strings if their distances have no meaning. Null and non-finite
feature cells are treated as missing. Targets use finite integer or
floating-point values. Cast decimal inputs to floating point to score them.

To use the add-on on its own, run `python -m pip install onceover-kumo`
and import `KumoModel` with `from onceover_kumo import KumoModel`.

### Hugging Face mirrors

If you need to use a Hugging Face mirror, set `HF_ENDPOINT` to its URL or
pass `onceover.KumoModel(endpoint="https://your-hub-mirror.example")`. The
mirror must serve `nvidia/Kumo-Tabular` at the pinned revision above. Set
`HF_TOKEN` when the mirror requires bearer authentication. The local cache
is shared across endpoints for these identical weights.

### Offline checkpoints

Download NVIDIA's [pinned `regressor.pt`](https://huggingface.co/nvidia/Kumo-Tabular/resolve/3c3e10bbdb590ace29e7026847f92db3c603096d/small/regressor.pt)
on a connected machine and copy it to the offline machine. Pass its path to
`onceover.KumoModel(model_path=r"C:\weights\regressor.pt")`. The add-on verifies
the file and prepares its local cache offline.

## Predict new rows

`model.predict(context, query, target=..., features=[...])` fits Kumo on the
context rows once and predicts the target for every query row, in query
order. The result has a `mean` column, the mean of the 999 predicted
quantiles, and a `q<level>` column for each level passed as
`quantiles=[0.05, 0.5, 0.95]` (multiples of 0.001). Context rows with a
missing target are left out. A feature is read as labels or numbers by its
dtype in the context. The fitted context must fit the backend's 1 GiB
context cache: on a table of 4,000 rows and 21 features, four estimators fit
and eight do not.

```python
predicted = model.predict(train, new_rows, target="y", features=["x1", "x2"],
                          num_estimators=4, quantiles=[0.05, 0.95])
```

To reuse one fitted context across batches, keep a fitted handle:

```python
with model.fit(train, target="y", features=["x1", "x2"], num_estimators=4) as fitted:
    monday = fitted.predict(monday_rows, quantiles=[0.05, 0.95])
    tuesday = fitted.predict(tuesday_rows, quantiles=[0.05, 0.95])
```

## Score batches against a reference

Use separate context and calibration tables with known outcomes. The model
fits the context once, then measures how far the calibration targets fall
outside their predicted intervals. Each incoming batch receives scores
against that same calibration distribution.

```python
with model.fit_reference(
    historical, calibration, target="invoice_total",
    features=["product", "quantity", "discount"],
) as reference:
    monday_scores = reference.score(monday, alpha=0.05)
    tuesday_scores = reference.score(tuesday, alpha=0.05)
```

`score()` returns the same columns as `anomalies()`. Row positions refer to
the incoming batch. Rows with missing or non-finite targets are omitted
from calibration and scoring. The calibration rows should represent the
incoming rows you expect to accept. Use at least 19 finite calibration
targets for `alpha=0.05`. The context manager releases the fitted reference.
On GPU, the backend can expire an idle reference or evict one to stay
within its cache limit.

## Classify new rows

Choose `task="classification"` to load the small classifier. The default
download uses the same pinned NVIDIA revision and mirror configuration as
regression. For offline use, pass the pinned
[small classifier checkpoint](https://huggingface.co/nvidia/Kumo-Tabular/resolve/3c3e10bbdb590ace29e7026847f92db3c603096d/small/classifier.pt)
as `model_path`.

```python
classifier = onceover.KumoModel(task="classification")
predicted = classifier.classify(
    historical_orders, new_orders, target="delivery_status",
    features=["carrier", "distance", "service_level"],
)
```

The result preserves query order and returns `predicted_label` plus a
`probability::<label>` column for each context class. String, integer,
Boolean, categorical, and enum targets are accepted and returned as class
labels in string form. Context rows with null targets are omitted.

## Inspect fitted models and discover causal graphs

Use experimental design on a fitted Kumo context (`fitted.sensitivity` and
`fitted.intervene`) or run the full five-stage causal discovery procedure
(`model.discover_causal_graph`) to extract a candidate causal graph from
observational data:

```python
model = onceover.KumoModel()
graph = model.discover_causal_graph(df)
print(graph.to_digest())
print(graph.edges)
print(graph.to_mermaid())
```

To inspect one fitted regression model directly without refitting:

```python
with model.fit(train, target="y", features=["x1", "x2", "x3"]) as fitted:
    report = fitted.sensitivity(baseline, context=train)
    doe = fitted.intervene(baseline, {"x1": [-1.0, 0.0, 1.0], "x2": ["low", "high"]})
```

`discover_causal_graph` screens a sparse candidate Markov blanket using
one-at-a-time (OAT) / ICE experimental design calibrated against synthetic
shadow null columns, prunes indirect and collider-induced edges with
on-manifold conditional independence tests over Kumo's strictly proper
scoring rules (CRPS for numeric targets, log-loss for categorical targets
when `classifier=KumoModel(task="classification")` is passed), applies
optional domain priors (`temporal_order`, `forbidden_edges`,
`required_edges`), confirms colliders via Conservative PC (CPC) and Meek's
rules (R1–R4), and orients identifiable remaining edges using cross-fitted
Kumo additive-noise and location-scale residual independence (RBF-HSIC).
Observationally equivalent edges (such as linear-Gaussian pairs without
priors) and edges with mutually dependent residuals (possible latent
confounders) are left undirected rather than guessed. Results are
observational causal hypotheses and should be verified with domain
knowledge or intervention.

## Discover a DGP specification (`discover_dgp_spec`)

To translate Kumo's learned conditional distribution into a compact,
explainable statistical model specification (for example, an `mboostrs`
GAM/GA2M formula), call `model.discover_dgp_spec(df, target=...)`:

```python
model = onceover.KumoModel()
spec = model.discover_dgp_spec(train, target="charges")
print(spec.to_digest())
print(spec.features)       # per-feature shapes, transforms, learners, ARD weights
print(spec.interactions)   # ranked 2nd-order ALE / varying-coefficient pairs
print(spec.fidelity)       # share of Kumo reproduced, fit to the data, pairs still unexplained
formula = spec.to_mboostrs_formula(include_interactions=True)
train_aug = spec.apply_transforms(train, include_indices=True)
```

In a single KV-cached pass, `discover_dgp_spec` runs five layers:
1. Shadow-null OAT/ICE screening to drop noise predictors while keeping pure-interaction variables.
2. Two-fold OOF conditional quantile diagnostics (variance-mean slope, tail ratio, heteroscedasticity, family hint).
3. On-manifold 1D ALE curves for linearity, log-input linearization, monotonicity, quantile-knot safety, and ARD relevance weights.
4. Pairs of columns, from two sources named in `spec.interactions["source"]`. `kumo` pairs come from Kumo's predictions (2nd-order ALE and numeric×categorical slopes). `data` pairs come from a check of the data itself: held-out residuals of an additive model are tested for every pair of columns, including columns that layer 1 dropped, and the columns of a found pair are restored.
5. Sparse active-subspace derived indices (`as_z1`, `as_z2`) when `r2_ga2m < 0.96`.

`r2_additive` and `r2_ga2m` say how much of *Kumo's predictions* the terms reproduce, not how well they fit the data. `r2_data` is the held-out R² on the data, and `unexplained_pairs` lists pairs the residuals still follow. `glass_box_sufficient` needs both `r2_ga2m >= 0.95` and no unexplained pair. The specification does not cover earlier values of a column, or slopes and shifts of single groups: check the residuals of the fitted model for those.

`apply_transforms` adds the columns the formula names: logs, indices, and one column of joint levels for a pair of label columns. Date columns pass through it. `discover_dgp_spec` needs dates left out of `features`, or converted to numbers or labels.

## Epistemic / aleatoric uncertainty and joint laws (`EpICLModel`)

`onceover.EpICLModel` (or `model.epicl(copula=True)` from an existing `KumoModel`)
runs the pure-Rust **EpICL** 2-layer retrained tail + warped Student-$t$ process head
([Braun et al., arXiv:2612.04473](https://arxiv.org/abs/2612.04473)) directly on top
of the frozen NVIDIA Kumo-Tabular Small trunk—with zero PyTorch dependency. On first
use it downloads only the 19.5 MB pinned `epicl-small` head from `PotoSacho/epicl`
(reusing the cached Kumo Small checkpoint).

```python
import onceover

# copula=True (default): shared-trunk KumoEpi (Kumo marginals + EpICL t-copula)
# copula=False: pure EpICL warped Student-t process
epicl = onceover.EpICLModel(copula=True)
with epicl.fit(train, target="y", features=["x1", "x2", "x3"], num_estimators=4) as fitted:
    pred = fitted.predict(
        query,
        quantiles=[0.05, 0.5, 0.95],
        mean_quantiles=[0.05, 0.95],  # credible interval for E[Y | X] alone
    )
    cov_f = fitted.predict_cov(query, noise=False)     # epistemic function covariance
    paths = fitted.sample_joint(query, n_samples=100, noise=False, seed=0)
    lp = fitted.logpdf(query_with_y)                   # marginal logpdf & PIT cdf
    jlp = fitted.joint_logpdf(query_with_y)            # joint log-density across rows
```

`pred` returns `mean`, `std`, `epistemic`, `aleatoric` (satisfying the exact variance
identity `std**2 == epistemic**2 + aleatoric**2`), plus requested predictive `q<level>`
and conditional-mean `mean_q<level>` columns. Pass `rff_dim=1024` to `fit()` for linear-in-$N$
random Fourier feature conditioning on large contexts, and `latent=True` to load the
`epicl-lat-small` mixture head. Both the frozen trunk KV caches, the 2-layer tail KV caches,
and the context GP Cholesky factor are cached once inside `fit()`.

## What the result measures

The seed determines a uniform sample and split of eligible row positions.
Of those rows, up to half are used as model context and up to a quarter as calibration.
The respective defaults cap those sets at 512 each. The scoring set uses
the remaining rows up to `max_score_rows=4096`. The context and batch sizes
also respect Paddock's cell limit. Use the same input row order and seed to
reproduce the split. At the default `alpha=0.05`, the scan needs at least
19 calibration rows, which requires at least 76 eligible rows.

The result contains one row per scored observation. `__row` is its
zero-based position in the supplied frame. `predicted_q05` and
`predicted_q95` give the model's interval. `score` is the distance outside
that interval in target units, or zero inside it. `calibration_tail` is
the fraction of calibration scores at least that large, with a +1
correction in the numerator and denominator. It sets `is_anomaly`
using `alpha`. The threshold applies per scored row, and the calibration
assumes comparable rows.

From the repository root, run `python benchmarks/kumo_embedded.py` to measure
startup, warm scoring, and flagged rows on a synthetic table with planted
departures. Pass `--device cpu` to measure native CPU inference.
