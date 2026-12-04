# Agent guide: profiling a table with onceover

Reviewed for onceover 0.1.12.
`onceover.capabilities()` lists detector purposes, requirements, and triggers.

## 1. Hand over what you know before the call

`target="<column>"` names the response and engages five passes:
`outcome_account`, `outcome_contrasts`, `target_shapes`, `leakage`,
`model_failures`. `event` names the positive target level.
`entity` names the unit that can repeat across rows.

**Meaning.** `gloss` maps columns or levels to their meanings.
`units` names the units, and `labels` changes display names.
`recorded_after` lists columns recorded after the outcome for the
leakage screen. `purpose` and `questions` describe the task.
Coverage records accepted and refused declarations.

**Structure.** `roles` overrides semantic roles. The `expectations`
pass checks `order_by`, `no_gaps`, `cadence`, `hierarchies` (finest
first), and `dimensions`/`measures`. `time`, `ordered_axis`, and
`level_order` select order. `exclude_columns` drops fields.
`contrast` (column and value, or a boolean column) compares a
subset with the rest. `weights` lists measures for hotspots and
entity fingerprints.

Hint keys: `time`, `ordered_axis`, `level_order`, `order_by`, `no_gaps`, `cadence`, `dimensions`, `measures`, `weights`, `roles`, `hierarchies`, `exclude_columns`, `labels`, `contrast`, `gloss`, `units`, `event`, `entity`, `trajectory_entities`, `trajectory_aggregation`, `recorded_after`, `purpose`, `questions`.

**Peer hierarchies.** Review `infer_spec()` and pass accepted
`hierarchy_candidates` as hints.

```python
spec = onceover.infer_spec(df, hints={"entity": "host"})
print(spec["hierarchy_candidates"])
report = onceover.profile(
    df, spec=spec, detectors=["entity_fingerprints"],
    hints={"hierarchies": [["host", "program_session", "program"]]},
)
```

Fingerprints chooses the smallest supported peer pool. Read
`peer_group` in `misfits` or `entity_shifts`, and `population_shifts`
for shared changes.

## 2. The call and the budgets

`profile(df)` accepts a Polars frame, LazyFrame, or file path.
Lazy or file inputs above 200,000 rows are sampled by default.
`exact=True` and `trajectory_slices` request a full read by default.
`source` states the basis. Pass an edited spec via `spec=`.

Budgets: `quick`, `standard`, `deep`.

`quick`: summaries and integrity checks. `standard` (default):
the default set, capped. `deep`: wider search.
`deadline_seconds=` bounds the run.

## 3. Reading the answer

Start with `report.to_brief(2_500)` (schema strip + `[f1]` handles)
or `report.to_digest(4_000)`. Expand via `report.finding(id)`
(`"f1"`, `"g1"`, or full id) or filter via
`report.select(category=..., type=..., column=..., target=...)`.
Findings carry `claim`, `subject`, `evidence[0]` (`metrics`, `basis`).
`report.coverage` (dict by pass) states what ran, skipped, or capped;
silence only speaks for work that ran.

`report.verify(df)` returns a DataFrame recounting checkable findings;
`report.rows(id, df)` extracts supporting rows.
`report.to_json(max_chars=..., compact=True)` gives compact JSON.
`profile_many({...})` checks foreign keys across tables.
`detectors=["partition_scagnostics"]` adds group shapes; standalone
`partition_scagnostics(df)` returns a `dict`.
`detectors=["distribution_slices"]` finds and confirms distribution shifts.
`detectors=["trajectory_slices"]` compares numeric histories across the full eligible panel.
`trajectory_entities` lists grain keys (one list of columns per grain).
`trajectory_aggregation` maps measures to `"sum"` or `"mean"` for repeated cells.
`report.diff(other)` compares runs; `report.to_checks()` exports
constraints; `report.to_html()` (`html` extra) renders HTML.

## 4. Detector selection

The default set runs 31 of 49 registered detectors.
Use `detectors=[...]` to focus a run or `onceover.ALL_DETECTORS` for all. `entity_fingerprints`
compares entity mixes by rows or weights along an axis.

Install `onceover[kumo]` for `onceover.KumoModel()`.
