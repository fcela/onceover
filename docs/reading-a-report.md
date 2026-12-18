# Reading a report

A finding is useful when you can connect its claim to the rows and
comparison that produced it. This walkthrough uses the bundled thyroid
fixture: 3,772 rows and 32 columns, profiled with onceover 0.1.3 at the
standard budget. It illustrates mappings, conditional rules, and unusual
observations without treating any of them as an automatic correction.

Run the example from the repository root:

```python
import polars as pl
import onceover

df = pl.read_csv(
    "benchmarks/corpus/data/gritbot/thyroid/data.csv",
    infer_schema_length=None,
)
report = onceover.profile(df)
print(report.to_brief(2_500))      # schema strip + short [f1] handles
print(report.to_digest(4_000))     # full-ID briefing
print(report.data["selection"])
```

Short handles (`"f1"`, `"g1"`) printed by `to_brief()` and
`to_digest(..., compact=True)` can be passed directly to
`report.finding("f1")` and `report.rows("f1", df)`.

The recorded report selects 100 findings from 117 candidates and 102
distinct statements. Those counts describe this package version and
fixture. The code prints the counts for the installed version.

## Read coverage alongside the headline

`overview.headline` gives the table's shape and a short result summary.
`coverage` records completed, sampled, capped, and skipped passes.
`report.coverage_summary()` states that completeness check in a few
lines: counts of the passes that ran, then every capped, skipped,
not-applicable, or error pass grouped by a short form of its reason.
The full per-pass detail stays in `report.coverage`. The
experimental row_clusters detector is on request, not in the default
set; the drift detector
requires a declared time axis. A method absent from the findings may have
found no eligible pattern, reached a search limit, or not run at all.

Use the detail and each evidence record's `scope.rows_evaluated` and
`scope.sampling` to determine which rows support a particular result.
Pass-level status is not a substitute for that finding-specific scope.

## Read a conditional rule's evaluated rate

One selected rule says that `t4u_measured` is false when `fti_measured` is
false. Its diagnostic recount succeeds in 85 of 85 matching rows, against
a baseline outcome rate of 11.24%. Retrieve its evaluator record rather
than taking whichever evidence entry happens to appear first:

```python
rule = next(
    f for f in report.select(category="conditional_rules")
    if f["specification"]["outcome"]["column"] == "t4u_measured"
    and any(p["column"] == "fti_measured"
            for p in f["specification"]["conditions"])
)
evaluated = next(
    e for e in rule["evidence"]
    if e["method"]["detector"] == "rule_evaluator"
)
print(rule["claim"])
print(evaluated["scope"])
print(evaluated["validation"])
print(evaluated["metrics"])
```

Association mining and PRISM contributed discovery evidence for this rule.
Their numbers describe different stages. The reported rate uses the common
`rule_evaluator` counts: `joint_count`, `antecedent_count`,
`conditional_rate`, `baseline_rate`, and `lift`. The diagnostic partition
may have participated in discovery and selection; its rate is not a final
independent estimate for future records.

## Inspect the unusual rows

The numeric surprise detector identifies an age of 455, separated from a
remaining maximum of 94. It also finds an age of 75 within the
`pregnant = true` subset, whose other evaluated ages stop at 42. The
subset result would be easy to overlook in the full column.

```python
for finding in report.select(type="extreme_value", column="age"):
    print(finding["claim"])
    for evidence in finding["evidence"]:
        print(evidence["metrics"])
```

`extreme_rows` identifies the original row indices. `extreme_values`,
`bulk_edge`, and `central_spread_p90_p10` show the values and reference
spread behind the isolation test. These are statistical discrepancies to
inspect in the source, not clinical conclusions or permission to delete
records. The detector also reports categorical values that break a nearly
universal pattern within a context; see the
[extreme-value chapter](book/methodology/extreme_values.ipynb).

## Read a numeric column card

Every numeric column has a card at `report.columns[name]`. Its
`numeric_stats` record holds `min`, `max`, `mean`, `std` (population),
`q25`, `q50`, `q75`, `zeros`, `negatives`, `integral`, and `skewness`.
The statistics are computed on the rows the profile ran on. For a
sampled source they describe the sample. `report.data["source"]` states
the sample size and seed. Non-finite values (NaN, ±inf) count as missing
in `null_count` and enter none of the statistics.

`skewness` is the population moment skewness of the finite values:

```text
skewness = mean(((x - mean(x)) / std_pop(x)) ** 3)
```

No small-sample bias correction is applied, so it matches
`scipy.stats.skew(x, bias=True)` and the NumPy expression above. It is
null for fewer than four finite values, for a constant column, and when
the result is not a finite number. A positive value means the right tail
is longer than the left. A single extreme value can move it a long way.
On its own it tells you neither which transform fits nor whether one is
needed.

The card does not decide whether a column deserves a transform. A
caller applies its own rule. For example, a rule that flags strictly
positive columns with `skewness > 2` as log candidates, and nonnegative
columns that contain zeros as `log1p` candidates, reads:

```python
def transform_candidate(card):
    ns = card.get("numeric_stats") or {}
    g = ns.get("skewness")
    if g is None or g <= 2 or ns.get("min") is None:
        return None
    if ns["min"] > 0:
        return "log"                       # strictly positive
    if ns["min"] == 0 and ns["negatives"] == 0:
        return "log1p"                     # nonnegative, has zeros
    return None                            # takes negative values

candidates = {
    name: kind
    for name, card in report.columns.items()
    if (kind := transform_candidate(card)) is not None
}
```

Read the other card fields alongside it:

| question | fields |
|---|---|
| How many values are missing? | `null_count` (nulls plus non-finite values) and `null_fraction` |
| What share of the present values are zero? | `numeric_stats.zeros / (n - null_count)`, defined when `n > null_count` |
| Does the column take negative values? | `numeric_stats.negatives` (count) and `numeric_stats.min` |
| Is it a count or a code? | `dtype`, `numeric_stats.integral`, `distinct`, `distinct_ratio`, and `card_role` |

A large zero share alone does not show zero inflation. A count with a
small mean has many zeros under an ordinary Poisson model. Deciding
between the two needs a model for the nonzero part, which the card does
not fit. `card_role` describes how the column's values are distributed
(for example `categorical` for few repeated values). It is not a
modelling recommendation, and the skewness does not change it.

## Separate mappings from predictions

A functional dependency checks whether equal inputs map to equal outputs
on the evaluated complete rows. Its violation count has a different
meaning from a model's holdout accuracy. A value can be measured on fewer
than 3,772 rows because the comparison excludes missing inputs or targets.

For prediction, read the inputs, baseline, score, train/evaluation counts,
and whether validation helped select the result. For a mapping, read its
comparison rule, sample scope, and violations. The
[evidence chapter](book/methodology/evidence.ipynb) works through those fields.

## Use rank to navigate

Findings are ordered by report band first — the account (the grain
and key statements in the `frame` section, which the digest states
before any finding), then completeness, then relations, then column
structure, then deviations — and by `interestingness` within a band.
`interestingness` is not a probability of correctness. Findings that
restate the frame's own structure (a dependency between two
calendar-derived columns, a statement about a scaffolding column)
are demoted — their score is scaled by 0.6, lowering them within
their band — never removed; the reason is recorded in their
evidence as `triviality`, and the demotion counts are stated in
the `frame_model` coverage entry. This report reaches the default
100-finding limit, so some discovered statements are omitted.
`selection` distinguishes candidate generation, verification,
consolidation, and final selection. A missing result alone cannot
establish independence or absence of a data-quality problem.

The [capability guide](book/usage/capabilities.ipynb) helps choose a method;
[coverage](book/usage/coverage.ipynb) explains its work limits; the
[API reference](book/usage/api.ipynb) covers selection, lookup, comparison,
and serialization.
