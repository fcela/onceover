# Gate report

## TL;DR

Latest change `da2ae87` (2026-12-21), Merge pull request #541 from fcela/fix/498-missing-values-differ: compared with `b2061f0`, 0 total metrics better, 0 worse, 5 worse and accepted.

| measure | latest (`da2ae87`) | previous (`b2061f0`) | first recorded (`1618886`) |
|---|---:|---:|---:|
| Must-tier reference facts stated in the 4,000-character digest | 15 of 19 (unchanged) | 15 of 19 | 7 of 11 |
| Must-tier reference facts stated in the 4,000-character digest, target mode | 17 of 19 (unchanged) | 17 of 19 | 7 of 11 |
| Should-tier reference facts stated in the 4,000-character digest | 33 of 45 (unchanged) | 33 of 45 | 7 of 12 |
| Should-tier reference facts stated in the 4,000-character digest, target mode | 20 of 45 (unchanged) | 20 of 45 | 8 of 12 |
| Planted structures stated in the 4,000-character digest | 60 (unchanged) | 60 | 20 |
| Facts repeated in the 4,000-character digest | 0 (unchanged) | 0 | 4 |
| Facts repeated in the 4,000-character digest, target mode | 0 (unchanged) | 0 | 3 |
| Relationship statements in the 4,000-character digest of shuffled tables (all false by construction) | 4 (unchanged) | 4 | 136 |
| Statements that fail verification against the data | 0 (unchanged) | 0 | 0 |

Biggest improvements: none.
Biggest regressions: none.
Accepted regressions: invariance row shuffle 11 → 15 (Issue #374 step 4: the predictive screen's holdout and fold splits are now seeded from each target column's value histogram instead of its position, so reordering or renaming columns no longer changes the models (invariance.reverse 191 -> 87, rename 0 -> 0, total 319 -> 238). Adding a column or shuffling rows still moves the drivers each model names above 5% of gain; the new seeds draw a different realization of that pre-existing instability. Record: docs/benchmarks/2026-11-18-identity-order.md.); facts changed by layout 94 → 100 (Issue #549: the adventureworks entry above (+2) and absenteeism-at-work row_shuffle 2 -> 6, where the fan-spread statement moves the last report slots and row order moves which statements fill them; the row_shuffle total stays under its existing ceiling. The adventureworks part goes once the axis no longer depends on column position.); invariance reverse 47 → 49 (Issue #549: the adventureworks entry above (+2, the time-axis rule); no other dataset's reverse-order count moves. This entry goes once the axis no longer depends on column position.)

Hard lines: none breached — no statement failed or errored in verification, and no must-tier reference fact was lost from the 4,000-character digest.

79 change(s) recorded. Latest: `da2ae87` (2026-12-21), onceover 0.1.15, seeds [0].

Each row is one change on main, newest first. A value is followed, in parentheses, by its movement against the change before it, with `better` or `worse` when the metric has a direction. Seconds are compared only between rows produced on the same platform.

## Headline metrics

- **planted found in 4k digest**: known structures injected into real tables that the 4,000-character digest states (higher is better).
- **must statements in 4k digest**: hand-written reference statements of tier must that the digest states, default mode (higher is better).
- **must statements in 4k digest, target mode**: the same count with the dataset's target designated (higher is better).
- **restatements in the full report**: findings matching a must_not reference statement (restated structure, statistics carrying no information), full report, default mode (lower is better).
- **statements on shuffled tables (4k digest)**: relationship statements in the digest of a table whose columns were shuffled independently, where no relationship exists (lower is better).
- **facts changed by layout**: stated facts lost or gained when columns are reordered, rows shuffled, columns renamed, a noise column added, or a column rescaled (lower is better).
- **repeated facts in 4k digest**: digest lines that restate the columns and relation of an earlier line (lower is better).
- **statement mismatches**: statements whose recount against the data disagrees with the report (lower is better).
- **profile seconds**: summed median profile time (lower is better).

| date | commit | change | planted found in 4k digest | must statements in 4k digest | must statements in 4k digest, target mode | restatements in the full report | statements on shuffled tables (4k digest) | facts changed by layout | repeated facts in 4k digest | statement mismatches | profile seconds |
|---|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 2026-12-21 | `da2ae87` | Merge pull request #541 from fcela/fix/498-missing-values-differ | 60 | 15 | 17 | 0 | 4 | 100 (+6, worse) | 0 | 0 | 10.438 |
| 2026-12-21 | `b2061f0` | Merge pull request #593 from fcela/fix/589-panel-static-and-spike-runs | 60 | 15 | 17 | 0 | 4 | 94 | 0 | 0 | 8.203 (-4.802, better) |
| 2026-12-21 | `b601dee` | Merge pull request #594 from fcela/fix/selection-continuity | 60 | 15 | 17 | 0 | 4 | 94 (-14, better) | 0 | 0 | 13.005 (+1.777) |
| 2026-12-20 | `ca2ce1a` | Merge pull request #592 from fcela/fix/590-multitable-brief-and-guide | 60 | 15 | 17 | 0 | 4 | 108 | 0 | 0 | 11.228 (-2.387) |
| 2026-12-20 | `f70ec23` | Merge pull request #571 from fcela/fix/558-prevalent-spells | 60 (+1, better) | 15 | 17 | 0 | 4 | 108 | 0 | 0 | 13.615 (+0.063) |
| 2026-12-20 | `d84a149` | Merge pull request #526 from fcela/fix/501-contrast-interaction | 59 | 15 | 17 | 0 | 4 | 108 | 0 | 0 | 13.552 (+4.821, worse) |
| 2026-12-20 | `c0978f8` | Merge pull request #567 from fcela/fix/561-stage-migration | 59 | 15 | 17 | 0 | 4 | 108 | 0 | 0 | 8.731 (-1.297) |
| 2026-12-20 | `1e44f8b` | Merge pull request #583 from fcela/fix/docs-dependence-measures-stati… | 59 | 15 | 17 | 0 | 4 | 108 | 0 | 0 | 10.028 |
| 2026-12-20 | `5bdd59d` | Merge pull request #574 from fcela/fix/570-contrast-hint | 59 | 15 | 17 | 0 | 4 | 108 | 0 | 0 | 10.172 (+0.106) |
| 2026-12-20 | `d5d5ed7` | Merge pull request #552 from fcela/fix/529-selected-outcome | 59 | 15 | 17 | 0 | 4 | 108 (-10, better) | 0 | 0 | 10.066 |
| 2026-12-20 | `1c6dd3a` | Merge pull request #534 from fcela/fix/ci-followup-loop | 59 | 15 | 17 | 0 | 4 | 118 | 0 | 0 | 11.016 |
| 2026-12-19 | `4a36150` | Merge pull request #527 from fcela/fix/509-delayed-outcome | 59 | 15 | 17 | 0 | 4 | 118 | 0 | 0 | 9.802 |
| 2026-12-19 | `3eb40b0` | Merge pull request #513 from fcela/fix/502-diff-shift | 59 | 15 | 17 | 0 | 4 | 118 | 0 | 0 | 9.269 (-4.015, better) |
| 2026-12-19 | `5a3edb2` | Merge pull request #511 from fcela/fix/495-sentinel-zero-rule | 59 | 15 | 17 | 0 | 4 | 118 | 0 | 0 | 13.284 |
| 2026-12-18 | `8316ec6` | Merge pull request #497 from fcela/fix/492-profile-many-fanout | 59 | 15 | 17 | 0 | 4 | 118 | 0 | 0 | 9.791 |
| 2026-12-18 | `be38461` | Merge pull request #490 from fcela/fix/489-coverage-summary | 59 | 15 | 17 | 0 | 4 | 118 | 0 | 0 | 13.238 |
| 2026-12-18 | `45b3458` | Merge pull request #486 from fcela/docs/guide-call-shapes | 59 | 15 | 17 | 0 | 4 | 118 | 0 | 0 | 9.718 (-0.173) |
| 2026-12-14 | `96a4ceb` | Prepare onceover 0.1.15 | 59 | 15 | 17 | 0 | 4 | 118 | 0 | 0 | 9.891 |
| 2026-12-13 | `5933f9c` | Merge pull request #485 from fcela/perf/modal-diff-sort | 59 | 15 | 17 | 0 | 4 | 118 | 0 | 0 | 13.251 (+2.652, worse) |
| 2026-12-13 | `27eaf2c` | Merge pull request #484 from fcela/release/0.1.14 | 59 | 15 | 17 | 0 | 4 | 118 | 0 | 0 | 10.599 |
| 2026-12-13 | `afe0a5b` | Merge pull request #483 from fcela/feat/482-shape-evidence | 59 | 15 | 17 | 0 | 4 | 118 | 0 | 0 | 9.743 (-0.108) |
| 2026-12-06 | `b725581` | feat(kumo): port pure-Rust EpICL / KumoEpi, update docs, and release … | 59 | 15 | 17 | 0 | 4 | 118 | 0 | 0 | 9.851 |
| 2026-12-06 | `12e6c15` | chore(kumo): release onceover-kumo 0.1.4 | 59 | 15 | 17 | 0 | 4 | 118 | 0 | 0 | 8.32 |
| 2026-12-05 | `d13f3c9` | feat(kumo): add DgpSpec.to_mboostrs_stages() for staged boosting pipe… | 59 | 15 | 17 | 0 | 4 | 118 | 0 | 0 | 9.652 (-0.332) |
| 2026-12-04 | `fce3712` | docs(book): fix CI Pages build for Kumo DGP chapter, hide MyST badge,… | 59 | 15 | 17 | 0 | 4 | 118 | 0 | 0 | 9.984 (+0.251) |
| 2026-12-04 | `cd952d0` | feat(kumo): add pure-Rust discover_dgp_spec and DGP specification met… | 59 | 15 | 17 | 0 | 4 | 118 | 0 | 0 | 9.733 (+0.006) |
| 2026-12-04 | `2a197c7` | Add native Rust Kumo causal discovery, experimental design, and relea… | 59 | 15 | 17 | 0 | 4 | 118 | 0 | 0 | 9.727 |
| 2026-12-04 | `2619eb9` | Merge pull request #481 from fcela/feat/trajectory-slices | 59 | 15 | 17 | 0 | 4 | 118 | 0 | 0 | 11.403 |
| 2026-12-03 | `9f32c23` | Merge pull request #480 from fcela/feat/kumo-reference-classification | 59 | 15 | 17 | 0 | 4 | 118 | 0 | 0 | 9.856 |
| 2026-12-03 | `7c4a186` | Merge pull request #478 from fcela/fix/kumo-cpu-threading | 59 | 15 | 17 | 0 | 4 | 118 | 0 | 0 | 13.146 |
| 2026-12-03 | `797f183` | Merge pull request #479 from fcela/feat/kumo-predict | 59 | 15 | 17 | 0 | 4 | 118 | 0 | 0 | 9.794 |
| 2026-12-02 | `56a32c8` | Clarify Kumo inference and Hugging Face mirrors | 59 | 15 | 17 | 0 | 4 | 118 | 0 | 0 | 13.608 (+0.218) |
| 2026-12-02 | `85b1ead` | Merge pull request #477 from fcela/release/kumo-v0.1.0 | 59 | 15 | 17 | 0 | 4 | 118 | 0 | 0 | 13.39 |
| 2026-11-24 | `0320a87` | Release 0.1.10 with distribution slices | 59 | 15 | 17 | 0 | 4 | 118 | 0 | 0 | 9.664 |
| 2026-11-23 | `8d135c1` | Merge pull request #476 from fcela/release/0.1.9 | 59 | 15 | 17 | 0 | 4 | 118 | 0 | 0 | 8.274 (+0.04) |
| 2026-11-23 | `f494748` | Merge pull request #475 from fcela/fix/adversarial-shootout | 59 | 15 | 17 | 0 | 4 | 118 | 0 | 0 | 8.234 |
| 2026-11-22 | `c1acd5f` | Merge pull request #465 from fcela/release/0.1.8 | 59 | 15 | 17 | 0 | 4 (-17, better) | 118 (-12, better) | 0 | 0 | 9.99 |
| 2026-11-18 | `a0527ef` | Release 0.1.7 with hierarchical entity peers | 59 | 15 | 17 | 0 | 21 | 130 | 0 | 0 | 17.049 (+0.176) |
| 2026-11-18 | `ad88088` | Merge pull request #459 from fcela/feat/448-weighted-joint-fingerprin… | 59 | 15 | 17 | 0 | 21 | 130 | 0 | 0 | 16.873 |
| 2026-11-18 | `84d830f` | Merge pull request #458 from fcela/feat/448-fingerprint-drift | 59 | 15 | 17 | 0 | 21 | 130 | 0 | 0 | 15.512 |
| 2026-11-18 | `0b47836` | Merge pull request #457 from fcela/feat/448-entity-fingerprints | 59 | 15 | 17 | 0 | 21 | 130 | 0 | 0 | 20.491 (+3.615, worse) |
| 2026-11-18 | `c22795b` | Merge pull request #456 from fcela/feat/448-entity-fixtures | 59 | 15 | 17 | 0 | 21 | 130 | 0 | 0 | 16.876 |
| 2026-11-18 | `cb5da2f` | Merge pull request #454 from fcela/feat/449-frame-spec-resolve | 59 | 15 | 17 | 0 | 21 | 130 | 0 | 0 | 15.419 (-0.297) |
| 2026-11-18 | `c20279a` | Merge pull request #453 from fcela/fix/five-immediate-priorities | 59 (+1, better) | 15 | 17 | 0 | 21 (-1, better) | 130 (-109, better) | 0 | 0 | 15.716 (+4.849, worse) |
| 2026-11-18 | `e495b4c` | Merge pull request #452 from fcela/fix/446-defaults-framing | 58 | 15 | 17 | 0 | 22 | 239 (-1, better) | 0 | 0 | 10.867 (+0.077) |
| 2026-11-18 | `3e45788` | Merge pull request #451 from fcela/fix/446-shared-basis | 58 | 15 | 17 | 0 | 22 | 240 | 0 | 0 | 10.79 (-0.093) |
| 2026-11-18 | `df24a40` | Merge pull request #447 from fcela/docs/381-capability-map | 58 | 15 | 17 | 0 | 22 | 240 | 0 | 0 | 10.883 (+0.037) |
| 2026-11-18 | `79208eb` | State how targets move, give models the calendar, drop vacuous and mi… | 58 (+1, better) | 15 (-1, worse) | 17 | 0 | 22 | 240 (+10, worse) | 0 | 0 | 10.846 (+0.026) |
| 2026-11-18 | `e3a2c9c` | Merge pull request #444 from fcela/fix/374-steps-3-5 | 57 (+1, better) | 16 | 17 | 0 (-22, better) | 22 (-24, better) | 230 (-85, better) | 0 | 0 | 10.82 |
| 2026-11-18 | `4a18255` | Merge pull request #443 from fcela/fix/363-sample-caps | 56 | 16 | 17 | 22 | 46 | 315 (-19, better) | 0 | 0 | 10.53 |
| 2026-11-18 | `7cc00d4` | Merge pull request #380 from fcela/fix/374-derived-basis | 56 | 16 | 17 | 22 (-59, better) | 46 (-2, better) | 334 (-3, better) | 0 | 0 | 9.663 (-1.089) |
| 2026-11-18 | `de041e2` | Merge pull request #385 from fcela/fix/378-residual-trend | 56 | 16 | 17 | 81 | 48 | 337 | 0 | 0 | 10.752 (-0.198) |
| 2026-11-17 | `114fff6` | Merge pull request #379 from fcela/docs/book-currency-2026-11-17 | 56 | 16 | 17 | 81 | 48 | 337 (+1, worse) | 0 | 0 | 10.95 |
| 2026-11-17 | `11dfa8e` | Merge pull request #377 from fcela/fix/343-cap-key-registry-guard | 56 | 16 | 17 | 81 | 48 | 336 | 0 | 0 | 11.688 (+0.186) |
| 2026-11-17 | `94f381b` | Merge pull request #376 from fcela/fix/views-deep-look | 56 | 16 | 17 | 81 | 48 | 336 | 0 | 0 | 11.502 (-3.447, better) |
| 2026-11-17 | `227d742` | Merge pull request #375 from fcela/gate/374-precision | 56 | 16 | 17 | 81 | 48 | 336 | 0 | 0 | 14.949 |
| 2026-11-17 | `3ea33b1` | Merge pull request #370 from fcela/fix/audit-followups-2026-11-17 | 56 | 16 | 17 | - | 48 | 336 | 0 | 0 | 10.8 |
| 2026-11-17 | `3889755` | Merge pull request #367 from fcela/feat/310-pointed-mode | 56 (+1, better) | 16 | 17 (+1, better) | - | 48 | 336 | 0 | 0 | 11.762 (-3.144, better) |
| 2026-11-17 | `34718c6` | Merge pull request #369 from fcela/fix/365-views-integrity | 55 | 16 | 16 | - | 48 | 336 | 0 | 0 | 14.906 |
| 2026-11-17 | `a7994e0` | Merge pull request #368 from fcela/fix/365-exact-decimals | 55 | 16 | 16 | - | 48 | 336 | 0 | 0 | 10.86 |
| 2026-11-17 | `3c2db24` | Merge pull request #366 from fcela/fix/365-fk-chance | 55 | 16 | 16 | - | 48 | 336 | 0 | 0 | 11.494 |
| 2026-11-17 | `7d27ac8` | Merge pull request #355 from fcela/docs/347-action-value | 55 | 16 | 16 | - | 48 | 336 | 0 | 0 | 10.75 |
| 2026-11-17 | `260b1c4` | Merge pull request #354 from fcela/docs/353-finding-value | 55 | 16 | 16 | - | 48 | 336 | 0 | 0 | 8.36 |
| 2026-11-17 | `526507a` | Merge pull request #358 from fcela/fix/ci-history-job | 55 | 16 | 16 | - | 48 | 336 | 0 | 0 | 10.716 (-0.13) |
| 2026-11-17 | `d057860` | Merge pull request #357 from fcela/release/0.1.6-prep | 55 | 16 | 16 | - | 48 | 336 | 0 | 0 | 10.846 |
| 2026-11-17 | `39741ac` | Merge pull request #356 from fcela/docs/audit-2026-11-17 | 55 | 16 | 16 | - | 48 | 336 | 0 | 0 | 14.337 (+4.168, worse) |
| 2026-11-17 | `52ed9d4` | Merge pull request #351 from fcela/feat/348-uci-expansion | 55 | 16 | 16 | - | 48 | 336 | 0 | 0 | 10.169 (+0.131) |
| 2026-11-17 | `cec0278` | Merge pull request #352 from fcela/docs/347-interestingness-study | 55 | 16 | 16 | - | 48 | 336 | 0 | 0 | 10.038 |
| 2026-11-17 | `eef295a` | Merge pull request #350 from fcela/feat/329-weighted-concentration | 55 (+8, better) | 16 | 16 | - | 48 (+1, worse) | 336 (+2, worse) | 0 | 0 | 10.723 (+0.239) |
| 2026-11-17 | `610812e` | Merge pull request #345 from fcela/feat/gate-concentration | 47 | 16 (+1, better) | 16 (+1, better) | - | 47 | 334 (-5, better) | 0 | 0 | 10.484 |
| 2026-11-16 | `956aa92` | Merge pull request #344 from fcela/feat/317-findings-generation | 47 | 15 | 15 | - | 47 | 339 | 0 | 0 | 10.433 |
| 2026-11-16 | `ce38fe6` | Merge pull request #339 from fcela/fix/317-axis-gated-breaks | 47 (+1, better) | 15 (+1, better) | 15 | - | 47 (-26, better) | 339 (-107, better) | 0 | 0 | 10.511 |
| 2026-11-16 | `7612842` | Merge pull request #341 from fcela/audit/317-detector-audit | 46 (+17, better) | 14 (+4, better) | 15 (+4, better) | - | 73 (-5, better) | 446 (+16, worse) | 0 | 0 | 16.266 |
| 2026-11-16 | `40329ad` | Merge pull request #342 from fcela/fix/317-max-findings | 29 | 10 | 11 | - | 78 | 430 | 0 | 0 | 12.259 (-0.137) |
| 2026-11-16 | `064132d` | Merge pull request #334 from fcela/feat/317-digest-briefing | 29 (+9, better) | 10 (+3, better) | 11 (+4, better) | - | 78 (-58, better) | 430 (+22, worse) | 0 (-4, better) | 0 | 12.396 (+0.063) |
| 2026-11-16 | `2601a72` | Merge pull request #326 from fcela/feat/gate-report-tldr | 20 | 7 | 7 | - | 136 | 408 | 4 | 0 | 12.333 (+0.008) |
| 2026-11-15 | `daf7a79` | Merge pull request #324 from fcela/feat/315-corpus-targets | 20 | 7 | 7 | - | 136 | 408 | 4 | 0 | 12.325 |
| 2026-11-15 | `ca275fd` | Merge pull request #323 from fcela/feat/317-gate-history-report | 20 | 7 | 7 | - | 136 | 408 | 4 | 0 | 13.385 |
| 2026-11-15 | `1618886` | Merge pull request #320 from fcela/fix/295-agent-token-economy | 20 | 7 | 7 | - | 136 | 408 | 4 | 0 | 6.859 |

## Latest change: `da2ae87` Merge pull request #541 from fcela/fix/498-missing-values-differ

Compared with `b2061f0`: 0 total metrics better, 0 worse, 5 worse and accepted. Rows marked `total` sum the gated datasets; the other rows name one dataset.

### Better

None.

### Worse

None.

### Worse and accepted

| metric | where | before | after | change | reason |
|---|---|---:|---:|---:|---|
| invariance.reverse | total | 47 | 49 | +2 | Issue #549: the adventureworks entry above (+2, the time-axis rule); no other dataset's reverse-order count moves. This entry goes once the axis no longer depends on column position. |
| invariance.row_shuffle | total | 11 | 15 | +4 | Issue #374 step 4: the predictive screen's holdout and fold splits are now seeded from each target column's value histogram instead of its position, so reordering or renaming columns no longer changes the models (invariance.reverse 191 -> 87, rename 0 -> 0, total 319 -> 238). Adding a column or shuffling rows still moves the drivers each model names above 5% of gain; the new seeds draw a different realization of that pre-existing instability. Record: docs/benchmarks/2026-11-18-identity-order.md. |
| invariance.total | total | 94 | 100 | +6 | Issue #549: the adventureworks entry above (+2) and absenteeism-at-work row_shuffle 2 -> 6, where the fan-spread statement moves the last report slots and row order moves which statements fill them; the row_shuffle total stays under its existing ceiling. The adventureworks part goes once the axis no longer depends on column position. |
| redundancy.finding_permille_default | total | 16457 | 16456 | -1 | Issue #446 step 2: date_gaps joins the default set; its gap statements take report slots (adventureworks is at its 100-statement cap, so the planted customer_id sentinel moves out of the full report) and add short lines to digests. Record: docs/benchmarks/2026-11-18-defaults-framing.md. |
| redundancy.finding_permille_target | total | 9586 | 9584 | -2 | Issue #374 step 3: as the default-mode entry. Record: docs/benchmarks/2026-11-18-null-bars.md. Also: Issue #374 step 2: same as the default-mode entry. Record: docs/benchmarks/2026-11-18-derived-basis.md. |
| invariance.reverse | adventureworks | 23 | 25 | +2 | Issue #549: the fan-spread statement moves the last report slots, and on adventureworks they hold one of two equal rollups of currency_rate_id onto a date column (order_date or modified_date). Which one is demoted as scaffolding depends on which native date column becomes the time axis, and that is the first one in table order, so the reversed table keeps the other. The axis rule is the cause; this entry goes once the axis no longer depends on column position. |
| invariance.row_shuffle | absenteeism-at-work | 2 | 6 | +4 | Issue #374 insight follow-up: with vacuous exact dependencies no longer stated, Adult's report fills to its 100-statement cap with substantive candidates (hotspots, associations), so adding a noise column or shuffling rows moves statements across the cap boundary; driver lists also move with one more predictor. Record: docs/benchmarks/2026-11-18-insight-quality.md. |
| invariance.total | absenteeism-at-work | 18 | 22 | +4 | Issue #374 step 3: the row_shuffle change above. Record: docs/benchmarks/2026-11-18-null-bars.md. |
| invariance.total | adventureworks | 23 | 25 | +2 | Issue #549: the fan-spread statement moves the last report slots, and on adventureworks they hold one of two equal rollups of currency_rate_id onto a date column (order_date or modified_date). Which one is demoted as scaffolding depends on which native date column becomes the time axis, and that is the first one in table order, so the reversed table keeps the other. The axis rule is the cause; this entry goes once the axis no longer depends on column position. |
| redundancy.finding_permille_default | adult-census-income | 891 | 890 | -1 | Issue #374 insight follow-up: predictive claims gain a driver-profile clause and short noise tables lose their false finding lines (weighted_noise keeps none, which the per-mille share scores as 0). Record: docs/benchmarks/2026-11-18-insight-quality.md. |
| redundancy.finding_permille_target | adult-census-income | 880 | 878 | -2 | Issue #363 on the #374 step-2 base: the screen's larger fitting sample (5,000 to 50,000 rows) shifts which driver-level statements the selection keeps; the finding-line character share moves 880 -> 877. |

## Every total metric, last 8 changes

Oldest on the left. A value in a column is followed by its movement against the column before it.

| metric | reading | `1e44f8b` | `c0978f8` | `d84a149` | `f70ec23` | `ca2ce1a` | `b601dee` | `b2061f0` | `da2ae87` |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| planted.planted | information only | 76 | 76 | 76 | 76 | 76 | 76 | 76 | 76 |
| planted.found_full | higher is better | 61 | 61 | 61 | 61 | 61 | 61 | 61 | 61 |
| planted.found_4k | higher is better | 59 | 59 | 59 | 60 (+1, better) | 60 | 60 | 60 | 60 |
| planted.line_sum_4k | information only | 594 | 595 (+1) | 595 | 618 (+23) | 618 | 618 | 618 | 618 |
| permuted.false_full | lower is better | 7 | 7 | 7 | 7 | 7 | 7 | 7 | 7 |
| permuted.false_4k | lower is better | 4 | 4 | 4 | 4 | 4 | 4 | 4 | 4 |
| permuted.false_full_target | lower is better | 1 | 1 | 1 | 1 | 1 | 1 | 1 | 1 |
| permuted.false_4k_target | lower is better | 1 | 1 | 1 | 1 | 1 | 1 | 1 | 1 |
| permuted.findings_full | information only | 209 | 209 | 209 | 209 | 209 | 209 | 209 | 209 |
| invariance.reverse | lower is better | 63 | 63 | 63 | 63 | 63 | 47 (-16, better) | 47 | 49 (+2, worse) |
| invariance.row_shuffle | lower is better | 11 | 11 | 11 | 11 | 11 | 11 | 11 | 15 (+4, worse) |
| invariance.rename | lower is better | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| invariance.noise | lower is better | 33 | 33 | 33 | 33 | 33 | 35 (+2, worse) | 35 | 35 |
| invariance.scale | lower is better | 1 | 1 | 1 | 1 | 1 | 1 | 1 | 1 |
| invariance.total | lower is better | 108 | 108 | 108 | 108 | 108 | 94 (-14, better) | 94 | 100 (+6, worse) |
| reference.check_failed | lower is better | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| reference.must_total | information only | 19 | 19 | 19 | 19 | 19 | 19 | 19 | 19 |
| reference.must_4k_default | higher is better | 15 | 15 | 15 | 15 | 15 | 15 | 15 | 15 |
| reference.must_8k_default | higher is better | 16 | 16 | 16 | 16 | 16 | 16 | 16 | 16 |
| reference.must_full_default | higher is better | 17 | 17 | 17 | 17 | 17 | 17 | 17 | 17 |
| reference.must_4k_target | higher is better | 17 | 17 | 17 | 17 | 17 | 17 | 17 | 17 |
| reference.must_8k_target | higher is better | 17 | 17 | 17 | 17 | 17 | 17 | 17 | 17 |
| reference.must_full_target | higher is better | 17 | 17 | 17 | 17 | 17 | 17 | 17 | 17 |
| reference.should_total | information only | 45 | 45 | 45 | 45 | 45 | 45 | 45 | 45 |
| reference.should_4k_default | higher is better | 33 | 33 | 33 | 33 | 33 | 33 | 33 | 33 |
| reference.should_8k_default | higher is better | 36 | 36 | 36 | 36 | 36 | 36 | 36 | 36 |
| reference.should_full_default | higher is better | 36 | 36 | 36 | 36 | 36 | 36 | 36 | 36 |
| reference.should_4k_target | higher is better | 20 | 20 | 20 | 20 | 20 | 20 | 20 | 20 |
| reference.should_8k_target | higher is better | 22 | 22 | 22 | 22 | 22 | 22 | 22 | 22 |
| reference.should_full_target | higher is better | 23 | 23 | 23 | 23 | 23 | 23 | 23 | 23 |
| reference.must_not_total | information only | 9 | 9 | 9 | 9 | 9 | 9 | 9 | 9 |
| reference.must_not_4k_default | lower is better | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| reference.must_not_8k_default | lower is better | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| reference.must_not_full_default | lower is better | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| reference.must_not_4k_target | lower is better | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| reference.must_not_8k_target | lower is better | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| reference.must_not_full_target | lower is better | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| redundancy.repeated_default | lower is better | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| redundancy.finding_lines_default | information only | 255 | 256 (+1) | 256 | 255 (-1) | 255 | 254 (-1) | 255 (+1) | 256 (+1) |
| redundancy.finding_permille_default | higher is better | 16411 | 16413 (+2, better) | 16413 | 16412 (-1, worse) | 16412 | 16413 (+1, better) | 16457 (+44, better) | 16456 (-1, worse) |
| redundancy.long_decimals_default | lower is better | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| redundancy.repeated_target | lower is better | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| redundancy.finding_lines_target | information only | 179 | 180 (+1) | 180 | 178 (-2) | 178 | 178 | 177 (-1) | 176 (-1) |
| redundancy.finding_permille_target | higher is better | 9590 | 9597 (+7, better) | 9597 | 9587 (-10, worse) | 9587 | 9587 | 9586 (-1, worse) | 9584 (-2, worse) |
| redundancy.long_decimals_target | lower is better | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| truth.mismatch | lower is better | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| truth.error | lower is better | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| truth.ok | information only | 1099 | 1099 | 1099 | 1087 (-12) | 1087 | 1221 (+134) | 1223 (+2) | 1216 (-7) |
| truth.not_checkable | information only | 1231 | 1231 | 1231 | 1234 (+3) | 1234 | 1266 (+32) | 1254 (-12) | 1257 (+3) |
| cost.profile_seconds | lower is better | 10.028 | 8.731 (-1.297) | 13.552 (+4.821, worse) | 13.615 (+0.063) | 11.228 (-2.387) | 13.005 (+1.777) | 8.203 (-4.802, better) | 10.438 |
| cost.json_chars | information only | 3604479 | 3604079 (-400) | 3604079 | 3605799 (+1720) | 3605799 | 3759078 (+153279) | 3745766 (-13312) | 3756203 (+10437) |
| cost.findings | information only | 1043 | 1043 | 1043 | 1042 (-1) | 1042 | 1118 (+76) | 1108 (-10) | 1110 (+2) |
| weighted.must_total | information only | 4 | 4 | 4 | 4 | 4 | 4 | 4 | 4 |
| weighted.must_4k | higher is better | 3 | 3 | 3 | 3 | 3 | 3 | 3 | 3 |
| weighted.must_8k | higher is better | 3 | 3 | 3 | 3 | 3 | 3 | 3 | 3 |
| weighted.must_full | higher is better | 4 | 4 | 4 | 4 | 4 | 4 | 4 | 4 |
| weighted.should_total | information only | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| weighted.should_4k | higher is better | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| weighted.should_8k | higher is better | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| weighted.should_full | higher is better | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| weighted.weighted_findings | information only | 19 | 19 | 19 | 19 | 19 | 20 (+1) | 20 | 20 |

## Latest scorecard per dataset

| dataset | kind | planted found in 4k digest | must statements in 4k digest | must statements in 4k digest, target mode | restatements in the full report | statements on shuffled tables (4k digest) | facts changed by layout | repeated facts in 4k digest | statement mismatches | profile seconds |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| adult-census-income | tabular, mixed types | 5 | 4 | 4 | 0 | 0 | 4 | 0 | 0 | 1.457 |
| bank-marketing | tabular, mixed types | 4 | 1 | 2 | 0 | 0 | 10 | 0 | 0 | 1.813 |
| abalone | tabular, correlated measures | 5 | 3 | 3 | 0 | 0 | 0 | 0 | 0 | 0.119 |
| bike-sharing-hourly | hourly series with calendar columns | 4 | 2 | 2 | 0 | 0 | 0 | 0 | 0 | 0.749 |
| metro-interstate-traffic | hourly time series | 5 | - | - | - | 0 | 3 | 0 | 0 | 1.477 |
| thyroid | clinical, many flags and missing values | 1 | - | - | - | 0 | 1 | 0 | 0 | 0.413 |
| absenteeism-at-work | small business table | 3 | - | - | - | 0 | 22 | 0 | 0 | 0.148 |
| hospital-dha | wide numeric, 64 columns | 4 | - | - | - | 0 | 6 | 0 | 0 | 0.606 |
| congressional-voting | categorical votes | 1 | - | - | - | 1 | 13 | 0 | 0 | 0.046 |
| adventureworks | sales orders | 0 | - | - | - | 3 | 25 | 0 | 0 | 1.76 |
| nab-nyc-taxi | single time series | 3 | - | - | - | 0 | 0 | 0 | 0 | 0.069 |
| state-unemployment | wide time series, one column per state | 0 | - | - | - | 0 | 6 | 0 | 0 | 1.142 |
| state-unemployment-long | panel, long form | 0 | 1 | 1 | 0 | 0 | 0 | 0 | 0 | 0.105 |
| south-german-credit (held out) | credit table | 5 | 0 | 0 | 0 | 1 | 6 | 0 | 0 | 0.125 |
| soybean (held out) | categorical agronomy table | 0 | - | - | - | 2 | 33 | 0 | 0 | 0.204 |
| lace-satellites (held out) | satellite catalogue | 1 | - | - | - | 4 | 12 | 0 | 0 | 0.208 |
| sec-edgar-company-facts (held out) | event log, filing events | 2 | 3 | 3 | 0 | 2 | 30 | 0 | 0 | 0.397 |
| gse15258-expression (held out) | wide table, 86 samples x 5,006 columns | - | 1 | 1 | 0 | - | - | - | - | - |
| column_order_stress | generated numeric battery, latent factors | 0 | 0 | 0 | 0 | 0 | 7 | 0 | 0 | 0.169 |
| planted_mix | generated application records with plants | 4 | 2 | 3 | 0 | 0 | 1 | 0 | 0 | 0.148 |
| daily_regime_break | generated daily series, planted breaks | 4 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0.028 |
| dominant_driver | generated listings, numeric target | 5 | 2 | 2 | 0 | 0 | 1 | 0 | 0 | 0.099 |
| daily_level_collapse | generated daily series, planted sustained collapse | 4 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0.017 |
| marginal_ranges (held out) | generated range battery | 0 | 0 | 0 | 0 | 0 | 1 | 0 | 0 | 0.049 |
| messy_intake (held out) | generated messy intake records | 1 | 1 | 0 | 0 | 0 | 1 | 0 | 0 | 0.012 |
| weighted_noise | generated control: independent noise weight | 4 | - | - | - | 0 | 0 | 0 | 0 | 0.044 |
| weighted_large_cell | generated control: merely large cell | 4 | - | - | - | 0 | 1 | 0 | 0 | 0.029 |

## Held-out datasets

These datasets are scored and left out of the pass/fail comparison. A gain on the gated datasets that these do not share points to tuning on the gated datasets.

| date | commit | change | planted found in 4k digest | must statements in 4k digest | must statements in 4k digest, target mode | restatements in the full report | statements on shuffled tables (4k digest) | facts changed by layout | repeated facts in 4k digest | statement mismatches | profile seconds |
|---|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 2026-12-21 | `da2ae87` | Merge pull request #541 from fcela/fix/498-missing-values-differ | 9 | 5 | 4 | 0 | 9 | 83 | 0 | 0 | 0.995 |
| 2026-12-21 | `b2061f0` | Merge pull request #593 from fcela/fix/589-panel-static-and-spike-runs | 9 | 5 | 4 | 0 | 9 | 83 (-2, better) | 0 | 0 | 0.755 (-0.483) |
| 2026-12-21 | `b601dee` | Merge pull request #594 from fcela/fix/selection-continuity | 9 | 5 | 4 | 0 | 9 | 85 (+2, worse) | 0 | 0 | 1.238 (+0.2) |
| 2026-12-20 | `ca2ce1a` | Merge pull request #592 from fcela/fix/590-multitable-brief-and-guide | 9 | 5 | 4 | 0 | 9 | 83 | 0 | 0 | 1.038 (-0.27) |
| 2026-12-20 | `f70ec23` | Merge pull request #571 from fcela/fix/558-prevalent-spells | 9 | 5 | 4 | 0 | 9 | 83 | 0 | 0 | 1.308 (+0.033) |
| 2026-12-20 | `d84a149` | Merge pull request #526 from fcela/fix/501-contrast-interaction | 9 | 5 | 4 | 0 | 9 | 83 | 0 | 0 | 1.275 (+0.447) |
| 2026-12-20 | `c0978f8` | Merge pull request #567 from fcela/fix/561-stage-migration | 9 | 5 | 4 | 0 | 9 | 83 | 0 | 0 | 0.828 (-0.137) |
| 2026-12-20 | `1e44f8b` | Merge pull request #583 from fcela/fix/docs-dependence-measures-stati… | 9 | 5 | 4 | 0 | 9 | 83 | 0 | 0 | 0.965 |
| 2026-12-20 | `5bdd59d` | Merge pull request #574 from fcela/fix/570-contrast-hint | 9 | 5 | 4 | 0 | 9 | 83 | 0 | 0 | 0.982 (+0.003) |
| 2026-12-20 | `d5d5ed7` | Merge pull request #552 from fcela/fix/529-selected-outcome | 9 | 5 | 4 | 0 | 9 | 83 (-4, better) | 0 | 0 | 0.979 |
| 2026-12-20 | `1c6dd3a` | Merge pull request #534 from fcela/fix/ci-followup-loop | 9 | 5 | 4 | 0 | 9 | 87 | 0 | 0 | 1.005 |
| 2026-12-19 | `4a36150` | Merge pull request #527 from fcela/fix/509-delayed-outcome | 9 | 5 | 4 | 0 | 9 | 87 | 0 | 0 | 0.942 |
| 2026-12-19 | `3eb40b0` | Merge pull request #513 from fcela/fix/502-diff-shift | 9 | 5 | 4 | 0 | 9 | 87 | 0 | 0 | 0.869 (-0.36) |
| 2026-12-19 | `5a3edb2` | Merge pull request #511 from fcela/fix/495-sentinel-zero-rule | 9 | 5 | 4 | 0 | 9 | 87 | 0 | 0 | 1.229 |
| 2026-12-18 | `8316ec6` | Merge pull request #497 from fcela/fix/492-profile-many-fanout | 9 | 5 | 4 | 0 | 9 | 87 | 0 | 0 | 0.943 |
| 2026-12-18 | `be38461` | Merge pull request #490 from fcela/fix/489-coverage-summary | 9 | 5 | 4 | 0 | 9 | 87 | 0 | 0 | 1.231 |
| 2026-12-18 | `45b3458` | Merge pull request #486 from fcela/docs/guide-call-shapes | 9 | 5 | 4 | 0 | 9 | 87 | 0 | 0 | 0.944 (-0.001) |
| 2026-12-14 | `96a4ceb` | Prepare onceover 0.1.15 | 9 | 5 | 4 | 0 | 9 | 87 | 0 | 0 | 0.945 |
| 2026-12-13 | `5933f9c` | Merge pull request #485 from fcela/perf/modal-diff-sort | 9 | 5 | 4 | 0 | 9 | 87 | 0 | 0 | 1.269 (+0.287) |
| 2026-12-13 | `27eaf2c` | Merge pull request #484 from fcela/release/0.1.14 | 9 | 5 | 4 | 0 | 9 | 87 | 0 | 0 | 0.982 |
| 2026-12-13 | `afe0a5b` | Merge pull request #483 from fcela/feat/482-shape-evidence | 9 | 5 | 4 | 0 | 9 | 87 | 0 | 0 | 0.941 (+0.001) |
| 2026-12-06 | `b725581` | feat(kumo): port pure-Rust EpICL / KumoEpi, update docs, and release … | 9 | 5 | 4 | 0 | 9 | 87 | 0 | 0 | 0.94 |
| 2026-12-06 | `12e6c15` | chore(kumo): release onceover-kumo 0.1.4 | 9 | 5 | 4 | 0 | 9 | 87 | 0 | 0 | 0.781 |
| 2026-12-05 | `d13f3c9` | feat(kumo): add DgpSpec.to_mboostrs_stages() for staged boosting pipe… | 9 | 5 | 4 | 0 | 9 | 87 | 0 | 0 | 0.947 (-0.024) |
| 2026-12-04 | `fce3712` | docs(book): fix CI Pages build for Kumo DGP chapter, hide MyST badge,… | 9 | 5 | 4 | 0 | 9 | 87 | 0 | 0 | 0.971 (+0.022) |
| 2026-12-04 | `cd952d0` | feat(kumo): add pure-Rust discover_dgp_spec and DGP specification met… | 9 | 5 | 4 | 0 | 9 | 87 | 0 | 0 | 0.949 (+0.006) |
| 2026-12-04 | `2a197c7` | Add native Rust Kumo causal discovery, experimental design, and relea… | 9 | 5 | 4 | 0 | 9 | 87 | 0 | 0 | 0.943 |
| 2026-12-04 | `2619eb9` | Merge pull request #481 from fcela/feat/trajectory-slices | 9 | 5 | 4 | 0 | 9 | 87 | 0 | 0 | 1.062 |
| 2026-12-03 | `9f32c23` | Merge pull request #480 from fcela/feat/kumo-reference-classification | 9 | 5 | 4 | 0 | 9 | 87 | 0 | 0 | 0.945 |
| 2026-12-03 | `7c4a186` | Merge pull request #478 from fcela/fix/kumo-cpu-threading | 9 | 5 | 4 | 0 | 9 | 87 | 0 | 0 | 1.238 |
| 2026-12-03 | `797f183` | Merge pull request #479 from fcela/feat/kumo-predict | 9 | 5 | 4 | 0 | 9 | 87 | 0 | 0 | 0.944 |
| 2026-12-02 | `56a32c8` | Clarify Kumo inference and Hugging Face mirrors | 9 | 5 | 4 | 0 | 9 | 87 | 0 | 0 | 1.258 (+0.006) |
| 2026-12-02 | `85b1ead` | Merge pull request #477 from fcela/release/kumo-v0.1.0 | 9 | 5 | 4 | 0 | 9 | 87 | 0 | 0 | 1.252 |
| 2026-11-24 | `0320a87` | Release 0.1.10 with distribution slices | 9 | 5 | 4 | 0 | 9 | 87 | 0 | 0 | 0.94 |
| 2026-11-23 | `8d135c1` | Merge pull request #476 from fcela/release/0.1.9 | 9 | 5 | 4 | 0 | 9 | 87 | 0 | 0 | 0.769 |
| 2026-11-23 | `f494748` | Merge pull request #475 from fcela/fix/adversarial-shootout | 9 | 5 | 4 | 0 | 9 | 87 | 0 | 0 | 0.769 |
| 2026-11-22 | `c1acd5f` | Merge pull request #465 from fcela/release/0.1.8 | 9 | 5 (+1, better) | 4 (+1, better) | 0 | 9 (-1, better) | 87 | 0 | 0 | 0.952 |
| 2026-11-18 | `a0527ef` | Release 0.1.7 with hierarchical entity peers | 9 | 4 | 3 | 0 | 10 | 87 | 0 | 0 | 1.305 (+0.005) |
| 2026-11-18 | `ad88088` | Merge pull request #459 from fcela/feat/448-weighted-joint-fingerprin… | 9 | 4 | 3 | 0 | 10 | 87 | 0 | 0 | 1.3 |
| 2026-11-18 | `84d830f` | Merge pull request #458 from fcela/feat/448-fingerprint-drift | 9 | 4 | 3 | 0 | 10 | 87 | 0 | 0 | 1.23 |
| 2026-11-18 | `0b47836` | Merge pull request #457 from fcela/feat/448-entity-fingerprints | 9 | 4 | 3 | 0 | 10 | 87 | 0 | 0 | 1.617 (+0.318) |
| 2026-11-18 | `c22795b` | Merge pull request #456 from fcela/feat/448-entity-fixtures | 9 | 4 | 3 | 0 | 10 | 87 | 0 | 0 | 1.299 |
| 2026-11-18 | `cb5da2f` | Merge pull request #454 from fcela/feat/449-frame-spec-resolve | 9 | 4 | 3 | 0 | 10 | 87 | 0 | 0 | 1.222 (-0.011) |
| 2026-11-18 | `c20279a` | Merge pull request #453 from fcela/fix/five-immediate-priorities | 9 | 4 | 3 | 0 | 10 (+2, worse) | 87 (-51, better) | 0 | 0 | 1.233 (+0.307) |
| 2026-11-18 | `e495b4c` | Merge pull request #452 from fcela/fix/446-defaults-framing | 9 | 4 | 3 | 0 | 8 | 138 (-1, better) | 0 | 0 | 0.926 (+0.012) |
| 2026-11-18 | `3e45788` | Merge pull request #451 from fcela/fix/446-shared-basis | 9 | 4 | 3 | 0 | 8 | 139 | 0 | 0 | 0.914 (-0.01) |
| 2026-11-18 | `df24a40` | Merge pull request #447 from fcela/docs/381-capability-map | 9 | 4 | 3 | 0 | 8 | 139 | 0 | 0 | 0.924 (+0.008) |
| 2026-11-18 | `79208eb` | State how targets move, give models the calendar, drop vacuous and mi… | 9 | 4 | 3 | 0 | 8 (+1, worse) | 139 (+19, worse) | 0 | 0 | 0.916 (+0.017) |
| 2026-11-18 | `e3a2c9c` | Merge pull request #444 from fcela/fix/374-steps-3-5 | 9 (+2, better) | 4 | 3 | 0 | 7 (-9, better) | 120 (-31, better) | 0 | 0 | 0.899 |
| 2026-11-18 | `4a18255` | Merge pull request #443 from fcela/fix/363-sample-caps | 7 | 4 | 3 | 0 | 16 | 151 (-2, better) | 0 | 0 | 0.834 |
| 2026-11-18 | `7cc00d4` | Merge pull request #380 from fcela/fix/374-derived-basis | 7 | 4 | 3 | 0 | 16 (+1, worse) | 153 (-15, better) | 0 | 0 | 0.827 (-0.064) |
| 2026-11-18 | `de041e2` | Merge pull request #385 from fcela/fix/378-residual-trend | 7 | 4 | 3 | 0 | 15 | 168 | 0 | 0 | 0.891 (-0.01) |
| 2026-11-17 | `114fff6` | Merge pull request #379 from fcela/docs/book-currency-2026-11-17 | 7 | 4 | 3 | 0 | 15 | 168 (+2, worse) | 0 | 0 | 0.901 |
| 2026-11-17 | `11dfa8e` | Merge pull request #377 from fcela/fix/343-cap-key-registry-guard | 7 | 4 | 3 | 0 | 15 | 166 | 0 | 0 | 0.932 (-0.005) |
| 2026-11-17 | `94f381b` | Merge pull request #376 from fcela/fix/views-deep-look | 7 | 4 | 3 | 0 | 15 | 166 | 0 | 0 | 0.937 (-0.247) |
| 2026-11-17 | `227d742` | Merge pull request #375 from fcela/gate/374-precision | 7 | 4 | 3 | 0 | 15 | 166 | 0 | 0 | 1.184 |
| 2026-11-17 | `3ea33b1` | Merge pull request #370 from fcela/fix/audit-followups-2026-11-17 | 7 | 4 | 3 | - | 15 | 166 | 0 | 0 | 0.892 |
| 2026-11-17 | `3889755` | Merge pull request #367 from fcela/feat/310-pointed-mode | 7 | 4 | 3 | - | 15 | 166 | 0 | 0 | 0.934 (-0.277) |
| 2026-11-17 | `34718c6` | Merge pull request #369 from fcela/fix/365-views-integrity | 7 | 4 | 3 | - | 15 | 166 | 0 | 0 | 1.211 |
| 2026-11-17 | `a7994e0` | Merge pull request #368 from fcela/fix/365-exact-decimals | 7 | 4 | 3 | - | 15 | 166 | 0 | 0 | 0.897 |
| 2026-11-17 | `3c2db24` | Merge pull request #366 from fcela/fix/365-fk-chance | 7 | 4 | 3 | - | 15 | 166 | 0 | 0 | 0.931 |
| 2026-11-17 | `7d27ac8` | Merge pull request #355 from fcela/docs/347-action-value | 7 | 4 | 3 | - | 15 | 166 | 0 | 0 | 0.896 |
| 2026-11-17 | `260b1c4` | Merge pull request #354 from fcela/docs/353-finding-value | 7 | 4 | 3 | - | 15 | 166 | 0 | 0 | 0.688 |
| 2026-11-17 | `526507a` | Merge pull request #358 from fcela/fix/ci-history-job | 7 | 4 | 3 | - | 15 | 166 | 0 | 0 | 0.881 (-0.01) |
| 2026-11-17 | `d057860` | Merge pull request #357 from fcela/release/0.1.6-prep | 7 | 4 | 3 | - | 15 | 166 | 0 | 0 | 0.891 |
| 2026-11-17 | `39741ac` | Merge pull request #356 from fcela/docs/audit-2026-11-17 | 7 | 4 | 3 | - | 15 | 166 | 0 | 0 | 1.171 (+0.444) |
| 2026-11-17 | `52ed9d4` | Merge pull request #351 from fcela/feat/348-uci-expansion | 7 | 4 | 3 | - | 15 | 166 | 0 | 0 | 0.727 (+0.003) |
| 2026-11-17 | `cec0278` | Merge pull request #352 from fcela/docs/347-interestingness-study | 7 | 4 | 3 | - | 15 | 166 | 0 | 0 | 0.724 |
| 2026-11-17 | `eef295a` | Merge pull request #350 from fcela/feat/329-weighted-concentration | 7 | 4 | 3 | - | 15 | 166 | 0 | 0 | 0.893 (+0.011) |
| 2026-11-17 | `610812e` | Merge pull request #345 from fcela/feat/gate-concentration | 7 | 4 | 3 | - | 15 | 166 | 0 | 0 | 0.882 |
| 2026-11-16 | `956aa92` | Merge pull request #344 from fcela/feat/317-findings-generation | 7 | 4 | 3 | - | 15 | 166 | 0 | 0 | 0.767 |
| 2026-11-16 | `ce38fe6` | Merge pull request #339 from fcela/fix/317-axis-gated-breaks | 7 | 4 | 3 | - | 15 (-1, better) | 166 (-17, better) | 0 | 0 | 0.885 |
| 2026-11-16 | `7612842` | Merge pull request #341 from fcela/audit/317-detector-audit | 7 (+1, better) | 4 (+1, better) | 3 | - | 16 (-3, better) | 183 (+1, worse) | 0 | 0 | 1.284 |
| 2026-11-16 | `40329ad` | Merge pull request #342 from fcela/fix/317-max-findings | 6 | 3 | 3 | - | 19 | 182 | 0 | 0 | 1.125 (+0.006) |
| 2026-11-16 | `064132d` | Merge pull request #334 from fcela/feat/317-digest-briefing | 6 (+3, better) | 3 | 3 | - | 19 (-4, better) | 182 (+44, worse) | 0 (-1, better) | 0 | 1.119 (+0.503) |
| 2026-11-16 | `2601a72` | Merge pull request #326 from fcela/feat/gate-report-tldr | 3 | - | - | - | 23 | 138 | 1 | 0 | 0.616 (+0.002) |
| 2026-11-15 | `daf7a79` | Merge pull request #324 from fcela/feat/315-corpus-targets | 3 | - | - | - | 23 | 138 | 1 | 0 | 0.614 |
| 2026-11-15 | `ca275fd` | Merge pull request #323 from fcela/feat/317-gate-history-report | 3 | - | - | - | 23 | 138 | 1 | 0 | 0.626 |
| 2026-11-15 | `1618886` | Merge pull request #320 from fcela/fix/295-agent-token-economy | 3 | - | - | - | 23 | 138 | 1 | 0 | 0.327 |

## Platforms

- Linux-7.0.0-1014-aws-x86_64-with-glibc2.39
- Linux-7.0.0-1017-azure-x86_64-with-glibc2.39
- Linux-7.0.0-1018-aws-x86_64-with-glibc2.39
- Linux-7.0.0-1020-azure-x86_64-with-glibc2.39
- macOS-26.3-arm64-arm-64bit-Mach-O
