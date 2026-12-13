# Target-shape evidence for first-look checks (issue #482)

Date: 2026-12-13. Base: `main` at b725581 (onceover 0.1.13). Head: branch
`feat/482-shape-evidence`. Library changes:

- numeric column cards carry `numeric_stats.skewness`;
- `step_discontinuity` findings name `subject.target` and `subject.inputs`;
- with a designated target and no declared numeric axis, the discontinuity
  screen runs on that target alone (the target-only scan);
- `target_shapes` adds the forms `hinge_shape` and `unordered_levels`;
- jumps along a column read as unordered labels for the same target are
  withheld;
- `hinge_shape` and `unordered_levels` are exempt from the ledger's
  three-per-target cap on predictive statements.

The methods are documented in `docs/findings.md` and the book pages
[target shapes](../book/methodology/target_shapes.ipynb) and
[step discontinuities](../book/methodology/step_discontinuities.ipynb).

## Reading everything from one call

```python
import onceover

report = onceover.profile(df, target="y")

skew = {
    name: card["numeric_stats"]["skewness"]
    for name, card in report.columns.items()
    if card.get("numeric_stats")
}
jumps = report.select(target="y", type="step_discontinuity")
shapes = {
    f["specification"].get("form"): f
    for f in report.select(target="y", type="predictive")
    if f["specification"].get("form")
    in ("step_shape", "curved_shape", "hinge_shape", "unordered_levels")
}
searched = report.coverage["target_shapes"]["detail"]   # counts and bars
scanned = report.coverage["discontinuities"]["detail"]  # target-only scan
```

Use the full report. The 4,000-character digest kept the held-out jump on
`planted_step` and omitted the `step_shape`, `hinge_shape` and
`unordered_levels` statements on all three fixtures below: the digest
lists the strongest statements per reader question, and on these frames
the predictability and leakage statements on the same pair rank first.

## Skewness against NumPy

`benchmarks/issue482/skewness_reference.py` profiles the 6 tables
(mboostrs 0.2.15, `mboostrs.datasets`, and the planted_hygiene draws) that
hold the predictors mboostrs' coverage comparison flags, and compares the card's skewness with NumPy's
`mean(((x - mean) / std_pop) ** 3)` for the 33 predictors mboostrs flags as
right-skewed.

| measure | value |
|---|---:|
| columns compared | 33 |
| largest absolute difference | 3.2e-11 |
| largest relative difference | 1.2e-12 |
| strictly positive (`min > 0`) | 26 |
| include zero (`min == 0`) | 7 |
| `skewness > 2` | 33 |

The card computes on the stored values minus one of them, divided by the
largest magnitude. On `1e12 + x` this is more accurate than NumPy's direct
formula; the tests compare against the differences of the stored values.
Versions: NumPy 2.5.5, Polars 2.2.0. Per-column results:
`docs/benchmarks/data/issue482_skewness.json`.

## Acceptance fixtures

The fixtures are the planted tables of mboostrs' coverage script (NumPy
seed 0) and the issue's clean hinge (seed 482, 1,200 uniform `x`,
`y = x + 5*max(0, x - 0.4) + N(0, 0.15²)`), copied into
`tests/test_target_shape_questions.py`. Default `profile(df, target="y")`.

| fixture | base | head |
|---|---|---|
| planted_step | `step_shape` x → y at 0.4997 | the same, plus `step_discontinuity` x → y: jump +3.035 at 0.49975, z 41.3 on held-out rows |
| planted_labels | no hinge, label, or jump statement | `unordered_levels` labels → y: 20 values, every row in a repeated value, adjacency ratio 1.03, per-value means beat one mean by 92.1% of validation variance (z 16.0, bar 2.33) and ordered running means (z 14.3); the jump the target-only scan locates along `labels` is withheld |
| clean hinge | none | `hinge_shape` x → y: cut 0.4037, slopes 1.059 and 6.009; removes 83.2% of the validation squared error a line leaves; z 17.6 over the line, 11.7 over a line with a jump, 6.1 over a cubic |

The noise inputs (`z` in planted_step, `x` in planted_labels) appear in no
jump, hinge, or label statement.

## Sensitivity on kinked_threshold

`kinked_threshold` (mboostrs 0.2.15) has
`y = 3*max(0, x0 - 0.3) - 2*max(0, 0.7 - x1) + 2*sin(pi*x2) + N(0, 0.5²)`
with `x0..x6` uniform; `y_signal` was dropped. Seeds 0–19.

| n | hinge reported on x0 | on x1 | on x2..x6 |
|---:|---:|---:|---:|
| 600 | 0 | 1 | 0 |
| 2,400 | 0 | 0 | 0 |
| 6,000 | 2 | 0 | 0 |

At n = 600, x2 (the sine) was counted ambiguous in 20 of 20 seeds and x0 in
2. The one x1 hinge (seed 5) has cut 0.594 and slopes 2.65 and 0.32,
against a true bend at 0.7 with slopes 2 and 0.

`benchmarks/issue482/hinge_diagnostics.py` recomputes the statistics the
pass decides on, in NumPy, for x0 and x1 at n = 600:

| column | median gain over line | median z over line | z over line ≥ 2.33 | z over cubic ≥ 2 | cut within 0.05 |
|---|---:|---:|---:|---:|---:|
| x0 | 2.8% | 1.33 | 5 / 20 | 1 / 20 | 9 / 20 |
| x1 | 0.7% | 0.52 | 2 / 20 | 1 / 20 | 6 / 20 |

The test is marginal: for x0 the other terms act as noise of variance
about 0.9 against a bend that a line misses by a few hundredths. A cubic
fits that marginal bend about as well as the hinge, so the pass abstains
or finds nothing. Low sensitivity on this generator is the cost of
requiring the hinge to beat a smooth alternative on held-out rows.

## Negative controls

1,200 uniform `x` (integer predictors: 1,000 rows), seeds 0–19 each,
`profile(df, target="y")`.

| control | hinge_shape | unordered_levels | target-only jump | step_shape |
|---|---:|---:|---:|---:|
| straight line | 0 | 0 | 0 | 0 |
| `3x²` | 0 | 0 | 0 | 0 |
| `sin(6x)` | 0 | 0 | 0 | 0 |
| steep logistic (width 0.02) | 0 | 0 | 0 | 20 (base 20) |
| shuffled hinge target | 0 | 0 | 0 | 0 |
| ordered counts `sin(k/5)`, k in 0..29 | 0 | 0 | 3 (base 0) | 0 |
| sparse identifiers | 0 | 0 | 0 | 0 |
| constant response | 0 | 0 | 0 | 0 |

Wide noise: 10 frames of 2,000 rows with 25 uniform and 25 integer
(0–39) noise predictors and a normal target: 0 hinges, 0 label
statements, 0 jumps.

The three jumps on the ordered-count control are a known failure of the
existing jump screen, which the target-only scan now runs by default:
on seeds 5, 7 and 9 it reports a jump of about −1.1 at k = 14 or 15 with
z near −15 and `type_ratio` 1.2–1.3. The quadratic background misfits the
near-full sine cycle, and with ties at 30 integer values the two-scale
typing test cannot separate a jump from a slope (where `sin(k/5)` changes
fastest, adjacent values differ by at most 0.2). Naming the detector
explicitly, which screens every numeric column as a target, reports the
same three jumps and also jumps in `k` along `y` on seeds 0 and 9.
The issue keeps the screen's thresholds unchanged; this is recorded for
a follow-up on integer axes.

## Corpus

`python benchmarks/corpus/run_benchmarks.py`, base and head:

| build | machine-verified | failures |
|---|---:|---|
| base | 223 / 228 | south-german-credit (model_failure), nab-nyc-taxi, nab-ec2-latency, daily_regime_break (2) |
| head, before promotion | 222 / 228 | the same, plus the metro-interstate-traffic known-miss tripwire |

The tripwire expected no predictive statement on `traffic_volume`. Head
states `unordered_levels` for `clouds_all`: its 60 integer cloud-cover
values beat one mean by 3.1% of validation variance and beat ordered
running means, adjacency ratio 0.95. Against the raw data, neighbouring
codes differ sharply (`clouds_all` 1: 12,761 rows, mean 2,791; 5: 1,094
rows, mean 4,134; 0: 1,988 rows, mean 3,383). The statement holds as
measured. The likely cause is that the weather feed reports different
codes at different hours, so the per-value means carry the hour-of-day
pattern; cloud cover itself is an ordered quantity. The expectation is
promoted to `found` with this review, so the disagreement stays visible.

## Gate

`benchmarks/gate/compare.py` against the base scorecard: **PASS** in both
runs (the target-only scan alone, and the full head). Every count metric
is unchanged: planted 61 / 59 found (full / 4k), permuted false statements
7 / 4 (default) and 1 / 1 (target mode), reference must, should and
must_not, invariance, truth. `redundancy.finding_permille_target` moves
from 9,581 to 9,574 within its accepted limit (9,381), from the longer
claims on bike-sharing-hourly and metro-interstate-traffic.

Time: the full head run read 8.93 s against the base's 4.65 s, but other
work was running on the machine and every dataset slowed by a similar
factor, including those where the new code does nothing. Rerunning the
cost component for base and head back to back under the same load gave
8.61 s and 8.68 s, then 8.34 s and 8.51 s: within 2%.

## Runtime of the new work

Median pass times on the wide noise frames (2,000 rows, 50 predictors),
`timing=True`: `target_shapes` 32.2 ms (base 10.7 ms), `discontinuities`
10.0 ms (base: skipped). The hinge search uses suffix sums, so each
candidate cut costs constant time after one sort; the level question
compares at most 200 × 199 / 2 pairs. Both questions use at most 50,000
complete pairs per predictor (a deterministic positional subsample above
that, stated in coverage) and stop between predictors at the deadline,
reading `capped`.

## Provenance

- `benchmarks/issue482/skewness_reference.py` (needs mboostrs 0.2.15)
- `benchmarks/issue482/shape_evidence.py`, results in
  `benchmarks/issue482/results/base.json` and `head.json`
- `benchmarks/issue482/hinge_diagnostics.py`, results in
  `benchmarks/issue482/results/kinked_hinge_diagnostics.json`
- gate scorecards: base b725581 and head 2a8f3ef, run 2026-12-13
- tests: `tests/test_numeric_card_skewness.py`,
  `tests/test_target_shape_questions.py`, `tests/test_discontinuities.py`,
  and the Rust tests in `card.rs`, `disc.rs`, `shape_questions.rs`,
  `shapes.rs`
