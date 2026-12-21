# Agent guide: profiling a table with onceover

Reviewed for onceover 0.1.15.
`onceover.capabilities()` lists detector purposes, requirements, and triggers.

## 1. Hand over what you know before the call

```python
onceover.profile(df, target="y", hints={"time": "day", "entity": "id"})
```

`target=` (a keyword argument) names the response; Hint keys go in
`hints`. A target engages five passes:
`outcome_account`, `outcome_contrasts`, `target_shapes`, `leakage`,
`model_failures`. `target_shapes` forms: step, curve, hinge, unordered
labels. With no axis hint, only the target is jump-screened.
`event` names the positive target level.
`entity` names the repeated unit.

**Meaning.** `gloss` maps columns or levels to meanings.
`units` gives units; `labels` sets display names.
`recorded_after` lists columns recorded after the outcome for the
leakage screen. `purpose` and `questions` describe the task.
Coverage records accepted and refused declarations.

**Structure.** `roles` overrides semantic roles. The `expectations`
pass checks `order_by`, `no_gaps`, `cadence`, `hierarchies` (finest
first), and `dimensions`/`measures`. `time`, `ordered_axis`, and
`level_order` select order. `exclude_columns` drops fields.
`contrast` (`"flag"` or `["col", value]`) compares a subset with
the rest. `weights` lists measures for hotspots and entity
fingerprints.

Hint keys: `time`, `ordered_axis`, `level_order`, `order_by`, `no_gaps`, `cadence`, `dimensions`, `measures`, `weights`, `roles`, `hierarchies`, `exclude_columns`, `labels`, `contrast`, `gloss`, `units`, `event`, `entity`, `trajectory_entities`, `trajectory_aggregation`, `recorded_after`, `purpose`, `questions`.

**Peer hierarchies.** Review `infer_spec()` and pass accepted
`hierarchy_candidates` in `hints`:

```python
spec = onceover.infer_spec(df, hints={"entity": "host"})
print(spec["hierarchy_candidates"])
report = onceover.profile(
    df, spec=spec, detectors=["entity_fingerprints"],
    hints={"hierarchies": [["host", "program_session", "program"]]},
)
```

Read `peer_group` in `misfits`/`entity_shifts`, and `population_shifts`.

## 2. The call and the budgets

`profile(df)` accepts a Polars DataFrame, LazyFrame, or file path (for pandas, pass `pl.from_pandas(df)`).
Lazy or file inputs above 200,000 rows are sampled; `exact=True`
and `trajectory_slices` read in full by default.
`source` states the basis. `spec=` takes an edited spec.

Budgets: `quick` (summaries, integrity checks), `standard` (default set, capped), `deep` (wider search).
`budget=` picks one; `deadline_seconds=` bounds the run.

## 3. Reading the answer

Start with `report.to_brief(2_500)` (schema strip + `[f1]` handles)
or `report.to_digest(4_000)`. Expand via `report.finding(id)`
(`"f1"`, `"g1"`, or full id) or filter via
`report.select(category=..., type=..., column=..., target=...)`.
Findings carry `claim`, `subject`, `evidence[0]` (`metrics`, `basis`).
`report.coverage_summary()`: what ran, skipped, or capped;
silence only speaks for work that ran (`report.coverage`: full dict).

`report.verify(df)` recounts checkable findings; `report.rows(id, df)` gives supporting rows.
`report.to_json(max_chars=..., compact=True)` gives compact JSON; `profile_many({...})` finds cross-table foreign keys (`to_brief(2_500)` / `to_digest(4_000)`).
On-request slices: `partition_scagnostics` (also standalone; returns a `dict`), `distribution_slices`, `trajectory_slices` (grains in the `trajectory_entities` hint, `"sum"`/`"mean"` in `trajectory_aggregation`).
`report.diff(other)` compares runs; `report.to_checks()` exports constraints; `report.to_html()` needs the `html` extra.

## 4. Detector selection

The default set runs 31 of 49 detectors; use `detectors=[...]` or `onceover.ALL_DETECTORS`. `entity_fingerprints` compares entity mixes by rows or weights along an axis.

With `onceover[kumo]` (module `onceover_kumo`), `KumoModel()` adds `anomalies`, `predict`, `fit`, `fit_reference`, `classify`, `sensitivity`, `intervene`, `discover_causal_graph`, `discover_dgp_spec`, and `EpICLModel()` (epistemic/aleatoric split, joint sampling).
