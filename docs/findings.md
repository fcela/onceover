# Finding schema 0.8

<!-- Parts of this file are generated. The blocks between
`<!-- generated:NAME -->` markers are rendered by
`scripts/findings_doc.py` from the detector registry and the
finding taxonomy — the same lists validation enforces — and
are checked fresh by a test in the standard gate; do not edit
them by hand. Every other part of the file is hand-maintained
prose, which the generator preserves verbatim. -->

A finding describes a statement about the data. Detectors supply evidence for the
statement. Detector names do not determine the public taxonomy.

Schema 0.8 renames parts of the vocabulary without changing what
any statement means: the column-card field `role` becomes
`card_role` and its `identifier` value becomes `unique`; the
semantic role `index` becomes `row_number`; the hint keys `axis`
and `ordinal` become `ordered_axis` and `level_order` (the old
keys are accepted for one release and the report's coverage
states the rename); detector activation is stated as two fields,
`membership` (`default_set` or `on_request`) and `trigger`
(`always`, `hints`, or `target`); nine detectors are renamed
(`gbm` to `predictability`, `prism` to `covering_rules`,
`changeforest` to `distribution_change`, `views` to
`row_clusters`, `content` to `content_anomalies`, `boundaries`
to `boundary_mass`, `surprises` to `outliers`, `digits` to
`digit_fingerprints`, `dates` to `date_gaps`); the category
`intervals` becomes `anomalies`; the type `functional` splits
into `functional`, `affine`, and `arithmetic_identity`; the
types `residual_level`, `distribution_shift`, and
`distribution_change` become `residual_shift`,
`predictor_drift`, and `joint_distribution_change`; the types
`unexamined_columns` and `unscanned_series` leave the findings
(what a pass did not examine is stated in coverage, where it
already was); the facet field `evidence` becomes `support`; and
the statement `form` values become a registered vocabulary,
listed in the report crate and tested against the sources.
Schema 0.7 adds tested associations (see "Tested associations"
below): association findings are stated only when a per-pair test
is significant after Benjamini–Hochberg correction, in a strong
tier at or above the effect bar and a weak tier below it, and the
report gains a top-level `associations` table carrying every
screened pair. Schema 0.6 adds verified relationship families (see "Consolidation and
selection"): the report gains a top-level `grouped_findings` list, the
finding object gains `grouped_members` on family leads and
`grouped_under` on grouped statements — both omitted when unset — and
`report.selection` gains `families` and `grouped_statements` counts.
Schema 0.5 adds the frame account to the report (axis span, grain and
dominant structure; see `report-schema.md`, "The frame account"); the
finding object itself is unchanged from schema 0.4. Schema 0.4 adds a `frame` section to the report and `semantic_role` /
`semantic_role_evidence` fields to the column cards (see
`report-schema.md`, "The frame model"); the finding object itself is
unchanged from schema 0.3. Schema 0.3 adds a `facets` object to every
finding (see "Facets" below); the category and type values are
unchanged from schema 0.2, which replaced schema 0.1. Schema 0.7 is
used by package version 0.1.3; schema 0.8, the vocabulary renames
of the semantics application, is used by package version 0.1.6. A finding's category is derived
from its facets by a fixed table; there is no second assignment
path.

## Categories and statement definitions

<!-- generated:taxonomy-index -->
| Category | Types |
|---|---|
| `missingness` | `missing_values`, `sentinel_values`, `predictable_missingness`, `incomplete_followup` |
| `concentration` | `value_concentration`, `modal_share`, `spike_cells`, `hotspot`, `concentration_over_time`, `outlier_entity`, `entity_specialists`, `outcome_distribution` |
| `column_roles` | `categorical_role`, `identifier_role`, `long_format`, `duplicate_encoding` |
| `uniqueness` | `uniqueness` |
| `duplicates` | `duplicate_rows`, `near_duplicate_rows` |
| `formats` | `format_variation`, `heaping`, `digit_preference`, `benford_deviation`, `boundary_mass`, `content_anomaly` |
| `changes` | `series_structure`, `residual_shift`, `level_shift`, `trend_change`, `variance_change`, `transient_excursion`, `step_discontinuity`, `predictor_drift`, `joint_distribution_change`, `slope_break`, `regime_contrast`, `spike_contrast`, `ordered_partition`, `one_way_flag`, `entry_block`, `exit_block`, `first_activity` |
| `anomalies` | `row_inconsistency`, `interval_variation`, `extreme_value`, `categorical_outlier`, `entity_misfits` |
| `dependencies` | `functional`, `affine`, `arithmetic_identity`, `predictive`, `leakage_signature`, `order_constraint`, `order_violation`, `model_failure`, `outcome_contrast` |
| `conditional_rules` | `if_then` |
| `associations` | `statistical`, `period_association`, `axis_shape`, `group_contrast`, `conditioned_association`, `partitioned_shape`, `level_contrast`, `slice_shift`, `trajectory_slice`, `entity_groups`, `entity_continuum` |
| `gaps` | `gap`, `sequence_gap`, `missing_combinations`, `partial_period` |
| `ordering` | `column_ordering` |
<!-- /generated:taxonomy-index -->

| Category | Type or required definition | Meaning |
|---|---|---|
| `missingness` | Missing counts and scope in evidence | Missing observations within recorded rows: a statement for each column missing on at least 1% of rows, with the pattern behind it when one clears a Bonferroni bar (a grouping level, a numeric threshold, or a point on the time axis, from `pattern`, `pattern_column` and the rate metrics in the evidence; when that pattern's column marks the missing rows exactly, such as a `responded` flag, the search runs again without it and the next pattern is stated after it, under `secondary_` keys in the evidence), and blocks of columns missing on the same rows (`pattern`: `co_missing`), from the `missingness` detector; also, from the same detector, a statement when a column's missingness is predictable from the other columns (`predictable_missingness`): a gradient-boosting model of the column's missingness indicator, stated when its holdout AUC reaches 0.65, with the driver columns and their gain shares in the evidence; also, from the same detector with a target and a time axis, a statement that a delayed binary target is not yet fully observed for the latest rows (type `incomplete_followup`; below, "Incomplete follow-up"); also sentinel values standing in for missing data — one implausible value repeated in a narrow row window (the `sentinels` detector; value, count, window, and the column mean with and without it in the evidence) |
| `concentration` | Distinct counts, dominant shares, concentration measures | Concentration of a value distribution, including constants; also hotspots — cells of a 2–3 column combination holding far more rows than the marginals predict under independence (the `hotspots` detector; observed vs expected rows, ratio, and the multiplicity bar in the evidence); with weights declared through the `weights` hint, also cells whose rows carry a share of a declared weight far above their share of rows (the same detector; the weight's name, both shares, the share ratio, the weight-margin expectation for decomposition, and the multiplicity bar over cells × weights in the evidence); also two panel readings from the `series` detector's panel scan, on an entity × time grain (the frame model's grain factor, or an identifier- or dimension-role column, crossed with the time axis), which the whole-column readings cannot make because they pool the periods and never aggregate to the entity: type `concentration_over_time` with form `per_period_top_share`, for the share of each period's total of a measure held by the top group of entities (the largest ceil(1% of the entities), at least one), counting only periods in which at least half of the entities are active — a period one entity occupies alone has a top share of 100% by construction — stated when the median period's share is at least 30%, or when the mean share over the last third of periods exceeds the first third by at least 10 share points and reaches at least 20% — the claim gives the shares, the equal-split share for scale, and the largest entities of the last period; type `outlier_entity` with form `entity_total_tail`, for entities whose total of a measure over all periods is at least 10 times the typical entity's total (the median, or the upper quartile when the median is zero) and above the upper quartile plus three interquartile ranges — the claim names the entities with their totals, multiples, and shares. Both need at least 20 entities; shares need a non-negative measure with a positive total, and two-valued measures are flags, not volumes, and are not examined; also two readings from the on-request `row_clusters` pass, over the clusters of its greedy partition of the rows: type `modal_share`, for a column holding one exact value (a level, for a categorical column) on at least 90% of a cluster's non-null rows, the cluster holding at least 30 non-null observations of the column — the claim gives the value, its count and share of the cluster, and the cluster's row range, and clusters degenerate on the same column are stated in the one claim, with each cluster's value and share in the evidence; type `spike_cells`, for individual cells of a column whose log predictive density under their cluster falls more than 10 nats below the column's median log predictive density — leave-one-out under the cell's own cluster, with cells of a cluster under 30 rows scored under the largest cluster instead — at most 20 cells per column, each cell's row, value, and log predictive density in the evidence. Both carry the partition's qualification in the claim: a greedy deterministic partition whose scores are marginal-likelihood values, not posterior probabilities |
| `column_roles` | `specification.definition.role` | Suggested interpretation of a column, supported by observations |
| `column_roles` | Type `long_format`; `specification.definition` names `index`, `attribute`, and `measure` | The frame is in long format; pivoting on the attribute gives one column per level. At standard and deep budgets the wide form is profiled too and its findings are merged into the same report, tagged `source_form` in their evidence (coverage entry `pivot_profile`) |
| `uniqueness` | Compared columns and equality criterion | Single-column or composite uniqueness, with any recorded repetitions |
| `duplicates` | Subject unit, compared columns, comparison criterion, missing-value policy | Repetition under a stated comparison; also type `near_duplicate_rows` from the `row_consistency` detector, for rows repeating another on every column but one beyond what chance coincidence on the compared columns explains, with `varying_column`, the count, and `expected_by_chance` in the evidence: when the baseline is non-trivial (at least one expected pair) the claim states it together with the over-chance ratio (`over_chance` in the evidence), the score's share term is multiplied by a saturating function of the log over-chance ratio and the score is capped at 0.70 once the expected pairs exceed 1% of the rows, and a statement whose over-chance ratio is under 10 (or under 20 with a baseline above 1% of the rows) is placed in report band 3, not band 1. Exact `duplicate_rows` statements carry `distinct_rows` and `support_size` (the product of the compared columns' distinct counts, a column with missing values counting one more value) in the evidence; when a table of at least 100 rows over at least two compared columns has realised at least 90% of a support no larger than the table itself, the repeats are forced by the support and are stated as a `value_concentration` cardinality statement (detector `row_duplicates`, algorithm `support_saturation`) instead of a duplicate-rows claim |
| `formats` | Format counts and examples | Inconsistent representations within a field; also type `content_anomaly` from the `content_anomalies` detector, with `kind` in the evidence: `numbers_as_text`, `dates_as_text`, `booleans_as_text`, `email`, `url`, `uuid`, `ipv4` (the share of values that fit and the ones that do not), `label_variants` (labels differing only in case or spacing), `possible_misspelling` (rare labels close to a common one), `long_text`, `repeated_extreme` (one value repeated at an isolated extreme), `minority_sign`, `zero_inflation`, `two_modes`, `temporal_outlier`; also granularity changes in float columns — the integer-valued share switching regime at a seam row (exact split scan; `change_row` and both shares in the evidence), from the granularity detector; and recording-process fingerprints from the `digit_fingerprints` detector: heaping on round multiples (against the 1/unit share; for integer columns under 200 in magnitude, against the counts of the values one and two units from each multiple of 5 and 10, with the largest heap points in the evidence), terminal-digit preference, and Benford first-digit deviation on eligible columns (observed shares against their baselines in the evidence); and boundary mass from the `boundary_mass` detector: a value piled at a numeric column's observed minimum or maximum (or, in a zero-inflated column, an unusual interior mass point) whose count dominates the median count of its nearest distinct values — the pile's count and share, the local baseline, the bulk's span and quartiles, and example rows in the evidence; the claim states the pile-up as observed and the interpretation names a recording cap or floor as one possible cause, never as the conclusion; the same detector also reports bunching (`boundary: bunching` in the evidence): on round-width bins of the 1st to 99th percentile range, excess mass in 1 to 3 bins just below an interior edge and missing mass in 1 to 8 bins just above it, against a cubic fitted to the 10 bins either side (used only where it fits them and none is empty), reported when both clear their Poisson bars (8 and 5 standard errors), the excess is at least 0.5% of the values, and the two masses agree within a factor of 4 — the threshold, the observed and expected counts on each side, and both masses in the evidence |
| `dependencies` | Type `functional` | Inputs determine a target through a value mapping, subject to scope, comparison, tolerance and exceptions, from the `functional_dependencies` detector |
| `dependencies` | Type `affine` | One column is an affine function of another on the evaluated rows, from the `identities` detector's pairwise fits, stated with its coefficients in the evidence |
| `dependencies` | Type `arithmetic_identity` | An exact arithmetic identity over two or three terms — unit-coefficient sums and differences, products, ratios, and fitted linear combinations — or an exact decomposition of four to eight parts, from the `identities` detector; decompositions are found by a components-first search: candidate parts are the columns lying between zero and the target on at least 99% of sampled rows where both are present (a part cannot exceed the whole), at most 24 of them by mean share of the target, assembled by subtracting parts from the target on the sample and verified on every row under the same exactness standard (at least 99.9% of complete rows within the identity tolerance) |
| `dependencies` | Type `order_constraint` | One column is at most another on every evaluated row, or all but a small counted share of them, from the `order_constraints` detector: the two columns share a kind family (numeric, date, or datetime with the same unit) and compatible ranges; the claim names the direction, the evaluated rows, the violation count and share, the rows tied, and the worst violation with its row; pairs already tied by an exact functional dependency in either direction are stated but ranked below unrelated pairs, and violations of a near-universal order rank above exact orders. A direction is stated only with a stated basis, recorded in the evidence as `order_basis`: the pair functionally related in the run's exact functional dependencies (`functional`), both columns timestamps of one unit (`temporal`), one column a component of the other (`part_whole`, the route recorded as `part_whole_basis`), or a predictive dependency between the columns (`predictive`: Spearman rank correlation at least 0.5 in magnitude on the screening sample, recorded as `basis_spearman`). A direction that passes the certification bar without a basis is counted in the pass's coverage entry, not stated |
| `dependencies` | Type `order_violation` | The complementary statement from the same `order_constraints` scan, for a pair whose order fails in bulk: one direction's violations pass the `order_constraint` certification share (1% of evaluated rows) but are systematic — at least 20 rows and at least 5% of the evaluated rows, while the reverse direction's violations are at least twice as many — and the two columns track each other on a comparable scale (the median row distance \|a − b\| / max(\|a\|, \|b\|) over sampled complete rows is at most 0.2, recorded in the evidence as `pair_distance`, and their medians agree within a factor of 2.5 when both are non-zero), which keeps the statement off pairs that merely overlap numerically, such as an age in years against a duration in seconds. The systematic form also requires a stated basis, recorded in the evidence as `order_basis`: the pair functionally related in the run's exact functional dependencies (`functional`), both columns timestamps of one unit (`temporal`), or a predictive dependency between the columns (`predictive`: Spearman rank correlation at least 0.5 in magnitude on the screening sample, recorded as `basis_spearman`). A direction that passes the count, share, asymmetry, and scale terms without a basis is counted in the pass's coverage entry, not stated, and is not restated by the part-against-whole form below; for that form the component relation is itself the basis (`order_basis: part_whole`). The claim names the violated direction, the violating row count and share, the reverse direction's violation count and share, and the worst violation with its row; the violating rows are listed in the evidence. The same type carries the part-against-whole form (`violation_kind: part_whole` in the evidence, against `systematic` for the form above): a part sits far from its whole by construction — a quarter-share part has a median row distance near 0.75 — so the comparable-scale gate can never pass for it, and a part corrupted to exceed its total in bulk would otherwise be stated by no pass, because the identity scan states a decomposition only when it holds on at least 99.9% of rows. When one direction's violations number at least 20 and between 5% and 25% of the evaluated rows and one column is a component of the other, the statement fires without the scale gate. The identity form also fires without the asymmetry term, because the decomposition certifies the pair directly. The containment form keeps the asymmetry term — the reverse direction's violations must number at least twice the stated direction's — because two unrelated non-negative columns share a zero floor and cross at comparable rates in both directions by accident; for a genuine component, the whole exceeding the part on the remaining rows is what a bound looks like, not a competing order. The component relation is established by identity (`part_whole_basis: identity`): the whole minus the part equals a sum of one to three other columns, within the identity tolerance, on at least 99.9% of the rows where the order holds, with the rest non-negative on at least 99% of the evaluated rows — judged on the held rows because the corrupted rows are the ones where the decomposition breaks; or by containment (`part_whole_basis: containment`): both columns respect the shared zero floor on at least 99% of the evaluated rows, and the slack reaches the floor (within 0.1% of the whole's range) on at least 5% of the held rows where the whole is above it, but on fewer than half of them — the whole is sometimes just the part, and columns equal on half or more of the held rows are two recordings of one quantity, not a part and its whole. Where the decomposition verifies on at least 99.9% of all evaluated rows, the identity statement is the one that fires and this statement stays silent for the pair: the same failure is not stated twice |
| `dependencies` | Type `model_failure` | Where a cross-fitted model of the designated target fails, from the `model_failures` detector (target-gated): the house GBM is cross-fitted in 5 folds so every residual is out-of-fold, and the slice search (the slice-shift search's condition space, split-sample confirmation and Benjamini–Hochberg control, unchanged) runs over the residuals. Two forms: `bias` — the slice's mean residual differs from the model's overall mean residual by at least half the overall mean absolute error, confirmed on the held-out half in the same direction; for a binary target the claim states the slice's event rate and mean predicted probability against the overall pair. `accuracy` — the slice's mean absolute error reaches 1.5 times the model's overall mean absolute error, confirmed at a ratio of at least 1.25 with at least half the excess retained. Every claim names the slice, its size, its error and the model's overall error. Before fitting, columns that determine the target exactly (the leakage screen's determination test) are excluded from the model inputs and the slice variables, and the coverage entry names the excluded columns. When the model's pooled out-of-fold fit is at or near chance (R² ≤ 0.01 numeric, AUC ≤ 0.55 binary) the pass records that in coverage and states nothing; categorical targets with more than two classes are not evaluated |
| `dependencies` | Type `predictive` | Drivers support prediction of a target under recorded validation: the claim names the driver shortlist with each driver's share of the model's split gain, and the evidence records every input the model used |
| `dependencies` | Type `leakage_signature` | From the target-gated `leakage` detector: against a designated target, one column on its own nearly determines the target, out of line with the rest of the field — the shape of a column derived from the outcome or recorded after it. Strength is measured per column on complete cases: for a categorical target, the chance-corrected share of the target's entropy (the reliable fraction of information of the fixed-margin FD machinery); for a numeric target, Chatterjee's xi in the target direction for a numeric column, or the degrees-of-freedom-adjusted between-group share of variance for a categorical column. A column is stated when it determines the target exactly on the evaluated rows, or when its strength reaches 0.80 and is at least 1.5 times the runner-up's; the claim names the column, its strength, and the runner-up, and the coverage entry states the outcome either way. No signature is stated when the target has fewer than two distinct evaluated values, because determination against a constant target is vacuous. The statement names a signature to check before modelling; it does not assert leakage |
| `conditional_rules` | Type `if_then`; structured conditions and outcome | A conditional outcome, qualified by observed frequency and baseline |
| `associations` | Type `statistical` | Statistical association without claiming a particular mapping |
| `associations` | Type `period_association`; period column, period labels, statistic | A numeric association whose strength changes between periods |
| `associations` | Type `group_contrast`; group column and value, group and rest row counts in the evidence | A declared subset of the rows against the rest of the table on one column, from the `group_contrast` detector (in the default set, triggered by `hints.contrast`): means and medians with Cohen's d, the spread and, for at most 10 distinct values, the level shares for numeric columns, level shares for categorical columns, the true share for boolean columns; reported only at the stated bars (below, "Group contrast") |
| `associations` | Type `conditioned_association`; the pair, the stratifier, the pooled and within-level effects, and the `simpson` payload in the evidence | A pooled association that does not survive conditioning on a categorical column, from the Simpson check in the `numeric_dependence` and `association_rules` screens: form `reversal` when the direction reverses within every usable level of the stratifier, form `vanishing` when the association is absent within every usable level and the combined within effect is certified near zero; with a designated target, also form `within_entity`: the pooled association against the association within the levels of a key column on panel data, reversed or mostly between levels (below, "Tested associations") |
| `associations` | Type `slice_shift`; the slice's conditions as structured predicates in the statement definition, the form (`tail_shift`, `median_shift`, `level_share`, `marginal_distribution_shift`, `categorical_distribution_shift`, or `rare_level_shift`) in the statement form, search-half, held-out-half and full-sample statistics in the evidence | A searched subset of the rows — a conjunction of categorical levels and numeric thresholds — under which a target column's distribution differs from the table-wide one, from the on-request `slice_shifts` detector: the share of the slice's rows above the target's 95th percentile, or the slice median's shift in IQR units, for numeric targets; a level's share within the slice against its table-wide rate, for categorical targets. A slice is stated only when the shift clears the search bars on one half of a deterministic split of the shared sample and reappears at the confirmation bars on the held-out half, with Benjamini–Hochberg q ≤ 0.05 over the confirmation family; slices with identical row sets are stated once, and the coverage entry states how many slice × target candidates were searched. The `distribution_slices` detector compares numeric or categorical distributions inside the slice with its complement and confirms a discovery-selected contrast on held-out rows (below, “Distribution slices”) |
| `associations` | Type `level_contrast`; grouping column, level, measure column, form, level and pooled-rest medians and IQRs, the shift in pooled IQRs, the IQR ratio, rank-sum p- and q-values in the evidence | One level of a low-cardinality categorical against the pooled rest of the rows on one numeric measure, from the `level_contrasts` detector: form `location` when the level's median clears 0.5 pooled IQRs from the rest's, form `scale` when its IQR ratio clears 1.5 or 2/3 with medians in agreement, form `location_scale` when both clear, and form `constant_multiple` when the level's nine decile quotients against the rest concentrate at one quotient at least 1.25x from 1 — the unit-error shape. Calendar parts of the frame's date axis (day of week, month of year, hour of day) enter as groupings of the same scan (below, "Per-level contrasts") |
| `associations` | Type `axis_shape`; `shape_form`, axis and response, Spearman rho and isotonic improvement in the evidence; form `saturating` adds the located knee, the two segment slopes and their ratio, and the bootstrap stability shares | The shape of a numeric response along an ordered axis, from the `ordered_axis` detector: `monotone` when the Spearman correlation and the isotonic fit over 20 equal-frequency bin medians both clear their bars, `monotone_with_reversal_blocks` when named adjacent bin-median moves against the trend exceed a quarter of the response's interquartile range (the blocks are the `reversal_blocks` payload), `non_monotone_reversal` when a block exceeds half the interquartile range, and `saturating` (or the weaker `rises_then_flattens` with no located knee) when a continuous two-segment fit on the bin medians bends to a post-knee slope at most 0.35 of the pre-knee slope and the bend is stable under row bootstrap. Any numeric column can be the axis; the statement is about the typical response, not a fitted model of individual rows |

| `gaps` | Domain, reference, interval bounds or absent values | Absences relative to an expected sequence or calendar; the `series` detector checks the time axis against the grid of its modal step, in the default set, while the on-request `date_gaps` detector also checks other date columns. What a pass did not examine is stated in coverage, not as a finding: the pipeline's coverage entry names the columns dropped past the column cap, the `row_clusters` coverage entry names the columns left outside its search under the cap wording and any columns dropped at extraction under their own wording, and the breaks coverage entry names the series it prescored but did not scan in depth past its series cap, with each series' prescore; also type `partial_period` from the `panel_coverage` detector: an observed period on the frame's time axis whose volume falls far below the typical period's — below 75% of the median period's row count and short by at least 4 rows, or below 75% of the median entity count and short by at least 2 entities, where the entity axis is the grain's non-axis factors or the frame's single identifier column, or a principal measure's total below 75% of its median period total, where the principal measures are the frame model's measure-role columns that extract to a numeric kind, ranked by non-null observation count and capped at 8 (a measure whose median total is not positive, or that carries negative values, is totalled but never flags: its sum is a level, not a volume) — stated with its position (first, last, or interior), its own counts, the typical counts, and the full per-period table in the evidence, the table carrying each principal measure's total per period and the evidence each measure's own total, typical total, and share of typical. A period is stated once however many of its volumes fall short; a shortfall on a second volume is a clause in the same statement, not a second statement. A period with no rows at all is a gap, not a partial period, and is not reported here; when the caller declares the same columns as `dimensions` hints, the declared panel check owns entity completeness and this statement reports row volume only. Each kind of shortfall (the row and entity counts, and the measure volume) singles out periods only when the periods short on that kind make up at most a quarter of all periods; past that share the median names no typical period for that kind and the coverage entry reports its spread instead, the kinds are judged separately so one kind's wide spread does not silence the other kind's statements, and a stated period carries clauses only for the kinds that were admitted |
| `anomalies` | Observed interval statistics | Irregular spacing |
| `anomalies` | Type `row_inconsistency`; `kind` and the row positions in the evidence | From the `row_consistency` detector: `residual_outlier` for rows far from the line two tightly related columns otherwise follow, `swapped_values` for rows where two columns with disjoint usual ranges each hold a value from the other's range |
| `anomalies` | Type `extreme_value`; extreme values and their row indices, the bulk edge and the isolation gap in the evidence | A value isolated from the bulk of its column, or from the bulk within one categorical subset, from the `outliers` detector; the claim states the gap as a multiple of the subset's central spread (p90-p10) |
| `anomalies` | Type `categorical_outlier`; the context (one to three condition levels), the dominant level and its share, and the pattern-breaking rows with their values in the evidence | A categorical value contradicting its context's near-universal pattern, from the `outliers` detector: within the context one level of the column holds at least 99% of at least 30 rows, and at most 3 rows break it. Contexts are conjunctions of levels from the conditioning columns whose single levels come closest to the bar; findings are ranked by binomial significance against the dominant level's global rate, at most 3 per column; a context is reported only when it adds a row no earlier statement about the column named, and it lists every row breaking its pattern. In a default run every level the breaking rows carry must also be rare in the column overall — at or below 1% of the column's values, the share the content pass uses for a rare label; a statement whose deviating level is common overall is withheld, counted in the `outliers` coverage entry, and naming the `outliers` detector explicitly states it as before |
| `ordering` | Direction, strictness and missing-value policy | Order of values within the existing row sequence; also the backfill shape — a column ordered except for a late block whose values return to earlier territory (at most 3 descents, no post-seam value above the pre-seam peak), reported with the seam row and tail length in the evidence |
| `changes` | Type `residual_shift`; reference model and compared groups. Types `level_shift`, `trend_change`, `variance_change`; breakpoint in the statement definition. Type `transient_excursion`; event start, end and peak in the statement definition | Dated residual shifts; level, trend, and variance breaks in a series itself along a date, datetime, or integer-year axis from the breaks detector; short excursions from a local baseline (seasonal or rolling-median) from the same detector, kept only when the series flags few lone points or the event's flagged points cluster beyond the series' scattered background (a Bonferroni-corrected binomial tail), so a heavy-tailed column's ordinary tail is not reported as events; type `step_discontinuity` with form `step` for a cross-sectional level jump of a `measure` column across a threshold in another numeric column, from the discontinuities detector, or at the deep budget across a line in two columns; type `predictor_drift` with form `drift` for drift of a target's predictors along a declared time axis, from the drift detector; type `joint_distribution_change` for a change in the joint distribution of the measure columns along the time axis, from the on-request `distribution_change` detector — binary segmentation whose gain at a candidate split is the log-likelihood ratio of a random forest trained to distinguish the rows before the split from the rows after it (Londschien, Bühlmann & Kovács's classifier-based changepoint detection), one finding per split kept when the permutation p-value of its segment's maximum gain (199 permutations, fixed seed) is at most 0.01, with the breakpoint in the statement definition and the split's gain, p-value, segment boundaries, and the full segmentation in the evidence; the statement needs no change in any single measure's level, trend, or variance — a covariance change at constant marginals is the case it exists for — and its gain and p-value are model outputs, not recounted by `report.verify`, which marks the statement `not_checkable` like the breaks statements; the pass reads complete rows in axis order (at most 10,000, or 20,000 at the deep budget, past which a stride sample in axis order is segmented and coverage states it), segments at most 32 measures jointly, splits no segment shorter than 30 rows, evaluates at most 512 segments, and states at most 10 splits — the largest by classifier gain, with the total number of significant splits in the coverage entry and in each finding's evidence; type `ordered_partition` with form `recursive_partition` for a model-based recursive partition of a numeric response along a date, datetime, or integer-year axis — per-node level + linear-trend fits; splits in the statement definition with their F statistics and gain shares, each split either a break date on the axis or a bipartition of a categorical dimension's levels ordered by their within-level fitted level; leaves in the evidence with period, dimension conditions on the path from the root, row count, level at period start and slope per year — from the ordered_partitions detector; type `series_structure` from the `series` detector, describing a whole series along the axis (along an integer period column declared with `hints.time`, such as month 1..72, only `trend`, `cycle` and `persistence` are stated, with the slope per step in `slope_per_step` and the period counted in steps), with `kind` in the evidence: `trend` (stated only when the slope also clears an autocorrelation-deflated t-test at p < 0.001, with `slope_p_value`, `residual_autocorrelation` and `effective_points` in the evidence), `cycle`, `persistence`, `new_level`, `ended_level`, `share_shift`, and — on an entity × time grain — `entity_trend` and `entity_break`, the trend and level-break checks run per entity on the examined measures — ranked by entity × tick observations, the principal measure (the most observations) first, then the rest by count, at most 8 per entity column — and on each entity column the frame model supplies (the grain's entity column first, then identifier- and dimension-role candidates), naming the entities that carry each pattern with `entity_column`, `direction`, `entities_with_pattern` and `entities_tested` in the evidence; when a measure's per-entity evidence on the first entity column is mixed, its aggregate `trend` statement says so (no entity carries it, or a minority does, with the counts in its evidence); type `one_way_flag` with form `absorbing_state` from the `series` detector's panel scan, for a boolean or 0/1 flag on an entity × time grain (the frame model's grain factor, or an identifier- or dimension-role column, crossed with the time axis) that switches off-to-on within entities and never on-to-off: the claim names the flag and the entity column, counts the entities showing an onset, and states that no on-to-off transition occurs; where a measure is associated with the flag — zero or missing on every pre-onset row for at least 80% of the onset entities that have pre-onset rows, and positive at or after onset for at least half of the onset entities — the claim also states the lag in axis periods from onset to first positive activity, as a median and middle half, with the count of entities that never turn positive; types `entry_block` and `exit_block` with forms `entry_block` and `exit_block` from the same panel scan, for a block of entities first (or last) appearing in one axis period — at least 5 entities, at least four times the median per-period count for that direction (the first period excluded for entries, since every founding entity first appears there; the last period excluded for exits, since entities present there are still under observation), and at least 2% of all entities: the claim names the period, the count, and its share of all entities, and the evidence carries the per-period entry and exit counts for the whole axis; type `first_activity` with form `first_activity` from the same scan, where a measure exists (a two-valued numeric column other than the 0/1 flag pair is a measure for this scan, under the frame model's stated rule in `report-schema.md`, "The frame model"): each entity's first active period on the principal measure (the measure with the most entities ever active; active means non-zero for a numeric measure, true for a boolean, present otherwise) against its first observed period, reported when at least 3 entities start late and late starters are at least 10% of the entities that ever become active, with the lag as a median and middle half, the counts starting on entry and never becoming active, and every entity's first, last, and first-activity periods in the evidence; or cluster differences from the on-request `row_clusters` pass; types `slope_break`, `regime_contrast`, and `spike_contrast` from the `ordered_axis` detector, which scans numeric responses along an ordered axis — a declared `hints.ordered_axis` column, a date or datetime column, an integer-year column, a strictly increasing integer sequence, a categorical column with a declared `hints.level_order` level order, in that precedence — with the breaks scans widened to sequence axes: `slope_break` for a located change in the slope of the response's regression on another numeric column (or on the axis itself), from a single-break segmented fit whose breakpoint range holds every split within 3.84 residual variances of the best and whose two segment slope intervals do not overlap; `regime_contrast` for a fixed-window contrast — the mean over a pre-registered window against the mean over the window before it, the windows anchored at scan-proposed break locations or calendar boundaries and never searched — stated as an episode with its end when the series reverts; `spike_contrast` for a short window (at most 6 axis points) whose mean jumps against a season-matched baseline (the same window one seasonal period earlier) and reverts afterwards — without reversion the event is a level shift and the level scan owns it. The same detector also states `level_shift` and `trend_change` findings on axes the breaks pass does not scan (supported numeric axes and single categorical levels), with the same statement forms; a per-slice statement names its `slice_column` and `slice_value` in the evidence and is stated only when the pooled series does not show the same event at the same location. All of the battery's statistics are calibrated against shuffled-axis nulls and adjusted together (Benjamini–Hochberg over the evaluated family, whose size is in each finding's evidence), firings at nearby locations are merged into one statement per event with the merged statistics named in the `corroboration` evidence entry, at most 3 events are stated per response and axis, and on a time axis spanning fewer than 2 full seasonal cycles the scans stay silent and only the season-matched contrasts may fire. `report.verify` marks these statements `not_checkable`: their locations come from calibrated scans, not recountable counts; inspect the statement definition. When an entity is declared with `hints.entity` and entities repeat, numeric columns that take at most one distinct finite value within each entity (static attributes joined onto repeated panel rows) are skipped by the breaks and ordered-partition passes along the time axis, unless designated as the target, and the skipped count is stated in coverage; a column constant within each entity varies between entities, not over time, so a temporal regime on it would only restate entity membership. On a panel table with several rows per tick, transient excursions are merged by distinct tick rather than by row, so a multi-day subgroup spike is one event, and in the digest an excursion keeps its own line rather than folding into a partition or predictability statement on the same axis and column. In a default run, the breaks, ordered-partition, ordered-axis, and step-discontinuity statements in this category are produced only along the frame's time axis or an axis declared with `hints.ordered_axis`; along other numeric axes those detectors run when named explicitly, and coverage records the skip otherwise |

The mathematical form is separate from dependency type. The form
values are a registered vocabulary: the report crate lists every
form with the finding type it belongs to and a one-line definition,
validation rejects a finding whose form is not registered for its
type, and a test checks the form literals assigned in the detector
sources against the list. The forms in use include `value_mapping`,
`affine`, `piecewise_linear`, `period_split`, `pivot`,
`isolation_gap`, `excursion`, `hierarchy`, `interaction_h`,
`step_shape`, `curved_shape`, `hinge_shape`, `unordered_levels`, and
`pairwise_order`. A decision-table
algorithm can support a predictive dependency without establishing
an exact functional constraint. A high predictive score never
upgrades a statement to an exact constraint.

<!-- generated:forms -->
| Form | Type | Definition |
|---|---|---|
| `value_mapping` | `functional` | Each combination of the inputs' values carries one target value, up to the recorded violations. |
| `affine` | `affine` | target = a * input + b, fitted by least squares and holding within tolerance. |
| `sum` | `arithmetic_identity` | The target equals the sum of the inputs. |
| `difference` | `arithmetic_identity` | The target equals the inputs combined with unit coefficients and signs (a difference of terms). |
| `product` | `arithmetic_identity` | The target equals the product of the inputs. |
| `ratio` | `arithmetic_identity` | The target equals the ratio of the inputs. |
| `linear_combination` | `arithmetic_identity` | The target equals a linear combination of the inputs with the recorded coefficients, holding within tolerance. |
| `piecewise_linear` | `predictive` | The dependence of the target on the input is fitted in segments by a piecewise-linear surrogate. |
| `interaction_h` | `predictive` | The dependence is stated through the Friedman-Popescu interaction statistic H for the named pair of inputs. |
| `step_shape` | `predictive` | The fitted dependence of the target on the input is a step function. |
| `curved_shape` | `predictive` | The fitted dependence of the target on the input is a smooth curve. |
| `hinge_shape` | `predictive` | The target follows the input along two straight lines joined at a cut: y = a + b*x + d*max(0, x - c). |
| `unordered_levels` | `predictive` | The input's integer values act as unordered category labels: per-value means of the target differ reproducibly, and the numeric order of the values does not help predict it. |
| `pairwise_order` | `order_constraint` | One column is at most the other on every row, compared row by row. |
| `pairwise_order` | `order_violation` | The rows where one column exceeds the other, compared row by row. |
| `period_split` | `period_association` | The association is stated separately in two periods of the time axis. |
| `recursive_partition` | `ordered_partition` | The ordered axis is split recursively where the target's level changes. |
| `regime_contrast` | `regime_contrast` | The target's level in one regime of the ordered axis against another regime. |
| `spike_contrast` | `spike_contrast` | The target's level in spike periods against the surrounding periods. |
| `monotone` | `axis_shape` | The binned target rises (or falls) monotonically along the ordered axis. |
| `monotone_with_reversal_blocks` | `axis_shape` | The binned target is monotone along the ordered axis apart from recorded reversal blocks. |
| `non_monotone_reversal` | `axis_shape` | The binned target reverses direction along the ordered axis. |
| `saturating` | `axis_shape` | The binned target rises along the ordered axis and then flattens, the shape confirmed on bootstrap resamples. |
| `rises_then_flattens` | `axis_shape` | The binned target rises along the ordered axis and then flattens (the point-estimate shape, without bootstrap confirmation). |
| `pivot` | `long_format` | The frame is a pivot of a wider table: an attribute column's levels and a measure column's values. |
| `excursion` | `transient_excursion` | A stretch of periods where the series leaves its typical band and returns. |
| `step` | `step_discontinuity` | The series' level jumps at one point of the ordered axis and stays at the new level. |
| `drift` | `predictor_drift` | A predictor's distribution in a recent window against its distribution in an earlier window. |
| `duplicate_encoding` | `duplicate_encoding` | Two columns encode the same values under a value mapping. |
| `rollup` | `duplicate_encoding` | One column is the rollup of another under a mapping (continents of countries, categories of items). |
| `hierarchy` | `duplicate_encoding` | The mapping is the declared hierarchy; the statement leads its verified family of mappings. |
| `isolation_gap` | `extreme_value` | The value is separated from the rest of the column by a wide empty gap. |
| `tail_shift` | `slice_shift` | The slice's rows sit in the target's upper tail at a higher rate than the table's rows. |
| `median_shift` | `slice_shift` | The slice's median of the target against the table-wide median. |
| `marginal_distribution_shift` | `slice_shift` | A numeric target has a different empirical distribution inside the slice than in its complement. |
| `trajectory_distribution_shift` | `trajectory_slice` | The joint distribution of aligned entity trajectories differs between a subgroup and its complement. |
| `categorical_distribution_shift` | `slice_shift` | A set of categorical levels accounts for a different share inside the slice than in its complement. |
| `rare_level_shift` | `slice_shift` | A rare categorical level changes by at least twofold inside a slice relative to its complement. |
| `level_share` | `slice_shift` | The slice's share of one level of a categorical target against its share of rows. |
| `level_shares` | `outcome_distribution` | The share of the designated outcome's rows at each of its levels, with the declared event's rate over the whole file and on the event basis when an event is declared. |
| `center_spread_range` | `outcome_distribution` | The designated numeric outcome's center (mean and median), spread (the middle half), and range, in the outcome's own units. |
| `event_rate` | `outcome_contrast` | One level's rate of the declared event against the pooled event rate, on the event basis (rows carrying the event or the reference level). |
| `event_rate_null` | `outcome_contrast` | A grouping measured against the declared event and found without a difference: every level's event rate beside the pooled rate, stated as a null. |
| `level_rate` | `outcome_contrast` | One level's share of one level of the categorical outcome against that level's pooled share, stated when no event is declared. |
| `location` | `outcome_contrast` | One level's median of the designated numeric outcome against the pooled median. |
| `location_null` | `outcome_contrast` | A grouping measured against the designated numeric outcome and found without a difference: every level's median beside the pooled median, stated as a null. |
| `location` | `level_contrast` | The level's median of the measure differs from the rest's median. |
| `scale` | `level_contrast` | The level's interquartile range of the measure differs from the rest's. |
| `location_scale` | `level_contrast` | The level's median and interquartile range of the measure both differ from the rest's. |
| `constant_multiple` | `level_contrast` | The level's values sit at a near-constant multiple of the rest's distribution. |
| `across_measures` | `level_contrast` | One level of a grouping sits on the same side of its pooled rest on several measures: stated once, naming each measure with its median shift, the per-measure contrasts in the evidence's measures table. |
| `mixed_grouping` | `group_contrast` | The declared group is spread unevenly over another categorical column that shifts the contrasted measures: names the column and which measures still differ within its levels. |
| `profile` | `level_contrast` | Several levels of one grouping differ from their pooled rest on one measure: the measure's profile over the grouping, stated once, with every tested level's median and tests in the evidence's levels table. |
| `bias` | `model_failure` | The model's residuals in the slice are biased: their mean differs from zero beyond the stated bar. |
| `accuracy` | `model_failure` | The model's error in the slice exceeds its table-wide error beyond the stated bar. |
| `absorbing_state` | `one_way_flag` | The flag switches on within entities and never switches off. |
| `entry_block` | `entry_block` | A block of entities first appears in one period of the panel. |
| `exit_block` | `exit_block` | A block of entities last appears in one period of the panel. |
| `first_activity` | `first_activity` | Entities first become active on the measure after their first observed period. |
| `per_period_top_share` | `concentration_over_time` | The share of the measure held by the top entities in each period. |
| `entity_total_tail` | `outlier_entity` | The entity's total of the measure sits in the tail of the entity totals. |
| `in_progress_spells` | `statistical` | Two non-negative columns with matching distributions and a share of their sum that is uniform and unrelated to the sum: the time spent and the time to come in spells sampled while under way. |
| `nominal_pair` | `statistical` | The association of two categorical columns. |
| `conditional_spread` | `statistical` | The spread of one numeric column changes by a factor of at least three across quantile bins of another, behind a weak pooled association. |
| `mixed_pair` | `statistical` | The association of a categorical column and a numeric column. |
| `joint_extremes` | `statistical` | Two numeric columns land in the same tail corner on at least twice as many rows as Gaussian dependence at their rank correlation implies. |
| `reversal` | `conditioned_association` | The pooled association reverses direction within every usable level of the stratifier. |
| `composition` | `conditioned_association` | A two-level column moves the numeric target the same way inside every compared level of a grouping while the pooled difference is at most half as large, because the grouping's levels hold different shares of rows in the two groups. |
| `vanishing` | `conditioned_association` | The pooled association is absent within the stratifier's levels. |
| `within_entity` | `conditioned_association` | The pooled association against the association within the levels of a key column (deviations from each level's mean): reversed, or mostly between levels. |
<!-- /generated:forms -->

When the pivot pass verifies a long-format frame, the relationships
between the attribute's levels exist only in the pivoted wide form, so
at the standard and deep budgets the pipeline profiles that form as
well (one row per index tuple, one column per level) and merges its
findings into the same report. A wide-form finding is recognizable by
the `source_form: "pivoted wide form"` metric in its evidence; its
columns are the wide form's columns (the index columns and the level
names), which need not exist in the profiled frame. The coverage entry
`pivot_profile` states the wide form's shape and how many findings it
contributed, or why it was not profiled: the quick budget skips it,
wide forms over 64 columns or under 8 index tuples are out of bounds,
and a mostly-spent deadline skips it. The wide form is profiled with
the same configuration minus any designated target, and it is never
itself re-pivoted.

A predictive statement with form `interaction_h` names two input columns and
one target. It states that the pair's joint effect on the target, under the
predictability screen's GBM surrogate, contains an interaction component:
the part of the joint partial dependence that the sum of the two single
partial dependences does not explain. The evidence metrics are `h2` (the
interaction share of the joint partial-dependence variance),
`interaction_variance` (the interaction component's variance, in target
units squared), `interaction_se` and `interaction_z` (its standard error and
separation from zero), `joint_variance`, `first_variance` and
`second_variance` (the partial-dependence variances), `target_variance`,
`interaction_share_of_target`, and `holdout_r2` next to
`additive_holdout_r2` — the holdout R² of a depth-1 refit of the same
target. A pair is reported only when the surrogate's holdout R² clears
0.10, exceeds the additive refit's by at least 0.02, and the pair clears
`h2` ≥ 0.05, `interaction_z` ≥ 4, and `interaction_variance` ≥ 1% of
`target_variance`. Numeric targets only; categorical targets are not
evaluated by this pass.
A predictive statement with form `step_shape` or `curved_shape` comes from
the target-aware mode: it exists only in a profile where the caller
designated a target column (`profile(df, target="y")`). It names one input
column and the designated target, and states the shape of the input's
relationship to the target. The evidence metrics are `linear_r2`,
`curve_r2` (binned means in up to 20 equal-count bins, adjusted for the
bins' degrees of freedom), `step_r2` (the best single split of the sorted
input), `step_share` (what the step explains beyond the line, relative to
what the curve adds), `curvature` (`curve_r2` − `linear_r2`), `pearson`,
`spearman`, and `n_used` (complete cases: rows missing the input or the
target are excluded). A `step_shape` statement adds `step_at`, the located
cut. A predictor is reported only when a shape is decisive: for a step,
`step_r2` ≥ 0.05, `step_r2` − `linear_r2` ≥ 0.05, and `step_share` ≥ 0.8;
for a curve, `curve_r2` ≥ 0.10 and `curvature` ≥ 0.05. The shares are of
the target's total variance, so a weak curved term under a dominant
second effect is not reported. At most 10 shape statements per target.
A `step_shape` statement says a split fits better than a line on the
same rows. It does not test the jump on rows the search did not see;
that test is the `step_discontinuity` statement of the discontinuity
screen, which carries the held-out jump, its z, and the scale typing
that rejects steep smooth transitions.

The same pass asks two more questions of each numeric predictor, on the
predictor's complete, finite pairs with the target. Each row is assigned
to a fit half or a validation half by a hash of its row index before any
search, so the halves are the same for every predictor and every run.
Candidates are located on the fit half and frozen; the validation half
decides. The reporting bar on each question's main comparison is the
one-sided normal quantile at `0.01 / m`, where `m` is the number of
predictors the question evaluated (2.33 for one predictor, 3.72 for
100). The bar, the counts, and the predictors that were evaluated but
not reported are stated in the `target_shapes` coverage entry, so a
predictor that was tested and found nothing is distinguishable from one
that was not tested. Above 50,000 complete pairs a predictor's questions
run on a deterministic positional subsample, which the coverage states;
a run stopped by the deadline reads `capped`.

A predictive statement with form `hinge_shape` answers "does a
continuous bend fit?". The model is `y = a + b*x + d*max(0, x - c)`:
one line up to the cut `c` and a second line, joined to the first,
after it. The cut is searched between distinct fit-half values with at
least 20 rows and 10% of the fit half on each side. On the validation
half the frozen hinge is compared with a straight line, with a line plus
a jump at the best fit-half split, and with a cubic polynomial (a smooth
alternative with the same number of parameters). The comparisons use the
paired statistic of per-row squared errors (`z_over_line`,
`z_over_step`, `z_over_smooth`). The hinge is reported when it removes
at least 2% of the validation squared error a line leaves
(`validation_gain_over_line`, a share of `validation_sse_line`), `z_over_line` reaches the calibrated
`z_bar`, both alternatives are beaten with `z` ≥ 2, and the validation
half has at least 10 rows on each side of the cut. When the hinge beats
the line but not the jump or the cubic, the pass abstains and counts the
predictor as ambiguous. Evidence also carries `cut`, `slope_left` and
`slope_right` (in the original units, refitted on all complete pairs at
the frozen cut), the support on each side (`n_left`, `n_right`, and
their fit and validation splits), the validation sums of squares of all
four models, `predictors_searched`, and `step_cut`. A rejected jump
supplies no slope evidence: the hinge test fits slopes itself. The
`slope_break` statements of the ordered-axis battery describe a series
along an ordered axis and are a separate test.

A predictive statement with form `unordered_levels` answers "does the
numeric order of this integer predictor help predict the target?". A
predictor is eligible when every value is an integer, it has 13 to 200
distinct values, and at least 80% of rows fall in values that occur at
least twice. Per-value means on the fit half predict validation rows;
the statement requires that they beat one overall mean by at least 2% of
the validation variance with `z_signal` ≥ `z_bar`, that they beat the
best of three ordered running means (windows of 3, 5 and 9 neighbouring
values) with `z_over_ordered` ≥ 2, and that the noise-adjusted
`adjacency_ratio` is at least 0.5. The ratio divides the mean squared
difference between adjacent values' means by the same quantity over all
pairs of values, each corrected for sampling noise with the pooled
within-value variance; it is near 1 when neighbouring values are no more
alike than arbitrary pairs and near 0 when the means move smoothly with
the value. Evidence carries `n_levels`, `repeated_rows`,
`repeated_share`, `adjacency_ratio`, `adjacent_msd`, `all_pairs_msd`,
`validation_gain_over_mean`, `validation_gain_over_ordered`,
`ordered_window`, `z_signal`, `z_over_ordered`, and `z_bar`. The
statement suggests comparing the target across the values as categories.
It does not change the column's inferred or declared role. When it is
reported, the pass withholds `step_shape` and `hinge_shape` statements
on the same predictor, since a threshold in an order that carries no
information is not advice; the coverage counts the withheld statements.

At most 10 `hinge_shape` and 10 `unordered_levels` statements per
target, each list ranked by its validation gain. These two forms are not
rationed by the report's per-target cap on predictive statements (3),
so the full report carries every confirmed answer; the cap still
applies to `step_shape`, `curved_shape`, and the other predictive
statements.

A predictive statement with no form named comes from the
predictability screen (the `predictability` detector): a histogram gradient
boosting model fitted for the target against the other columns,
early-stopped on a held-out quarter of the rows. The claim names
the model's drivers, not every input the model split on. A driver
is an input whose share of the model's total split gain is at
least the larger of 2% and one tenth of the top driver's share;
the list is in gain order, holds at most eight names, and always
holds the top input. The evidence metrics are `metric` (the full
model's holdout score: R² for a numeric target, accuracy for a
categorical one, with `baseline` the majority-class accuracy),
`inputs` (every input the full model split on), `top_features`
and `gain_shares` (the top three inputs and their gain shares),
`drivers` and `driver_shares` (the named shortlist and its
shares), `rounds`, `n_train`, `n_holdout`, and `rows_used`. When
the driver set is a proper subset of the inputs, the claim
reports two scores: first the holdout score of a model refit on
the drivers alone (also in the evidence as `reduced_metric`,
with `reduced_rounds`), then the full model's score, so the
statement "predictable from the drivers" is itself measured
rather than inferred from the gain shares. Columns the frame
model roles as scaffolding (index, identifier, timestamp, and
timestamp parts of an assembled axis) are excluded as predictors
as well as targets, and the exclusion is stated in the pass's
coverage. The driver shortlist is also the feature pool the
downstream passes start from: the decision-table and rule passes
and the local-regime models take their candidate features from
the target's drivers when the screen produced them, and the
interaction pass orders its shortlist drivers-first, so no later
statement re-expands a target's inputs back to every column the
full model happened to split on.

Gaps require a reference. A temporal gap states its assumed cadence or calendar;
an integer-sequence detector can use the same category with a declared increment.
How that reference was obtained belongs in evidence. Duplicate statements specify
whether rows, values, tuples, or columns were compared and which matching rule
was used. Missing values comparing equal is an explicit policy.

## Facets

Every finding carries a `facets` object stating the finding's
properties as fields, in addition to its category and type. The
category is derived from the facets by a fixed table (checked by
`Finding::validate` and by the test suite for every pattern), so the
two never silently disagree. The design and the full derivation table
are in `docs/taxonomy-v1-design.md`.

<!-- generated:facet-fields -->
| Field | Values |
|---|---|
| `scope` | `column`, `columns`, `rows`, `sequence`, `frame` — what the statement ranges over |
| `object` | `distribution`, `relation`, `structure`, `temporal_behaviour`, `role` — what kind of statement it is |
| `support` | `exact` (no exceptions in the evaluated rows), `approximate` (a measured rate or a tolerance), `model_based` (a fitted model), `inferred` (an interpretation) |
| `conditionality` | `unconditional`, `value_conditioned` (a condition on column values), `segment_conditioned` (different behaviour in different segments) |
| `temporality` | `atemporal`, `ordered` (about an ordering), `change_across_segments` (compares segments of an ordering) |
| `quality_dimension` | `completeness`, `uniqueness`, or `validity`, present only on data-quality findings |
| `status` | `regularity` (a structure that holds) or `deviation` (a departure from an expectation) |
<!-- /generated:facet-fields -->

Facets by finding type (a dash is an absent `quality_dimension`):

<!-- generated:facets-by-type -->
| Type | Scope | Object | Support | Conditionality | Temporality | Quality | Status |
|---|---|---|---|---|---|---|---|
| `missing_values`, `sentinel_values` | `column` | `distribution` | `exact` | `unconditional` | `atemporal` | `completeness` | `deviation` |
| `predictable_missingness` | `column` | `distribution` | `model_based` | `unconditional` | `atemporal` | `completeness` | `regularity` |
| `incomplete_followup` | `columns` | `distribution` | `model_based` | `segment_conditioned` | `ordered` | `completeness` | `deviation` |
| `value_concentration`, `modal_share`, `spike_cells`, `outcome_distribution` | `column` | `distribution` | `exact` | `unconditional` | `atemporal` | — | `regularity` |
| `hotspot` | `columns` | `distribution` | `approximate` | `unconditional` | `atemporal` | — | `regularity` |
| `categorical_role`, `identifier_role` | `column` | `role` | `inferred` | `unconditional` | `atemporal` | — | `regularity` |
| `uniqueness` | `column` or `columns` | `relation` | `exact` | `unconditional` | `atemporal` | `uniqueness` | `regularity` |
| `duplicate_rows`, `near_duplicate_rows` | `rows` | `structure` | `exact` | `unconditional` | `atemporal` | `uniqueness` | `deviation` |
| `format_variation`, `boundary_mass`, `content_anomaly` | `column` | `distribution` | `exact` | `unconditional` | `atemporal` | `validity` | `deviation` |
| `heaping`, `digit_preference`, `benford_deviation` | `column` | `distribution` | `approximate` | `unconditional` | `atemporal` | `validity` | `deviation` |
| `series_structure` | `column` | `temporal_behaviour` | `approximate` | `unconditional` | `ordered` | — | `regularity` |
| `row_inconsistency` | `columns` | `distribution` | `exact` | `unconditional` | `atemporal` | — | `deviation` |
| `functional` | `columns` | `relation` | exact, or approximate when the mapping has violations | `unconditional` | `atemporal` | — | `regularity` |
| `affine`, `arithmetic_identity`, `leakage_signature`, `statistical`, `entity_groups`, `entity_continuum` | `columns` | `relation` | `approximate` | `unconditional` | `atemporal` | — | `regularity` |
| `predictive` | `columns` | `relation` | `model_based` | `unconditional`; `segment_conditioned` in the piecewise form | `atemporal` | — | `regularity` |
| `order_constraint` | `columns` | `relation` | exact, or approximate when the order has violations | `unconditional` | `atemporal` | — | `regularity` |
| `order_violation` | `columns` | `relation` | approximate | `unconditional` | `atemporal` | — | `regularity` |
| `model_failure` | `columns` | `relation` | `model_based` | `segment_conditioned` | `atemporal` | — | `regularity` |
| `if_then` | `columns` | `relation` | exact, or approximate when the rule has violations | `value_conditioned` | `atemporal` | — | `regularity` |
| `period_association` | `columns` | `relation` | `approximate` | `segment_conditioned` | `change_across_segments` | — | `regularity` |
| `gap`, `sequence_gap`, `partial_period` | `sequence` | `structure` | `exact` | `unconditional` | `ordered` | `completeness` | `deviation` |
| `missing_combinations` | `columns` | `structure` | `exact` | `unconditional` | `atemporal` | `completeness` | `deviation` |
| `interval_variation` | `sequence` | `distribution` | `exact` | `unconditional` | `ordered` | — | `deviation` |
| `column_ordering` | `column` | `structure` | `exact` | `unconditional` | `ordered` | — | `regularity` |
| `residual_shift`, `level_shift`, `trend_change`, `variance_change`, `slope_break`, `regime_contrast` | `sequence` | `temporal_behaviour` | `model_based` | `unconditional` | `change_across_segments` | — | `regularity` |
| `long_format` | `frame` | `role` | `inferred` | `unconditional` | `atemporal` | — | `regularity` |
| `extreme_value` | `column` | `distribution` | `exact` | `unconditional`; `value_conditioned` within a categorical subset | `atemporal` | — | `deviation` |
| `categorical_outlier` | `columns` | `distribution` | `approximate` | `value_conditioned` | `atemporal` | — | `deviation` |
| `transient_excursion`, `spike_contrast` | `sequence` | `temporal_behaviour` | `approximate` | `unconditional` | `change_across_segments` | — | `deviation` |
| `step_discontinuity` | `columns` | `relation` | `approximate` | `unconditional` | `atemporal` | — | `deviation` |
| `duplicate_encoding` | `columns` | `relation` | `exact` | `unconditional` | `atemporal` | — | `regularity` |
| `predictor_drift` | `columns` | `distribution` | `model_based` | `unconditional` | `change_across_segments` | — | `regularity` |
| `joint_distribution_change` | `sequence` | `distribution` | `model_based` | `unconditional` | `change_across_segments` | — | `regularity` |
| `axis_shape` | `columns` | `relation` | `approximate` | `unconditional` | `ordered` | — | `regularity` |
| `ordered_partition` | `sequence` | `temporal_behaviour` | `model_based` | `segment_conditioned` | `change_across_segments` | — | `regularity` |
| `one_way_flag`, `entry_block`, `exit_block`, `first_activity` | `columns` | `temporal_behaviour` | `exact` | `unconditional` | `ordered` | — | `regularity` |
| `group_contrast`, `conditioned_association`, `partitioned_shape`, `level_contrast`, `slice_shift`, `outcome_contrast` | `columns` | `relation` | `approximate` | `segment_conditioned` | `atemporal` | — | `regularity` |
| `trajectory_slice` | `columns` | `relation` | `approximate` | `segment_conditioned` | `ordered` | — | `regularity` |
| `concentration_over_time`, `outlier_entity`, `entity_specialists` | `columns` | `distribution` | `exact` | `unconditional` | `atemporal` | — | `regularity` |
| `entity_misfits` | `columns` | `distribution` | `approximate` | `unconditional` | `atemporal` | — | `deviation` |
<!-- /generated:facets-by-type -->

Consumers can filter on facets with `report.select(...)` (one keyword
per facet) and read them as columns of `report.findings_frame()`.

## Selection and ranking

Detectors assign each finding an `interestingness` score on their own
scale. Selection does not silently replace it. The report's
`interestingness` is the selection score — the mean of the detector's
score and a ledger evidence score computed from validation quality,
effect strength, specificity, and simplicity — and the detector's
original score is preserved in `detector_interestingness`. Findings
are ordered by the selection score, and the same order decides which
findings survive the `max_findings` cap — with one exception: when
the distinct candidates exceed the cap, survival is decided by the
statement-class rationing described under "Consolidation and
selection" below. The findings array's presentation order (report
band, then score) does not change either way.

Four adjustments keep exact-but-expected statements from outranking
substantive ones:

- A functional dependency whose inputs contain an exact unique key
  holds by construction. Its selection score is multiplied by 0.6,
  and its evidence carries `triviality: "implied_by_unique_key"` with
  `triviality_factor: 0.6`. Near-unique (dirty) keys imply nothing and
  do not trigger the demotion. The FD lattice also screens
  near-unique determinants out during discovery, so plain FDs rarely
  reach this rule; it binds the producers that do not screen, such as
  arithmetic identities over a key column.
- An exact functional dependency's detector score is the lower of
  `0.5 + 0.35 × breadth` and its RFI clamped to [0, 1] (next
  bullet). Breadth is the
  number of distinct determinant tuples (`lhs_distinct` in the
  evidence) divided by the verified rows. A mapping verified over
  40 repeated inputs scores lower than the same mapping verified
  over 600 distinct inputs — and a near-unique determinant's RFI
  is close to what chance alone predicts, so breadth by itself no
  longer lifts such a dependency's score.
- Functional-dependency evidence carries `fi` (the fraction of the
  target's entropy the determinant accounts for),
  `expected_fi_chance` (the fraction expected under independence,
  from the exact hypergeometric expectation of the plug-in
  estimator for the observed margins), and `rfi` = `fi −
  expected_fi_chance`: the reliable fraction of information of
  Mandros, Boley & Vreeken (KDD 2017). An approximate dependency's
  detector score is `min(0.72, rfi clamped to [0, 1])`, and per
  target the reported
  approximate dependency is the eligible candidate with the
  highest RFI — a column joins the determinant only when it raises
  the chance-corrected score, not merely when it trims the
  violation count. The dependency search reports in its coverage
  when the standard budget widens to size-3 determinants or
  three-column keys for a target that no smaller determinant or
  key explains.
- Key candidates are scored from the `plausibility_score` their
  evidence already records (type affinity, name tokens,
  completeness): the primary-key candidate's detector score is
  `0.3 + 0.65 × plausibility`. An integer column named like an
  identifier scores 0.95; an all-distinct float measurement scores
  about 0.61, and its interpretation says to treat it as a
  distinct-count check rather than a join key.
- Producers may declare a demotion the ledger applies: when a
  producer knows its finding restates the file's own structure, it
  records `triviality` (a reason) and `triviality_factor` in its
  evidence metrics. The ledger multiplies every applicable factor —
  declared ones and its own key-implied rule — into the selection
  score and writes the consolidated reasons and factor back to
  every evidence record of the finding. Declared bars today, each
  with factor 0.6: `continuous_measure_key_candidate` (uniqueness
  and identifier-role findings on float columns — a measurement
  that happens to be all-distinct is not a join key),
  `capitalization_only_format_mix` (a format finding whose two
  dominant patterns differ only in letter case; shape or separator
  changes that block parsing are not demoted), and
  `long_format_encoding` (a functional dependency from a verified
  long-format frame's measure column to its attribute column,
  which holds because the levels occupy disjoint value ranges;
  the same reason covers the layout's predictive restatements —
  the attribute predicted from the pooled measure, or the pooled
  measure predicted with the attribute among its inputs). The
  frame model declares one more, applied to findings ahead of the
  ledger: `scaffolding_subject` (a finding whose whole subject is
  scaffolding columns — index, identifier, timestamp, or
  timestamp-part roles). Columns the time axis determines are
  `timestamp_part` columns before the passes run and are no pass's
  subject, so their restatements are not produced; a one-to-one
  recoding's redundant side (a label beside its numeric level code)
  is no pass's subject or input either.

Demotion is the only triviality action: findings are never dropped
for being trivial, only ranked lower, with the reason recorded in
their evidence.

## Public structure

Each finding contains:

- `id`: derived from the canonical statement, independent of rank and detector ID;
- `category` and `type` (every finding carries both; the type is part
  of the canonical statement the `id` is derived from);
- `subject`: `columns`, optional `inputs`, `target`, and comparison `unit`;
- `specification`: form, conditions, outcome, and the definitions needed to
  interpret a reference or comparison;
- `claim`: a readable description qualified by its measurements. When
  the caller declares display labels (`hints.labels`), claims and
  interpretations name columns by their labels. Substitution is
  scoped to each finding: a finding's prose uses a column's label
  only when the finding's own `subject` or `specification` names
  that column, so a column whose raw name is also an ordinary word
  (such as `count`, `total`, or `rows`) is never replaced in prose
  that merely uses the word or talks about a different column. A
  label is presentation only — `subject`, `specification`, and
  `evidence` keep the raw column names, and the `id` is unchanged,
  because it is derived from the canonical statement rather than
  the claim text;
- `evidence`: separate records from contributing detectors and verifiers;
- `interestingness`: the selection score described above, not a probability;
- `detector_interestingness`: the score the producing detector assigned;
- optional `interpretation`.

Predicates carry a column, an operator (`eq`, `ne`, `lt`, `le`, `gt`, `ge`), and a
typed scalar value. Conjunctions are lists. Numeric strings remain strings.
Temporal predicates can explicitly compare a `day_index` transformation. Numeric
bin boundaries retain their actual values rather than rounded display strings.

Each evidence record has `method` (detector, algorithm, provenance), `basis`
(`measured`, `estimated`, `inferred`), `scope`, `validation`, and `metrics`.
Scope records full/sample/unspecified coverage, population and evaluated counts,
and missing-value handling. Validation identifies direct comparisons,
cross-validation, diagnostic holdout or diagnostic partition, and whether those
results were used during selection. These dimensions replace `confidence`.

An exact comparison on sampled rows is not a full-population guarantee. Inferred
roles remain inferences even when the supporting counts cover the full dataset.
When the functional-dependency or duplicate-encodings pass verifies a
zero-violation mapping on a row sample, the claim calls it a sample-scoped
candidate, names the sampled and population row counts, and avoids full-table
exact wording; the evidence carries `sampled: true` and `population_rows` on
the same basis. Full-data verification keeps the exact wording.

Some finding types carry a bespoke evidence payload in `metrics`: a table
whose columns are specific to that type, so the claim can be inspected
without a follow-up query. Payloads are capped per type; the scalar
metrics always carry the full counts the payload samples. In Markdown
each payload renders as a table under its finding. The payloads defined
so far:

- functional dependencies (`functional_dependency`,
  `approximate_fd`): `mapping` — rows of `{key, value, rows}`. For an
  approximate dependency these are the keys mapping to more than one
  value, worst ambiguity first (up to 8 keys, 3 values per key), with
  `mapping_ambiguous_keys` and `mapping_keys` giving the totals; for
  an exact dependency, the 8 largest keys with their single value.
  Above 100,000 distinct keys no mapping is collected and
  `mapping_omitted` says why.
- level shifts (`level_shift`): `segments` — the full training
  segmentation the finding is drawn from, rows of `{segment, from,
  to, rows, mean}`.
- trend changes (`trend_change`): `segments` — the two fitted
  segments, rows of `{segment, from, to, rows, slope}`.
- variance changes (`variance_change`): `segments` — the two
  segments of the split, rows of `{segment, from, to, rows, mean,
  variance}`.
- axis shapes (`axis_shape`): `reversal_blocks` — the named
  reversal blocks, rows of `{at, at_label, drop, drop_iqr}`: the
  axis value at the block, its display label, the bin-median move
  against the trend, and that move as a share of the response's
  interquartile range. The ordered-axis battery's changes
  findings (`level_shift`, `trend_change`, `slope_break`,
  `regime_contrast`, `spike_contrast`) carry no bespoke payload;
  their evidence metrics carry the located breakpoint or window,
  the segment or window means and slopes, the shuffled-axis
  calibration, the Benjamini–Hochberg q-value and family size,
  and a `corroboration` list naming the other statistics that
  fired at the same event and were merged into the statement.
- all three breaks findings also carry `breakpoint_range_start`
  and `breakpoint_range_end` (with `breakpoint_range_start_raw` /
  `breakpoint_range_end_raw` in axis units): the located range of
  the changepoint — every split whose two-segment squared error is
  within 3.84 residual variances of the best split's, read off the
  detection scan's own cost curve — alongside the point estimate
  in `breakpoint`. The claim states the range with the point
  estimate as the best estimate.
- unscanned series (`unscanned_series`): `unscanned_series` —
  rows of `{series, prescore}`, one per series the breaks pass
  prescored but did not scan in depth past its series cap, in
  prescore order (highest first, ties by column position). The
  evidence also carries the cap and the eligible, examined, and
  unscanned counts.
- duplicate rows (`duplicates`): `duplicate_groups` — the largest
  duplicate groups (up to 10), rows of `{values, rows, first_row}`,
  where `values` renders the group's first row over the compared
  columns (first 8, joined with ` | `).
- predictor drift (`predictor_drift`): `periods` — one row per
  period with its range, row counts, and drift scores.
- entry and exit blocks (`entry_block`, `exit_block`) and first
  activity (`first_activity`): `entity_spans` — one row per entity
  of `{entity, first_period, last_period}`, with
  `first_activity_period` added on the first-activity finding, up
  to 200 entities and any remainder counted in
  `entity_spans_truncated`. The payload rides on the
  first-activity finding when it is reported, and otherwise on
  the block finding with the largest count. Block findings also
  carry `period_labels`, `entries_per_period`, and
  `exits_per_period` as aligned arrays over the axis.

New detectors define their payload shape with the finding type; there
is no shared envelope beyond the metrics map itself.

## Report outputs

The same ledger is available in four forms:

- **JSON** (`report.data`, `report.to_json()`): the complete record —
  findings with every evidence record and metric, column cards, groups,
  selection counts, and coverage. The contract is
  `docs/report-schema.json`, validated against live reports in the
  test suite. Findings are addressable without rendering the whole
  record: `report.finding(id)` returns one finding (or None), and
  `report.select(category=, type=, column=, target=)` returns the
  findings matching every given filter, in report order.
  `report.to_json(max_chars=N)` renders a size-budgeted view that
  degrades in a stated order — findings past the budget collapse to
  `finding_index` entries (id, category, type, columns,
  interestingness, claim), then column cards collapse to
  `column_names`, then coverage details truncate and finally drop
  to status only — and carries a `budget` record stating what was
  cut. The view never exceeds `max_chars`. Two profiles of a table
  compare directly: `report.diff(other)` matches findings by their
  stable `id` and returns the findings `other` added, the ones it
  removed, the ones whose claim or interestingness changed (with
  the old and new values), an unchanged count, and any per-pass
  coverage status changes. Evidence internals are not diffed — a
  finding whose evidence changed but whose claim and score held
  counts as unchanged. The diff also compares the column cards,
  under `columns`: the columns `other` added and the ones it
  removed (by name, with card dtype and role), the columns whose
  card dtype changed (`retyped` — stated distinctly from a
  removal plus an addition), and, for columns present in both
  with an unchanged dtype, the card quantities that moved, each
  with its before and after values, the absolute change, and the
  relative change where one is meaningful: always for counts,
  shares, the standard deviation and the zero count, and for a
  location (mean, median, minimum, maximum) only when neither
  profile holds a negative value, since a ratio of locations
  that cross or sit near zero carries no information. A changed
  mean also carries `standardized`, the shift in pooled standard
  deviations. The compared quantities are the card pass's exact
  counts — rows, nulls and their share, distinct values — and,
  for numeric columns, the mean, standard deviation, minimum,
  median, maximum, and zero count the card carries; the card
  carries no sum, so none is reported, and the rest of the card
  is not diffed. `other` must be a report: pass
  `onceover.profile(other_df)`, not the frame (a frame raises
  `TypeError`). Column identity is by name, so a renamed column reads
  as a removal plus an addition, and row-level changes are not
  compared. Each digest line names the one finding that speaks
  for its fact, so a line can be expanded with
  `report.finding(id)`.
- **Markdown** (`report.to_markdown()`): the headline and overview,
  then each finding's claim followed directly by its evidence. An
  evidence block names the detector and algorithm, the validation
  method, and the rows evaluated, then lists the scalar metrics as
  `key=value` pairs (first 12; the JSON carries the rest). A metric
  whose value is a list of flat records — per-period coefficients, for
  example — renders as a table under the finding, capped at 20 rows.
  Piecewise-linear leaves keep their equation rendering and are not
  repeated as a table. Column cards and coverage close the document.
- **Digest** (`report.to_digest(chars)`): a context-budgeted
  plain-text briefing for a single pass of reading — a header line
  (rows, columns, finding count, schema version), then sections by
  reader question (what a row is; what is wrong; what is redundant;
  what relates to the target, when one is designated; other
  relationships; anomalies; not examined), each with its own share
  of the budget, a section that cannot fill its share passing the
  remainder to the sections still holding facts. Inside a section,
  findings are merged into facts — one line per distinct set of
  stated columns, the exact form of a fact standing for its
  statistical restatements; a statement about rows or about the
  whole frame (duplicate rows, a long-format layout) is its own
  fact even when its columns are those of a relation — and each line is the representative
  finding's claim, its numbers at three significant figures,
  followed by that finding's id. Weak tested associations collapse
  into a single counted line. When the lines exceed the budget,
  the briefing ends by stating how many facts were omitted and how
  to retrieve them; it never exceeds the budget. The briefing is
  an index into the ledger, not a replacement for it.
- **DataFrame** (`report.findings_frame()`): one row per finding with
  `id`, `category`, `type`, the facet columns (`scope`, `object`,
  `support_kind`, `conditionality`, `temporality`,
  `quality_dimension`, `status`), `columns`, `inputs`, `target`,
  `interestingness`, `claim`, `n_evidence`, the primary evidence
  record's `basis`, and `detector_interestingness`, in report order.
  It is an index for sorting and
  filtering; the measurements themselves stay in the JSON findings.

### Records repeated with small differences

The near-duplicate statement compares rows on every column but
one, so a record entered twice with a typo in two fields (the
name and the email of one customer), or with a typo and a figure
that has since moved, escapes it. The `row_consistency` detector
also compares rows field by field, as in record linkage. Every
column takes part except a non-text column unique on every row (a
surrogate id); a text column unique on every row, such as an email
address, is an identifier and is compared.

Candidate pairs come from blocks on single fields: each field's
exact value, and the first and last four characters of each text
field of eight characters or more. A pair is a candidate when any
one of these agrees, so a duplicate whose spend has moved, or a
table whose other fields are coarse, is still paired by its text.
A block of more than 50 rows is skipped, and at most 2,000,000
candidate pairs are compared (the coverage entry says how many).
Each field of a candidate pair is equal, similar (a text value at
most two edits from the other and with one minus the edit
distance over the longer length at least 0.75, on lowercased
text) or different. Each level adds the log of how much more often
it occurs in a duplicate pair (0.9, 0.07 and 0.03 for text; 0.95
and 0.05 for other fields) than in a random pair, the random rates
estimated on 20,000 random row pairs. Values are compared, not
hashes. A pair is stated when its score is at least ln(10 n), at
most one field differs outright and at least two are not equal.

Pairs are joined into clusters, and the rows beyond one per
cluster are stated as a `near_duplicate_rows` finding (algorithm
`record_linkage_score`) when they reach the near-duplicate bar
and the pairs number at least four times the chance baseline. The
baseline is the number of random pairs expected to pass the same
rule if the fields agreed by chance independently of one another,
and the claim says that it rests on that assumption: fields that
move together, such as a postcode and a surname, make chance
agreement more common than it says. The evidence carries the
compared and varying columns, the pairs in which each column was
similar or different, the pair, cluster and row counts, the score
threshold, the candidate count and the baseline.

### Partitioned scatterplot shapes

Select `detectors=["partition_scagnostics"]` for `partitioned_shape`
findings. Each identifies the two plotted columns and the columns in
the partition rule. Read `evidence[0].metrics.partition_scagnostics`
for separate discovery and validation scores and group counts, plus
the adjusted permutation p-value. For squared Spearman, signed
correlations distinguish increasing and decreasing groups. Coverage
states how many rows, pairs and candidate rules the pass examined.
See the [methodology chapter](book/methodology/partition_scagnostics.ipynb)
for the scoring and assumptions.

### Heavy upper tails

The outlier scan reports its largest values when they sit far beyond
the bulk, as candidates for an entry or unit error. A loss column
drawn from a power law with tail index 1.8 has such values in every
sample, and they are the observations a reserve depends on. For each
whole-column high-side extreme statement, the scan fits the column's
upper tail, leaving out the statement's own rows, with the Hill
estimator over the top 1%, 2.5% and 5% of
its positive values (at least 500 positive values, at least 20 order
statistics each). When the 2.5% estimate is at most 2.5, the three
estimates agree within a ratio of 1.3, and the statement's cluster is
a plausible draw from the fitted tail, the statement is replaced by a
`value_concentration` statement (algorithm `hill_tail_index`) that
the column's upper tail is as heavy as a power law, with the index,
its range over the three shares, and, below or near an index of 2,
that a power law there has no finite variance. The cluster is a
plausible draw when a Poisson count with the fitted tail's expected
number of values at or beyond the cluster's innermost extreme reaches
the cluster's size with probability at least 0.05
(`cluster_probability` in the evidence). Two values against an
expectation of about 2 qualify; three values against an expectation
of 0.1 do not, and stay an extreme-value statement. When the values
pile up against the column's minimum (the lowest tenth of the bottom
decile's range holds at least 5% of the decile's values, or a tenth
of all values sit at the minimum), the statement also names the
minimum as a lower bound (`lower_bound` in the evidence).

The tail statement comes from the outlier scan, so a column gets one
only when the scan finds a whole-column cluster to restate, or when
it is the declared target. A declared purpose names no column, so a
purpose without a target does not add tail statements of its own.

The outcome account of a numeric target adds the same sentence when
the target's tail passes the first two conditions, with
`tail_index` and `tail_index_by_share` in its evidence. A lognormal
with a large spread can pass in a sample of a few thousand values;
the statement says the tail is as heavy as a power law, not that it
is one.

### Tested associations

Association statements (`associations` category, type `statistical`)
are tested, not bar-filtered. Three screens test pairs:

- numeric pairs (the `numeric_dependence` detector): Pearson and
  Spearman correlations with their t-approximation tests, and
  Chatterjee's ξ in both directions with a permutation-calibrated
  test (the permutation mean and variance of the rank-difference
  sum in closed form, normal tail). The pair's p-value is the
  smallest component p-value, Bonferroni-multiplied by the number
  of components computed.
- nominal pairs (the `association_rules` detector's pair screen):
  a G-test on the pair-complete contingency table, effect
  Cramér's V. A pair whose smallest expected cell count is below
  1 is carried untested.
- mixed pairs (a nominal column against a numeric column, same
  screen): a one-way F-test of the numeric column across the
  nominal column's levels, effect the correlation ratio η.

A pair of non-negative columns can be the time already spent and
the time still to come in spells sampled while under way (an
unemployment spell or a hospital stay in progress on a survey
date). The sampling date falls at a uniform point inside each
spell, so the two columns share a distribution, the first one's
share of their sum is uniform on [0, 1], and that share is
unrelated to the sum. Long spells are more likely to be under way,
so the mean of the sum overstates the typical spell; weighting
each row by the inverse of the sum recovers the mean of spells as
they start. The order-constraint pass, which screens pairs on a
comparable scale, also checks each pair of non-negative numeric
columns with at least 50 distinct values and 200 complete rows: a
two-sample Kolmogorov–Smirnov test must find the distributions
alike (D at most 0.05, p at least 0.01), a one-sample test must
find the share uniform (D at most 0.04, p at least 0.01), the
rank correlation between the share's distance from one half and
the sum must be at most 0.1 (or 3/√n), and the sum's coefficient
of variation at least 0.2. Two independent lognormal columns can
give a near-uniform share, but there a large sum comes from one
large part, which the last-but-one test catches. Two independent
exponential columns give exactly the same signature as spells of
gamma-distributed length, so when both columns are within
distance 0.03 of an exponential and uncorrelated, the pair is
stated only when a column name contains elapsed, residual,
remaining, since, until, left or so_far. The statement (type
`statistical`, form `in_progress_spells`) gives both medians, the
mean of the sum and the length-weighted (harmonic) mean. It says
which column is the time spent only when the names say so
(elapsed, since, so_far or spent against residual, remaining,
until, left or to_go): the two parts have the same distribution,
so the data cannot tell them apart.

Each screen Benjamini–Hochberg-corrects over the pairs it tested
in the run (for the numeric screen under a pair cap, the tested
family is the survivor list the detailed statistics cover; the
coverage entry states the family size). A tested pair is stated
as a finding in one of two tiers, recorded as `tier` in the
evidence beside `p_value` and `q_value`:

- **strong**: q ≤ 0.05 and the effect at or above the 0.5 bar
  (maximum of |Pearson|, |Spearman|, ξ in both directions for
  numeric pairs; V or η for the pair screens);
- **weak**: q ≤ 0.05 and the effect below the bar. Weak findings
  carry the full evidence in the report JSON; in the digest they
  collapse into a single line with their count and strongest
  examples.

Every pair a screen computed statistics for — stated or not,
tested or not — is in the report's `associations` table
(`report.associations()` as a DataFrame): the pair, its kind, the
pair-complete row count, its effect sizes, its raw and adjusted
p-values, and its tier. Pairs involving frame-role scaffolding
columns are in the table but, as before, earn no finding.

A correlation describes the middle of a pair's joint distribution
and says little about its tails. Two columns with a correlation of
0.3 can land in their top 1% on the same row five times as often as
normal (Gaussian) dependence at that correlation implies. The
`joint_tails` check, run with the numeric screen, compares those
corners directly. It turns each column into normal scores (ranks
mapped through the normal quantile function, so the columns' own
distributions do not matter), takes their correlation as the
Gaussian dependence that matches the pair, and counts the rows in
each corner (both high, both low, one high with the other low) at
the 5% and 1% tail levels. The count a Gaussian copula at that
correlation implies for each corner is computed exactly from the
bivariate normal. A corner is stated when it holds at least ten
rows, at least twice the implied count, and the Poisson probability
of at least that many rows under the implied count is at most
1e-5. Rows that come in long runs of the tail (two persistent
series in the same excursion) make that count vary more than a
Poisson count, so both counts are first divided by
1 + 2 Σ r_a(k)·r_b(k), the variance inflation from the tail
indicators' autocorrelations in row order; rows in no particular
order have none. Both columns need at least 200 distinct values,
and each tail must hold within 20% of its nominal share of rows: on
a column with few values the tails are a handful of tied values,
and the Gaussian benchmark, which assumes continuous columns, does
not apply. The pairs are the target against every other
numeric column, or every numeric pair on a frame with at most 12
numeric columns and the pairs that association statements name
otherwise; pairs whose normal-score correlation passes 0.9 are left
out. The statement (type `statistical`, form `joint_extremes`)
gives the corner that matches the correlation's sign at its most
extreme stated level: the rows in it, how often one column is in
its tail when the other is, and what Gaussian dependence implies.
It then names the other stated corners. Each corner's counts, the
implied count, the ratio, the inflation and the probability are in
the evidence under `corners`.

Strong statements are unconditional, so they carry a Simpson
reversal check. For a strong pair with a signed effect, the
screen asks whether the pooled direction reverses inside every
usable stratum of another categorical column (a stratifier:
2–8 observed levels, not one of the pair's columns and not
withheld by frame role; a stratum is usable with at least 30
pair-complete rows and a defined effect, and the usable strata
must together cover at least half of the pair-complete rows).
Signed effects are the numeric pairs' larger correlation
(Pearson or Spearman, checked when it reaches 0.3 in absolute
value — below that the pair's strength is the unsigned ξ and
there is no material direction), point-biserial correlation for
a mixed pair whose nominal side has two observed levels, and
the log odds ratio for a nominal pair that is 2×2 on the
observed levels. Cramér's V beyond the 2×2 case and the
correlation ratio η over more than two levels are unsigned:
they have no direction to reverse and are not checked.

When every usable stratum's effect has the opposite sign to
the pooled effect and the combined within-stratum effect
differs from zero at |z| ≥ 3.84 (a Bonferroni bar at family
alpha 0.05 over the 400-evaluation budget), a qualification is
appended to the claim. The z bar matters when the association
vanishes inside the strata: the within effects are then noise,
both signs come out opposite to the pooled sign about a quarter
of the time with two strata, and without the bar the claim would
say the direction reverses when it does not. The qualification
names the stratifier and states the pooled and within-stratum
effects with their signs, and the finding's evidence gains a
`simpson` payload: the statistic, the pooled effect, the
stratum-weighted within effect (Fisher-z average for
correlations, inverse-variance weighting for log odds ratios)
and its z against zero (`within_z`), the per-stratum levels
with row counts and effects, the usable and total stratum
counts, and the share of
pair-complete rows the usable strata cover. Binary statistics
also name the level coded as 1 (`coded_level`, or
`coded_level_a` / `coded_level_b` for the odds ratio), so the
direction is interpretable. The finding is never removed,
demoted, or re-tiered, and the associations table is unchanged.
At most 24 stratifiers are considered per pair and 400
pair×stratifier evaluations run per screen; when a bound stops
a check, the screen's coverage entry says so.

The same check also tests the vanishing form. When no reversal
fires, a stratifier qualifies when every usable stratum's
effect is small (at most 0.15 for a correlation, 0.35 for a log
odds ratio) and the combined within-stratum effect is
certified near zero: its magnitude plus 1.96 standard errors
on the combining scale stays below 0.10 (Fisher-z scale; 0.22
for a log odds ratio). That is an equivalence statement, not a
failure to reach significance — the stratum sizes set the
achievable bound, so the form fires only when the data can
certify the absence. A qualification is appended to the claim,
the evidence gains a `simpson` payload with `form: vanishing`
and the certified bound (`within_bound`), and the fact is the
mirror of a reversal: the pooled association is carried by
differences between the stratifier's levels, not by a relation
within them. The pooled effect must itself be material (0.3
for a correlation, 0.69 for a log odds ratio) or there is
nothing to explain away.

Either outcome is also emitted as a finding of its own
(`associations` category, type `conditioned_association`, form
`reversal` or `vanishing`): the conditioned fact is often the
most interesting fact about the pair, and as a qualification
alone it appears only as a footnote to a claim the reader may
never reach. The standalone finding names the pair and the
stratifier, states the pooled and within-level effects, and
carries the same `simpson` payload (with its `form`) as its
evidence. The two screens that run the check
(`numeric_dependence` and `association_rules`) count both
outcomes in their coverage entries. Conditioned findings are
not recountable by `report.verify`: their statistics are
stratified recomputations over the screen's row universe, and
no checker is registered for them, so they read as
not checkable.

The Simpson check stratifies by a categorical column with at most
8 levels, and needs every level to reverse. Panel data, where each
row is one entity in one period (a store in a week), has a
different stratifier: the entity, with dozens or thousands of
levels and a few dozen rows each. With a designated target, the
`numeric_dependence` screen also checks each column of the
two-column keys the keys pass found, when the column has at least
3 levels and 3 rows per level on average. For each numeric
predictor whose pooled Spearman correlation with the target is at
least 0.3 in magnitude, the within-entity correlation is the
correlation of the ranks after each level's mean rank is
subtracted from both columns, the fixed-effects form of the same
statistic, with Fisher's z on `n - k - 2` degrees of freedom for
`n` rows in `k` levels. A finding (type `conditioned_association`,
form `within_entity`) is stated in two cases. The outcome
`reversal`: the within correlation has the opposite sign, is at
least 0.1 in magnitude, and clears a Bonferroni bar over every
predictor-by-column test at a family alpha of 0.01. The outcome
`between`: the upper end of the within correlation's 99%
interval, in the pooled direction, is below half the pooled
correlation, so at least half of the pooled association lies
between levels. At most 5 are kept. The evidence carries
`entity_column`, `pooled_rho`, `within_r` with its interval and
z, `bar`, `rows`, `levels` and `outcome`, and the dependence
screen's coverage entry states the predictors and key columns
examined. The within correlation is descriptive: columns other
than the pair that vary within the entity are not held fixed.

### Group contrast

A group contrast (`associations` category, type `group_contrast`)
answers a different question from the pair screens: how one
declared subset of the rows differs from the rest of the table.
The caller declares the group through `hints.contrast` — either
`{"column": <boolean column>}` (the true rows; a 0/1 column's 1
rows), `{"column": <column>, "value": <scalar>}` (the rows where
the column equals the value), or the short forms `"<column>"` and
`["<column>", <scalar>]`. The `group_contrast` detector is in
the default set with the `hints` trigger: without a declaration it records a skipped coverage
entry, and a declaration that cannot name two populations (an
unknown column, a value of a kind the column cannot hold, an
empty group, a group covering every assigned row, or fewer than
10 rows on a side) is likewise a coverage entry, not an error.

A declared group can be spread unevenly over another categorical
column that shifts the same measures, as when most treated samples
were run in one batch and most controls in another. The group
contrast then repeats that column's effect on every measure it
moves. Once the contrasts below are computed, each categorical
column with 2 to 8 levels (a numeric column, integer or float,
counts when it has at most 8 distinct values; the count stops at
the ninth) whose Cramér's V with the group lies
between 0.2 and 0.95, at a chi-square p of at most 1e-3, is
checked: each contrasted numeric measure's group-minus-rest
difference is recomputed within its levels and pooled with
inverse-variance weights, over the levels where each side has at
least 3 rows, which must cover at least half the rows. A
difference holds when the pooled within-level difference is at
least 3 standard errors from zero, keeps its sign and keeps at
least half its size, and reverses when it is at least 3 standard
errors from zero with the opposite sign. A difference still at
least 3 standard errors from zero with its sign but under half its
size is weakened. Below 3 standard errors, it is gone under 2 and
weakened between 2 and 3, and these two are laid to the column only
when the column itself shifts the measure once the group difference
is removed (chi-square p at most 1e-3); a difference no longer clear
of zero on a measure the column does not move is listed as such, not
laid to the column. Every measure
checked appears in exactly one of these groups in the claim. The column that
removes the most differences is named in a statement (type
`group_contrast`, form `mixed_grouping`) that gives the group's
share in its levels and lists the measures that still differ and
those that do not. The contrast statements on those measures, and
a level contrast that lists them across measures, are qualified in
place as unadjusted, with the within-level difference, under
`adjusted_for`, `adjusted_difference` and `adjusted_se` in the
evidence. This is the one way declaring a contrast changes
another finding. In the across-measures level contrast, a median
shift against a median near zero (below a quarter of the pooled
interquartile range) is given in pooled interquartile ranges
rather than as a percentage, which there would run to thousands.

Each other column is compared between the group and the rest in
the terms its kind supports: numeric columns by their means and
medians, with the difference scaled by the pooled standard
deviation (Cohen's d); categorical columns by their level
shares; boolean columns by the share of true values. A
difference is reported only when the sizes support it: at least
10 known values on each side for the column, a numeric effect
of at least 0.5 pooled standard deviations or a share
difference of at least 0.10, and in every case the difference
at least 3 times its standard error (the Welch standard error
for means, the pooled standard error for shares) — so a small
group must differ by a lot before anything is stated. A numeric
column constant within both populations at different constants
is reported as a perfect separation, with `effect_size` null and
`pooled_sd` 0 in the evidence. A numeric column is also compared
on its spread and, with at most 10 distinct values, on its level
shares, so a change in shape with an unchanged centre (both
extremes of a 1-5 score doubling) is stated. The spread is each
side's mean absolute deviation from its own median (the
Brown-Forsythe scale statistic), reported at a ratio of at least
1.25 either way with the difference at least 3 Welch standard
errors (`group_spread`, `rest_spread`, `spread_ratio`,
`spread_cleared` in the evidence); level shares use the
categorical bars (`levels` in the evidence). One finding per column
carries all three readings: when the means clear their bar the
claim leads with them, and otherwise it states the unchanged
centre first and then the spread and the levels that moved.
Categorical columns with more
than 64 distinct values are not contrasted. Findings are ranked
by effect size and capped at 10; the coverage entry states the
group, the row counts on both sides (and any rows excluded for
a missing group value), how many columns were evaluated, and
how many contrasts cleared the bars. The group-defining column
is never contrasted, and a run that declares no contrast is
unchanged: the contrast adds findings only when requested, and
requesting one does not change any other finding.

A declared contrast can be near zero in the pooled table and
large inside one level of another column: a treatment that works
in one region and nowhere else. The pooled comparison averages
that away, so the contrast also checks whether the group-minus-
rest difference varies by level (`kind` `interaction` in the
evidence). The measure is the target when it is numeric, and
otherwise every numeric column with more than 10 distinct
values. The grouping columns are the other columns with 3 to 64
levels, read exactly: a string, or a number's exact value, so two
numeric levels that differ below six decimals stay two levels, and
the level is shown in its shortest exact form. At most 256
measure-by-grouping pairs are scanned, measures in column order;
when there are more, the coverage entry says how many were left out
and their levels are not tested. For each level, the difference inside the level is
compared with the same difference over all the other levels
together, z on the Welch standard errors of both, and each side
of both differences needs at least 10 values. The bar is
Bonferroni over every level tested, at a family alpha of 0.01
(two-sided normal quantile; 3.66 for 40 levels). At most 3 such
findings are kept, by |z|. The evidence carries
`grouping_column`, `level`, `level_difference`,
`other_difference`, their standard errors, `z`, `bar` and
`levels_tested`; the level is part of the statement's definition, so
two levels of one grouping column are two statements. The level's
estimate is descriptive: it is not
adjusted for other columns, and the coverage entry states how
many levels, grouping columns and measures were scanned.

### Per-level contrasts

A per-level contrast (`associations` category, type
`level_contrast`) is the group contrast's automatic
counterpart: no group is declared. The `level_contrasts`
detector scans every low-cardinality categorical column (at
most 25 distinct values) against every numeric measure and
compares each level with the pooled rest of the rows — the
comparison the pair screens cannot state, because they test
level means and are blind to a level that is off in scale or
shape while its mean is unremarkable. A level and its rest
each need at least 30 rows with both values present, and a
pair needs at least 3 distinct values overall.

Three statement forms carry the measured numbers. Form
`location`: the level's median differs from the rest's median
by at least 0.5 pooled IQRs (the IQR of the pair's rows
pooled), backed by a Mann–Whitney rank-sum test. Form
`scale`: the level's IQR is at least 1.5 times the median
IQR of the other levels, or at most two thirds of it, backed
by a rank-sum test on absolute deviations from each row's
own level median; when the medians also clear the location
bar the form is `location_scale`. The scale comparison is
made against the other levels' typical spread, not the
pooled rest's IQR: the pooled rest is a mixture, and a
mixture's IQR inflates whenever one level is shifted, which
would make every other level look narrow by comparison. Form `constant_multiple`: the level's nine
decile quotients against the rest's deciles concentrate at
one quotient at least 1.25× from 1 (quotient coefficient of
variation at most 0.025, largest decile deviation at most
0.06) — the shape of a unit error, where the quotient itself
is the actionable fact; a multiple is stated instead of the
location and scale forms for that level, only when the
rest's deciles sit on one side of zero, and only when the
level's IQR ratio moves with the quotient — same direction,
at least half its size on the log scale. A rescaling scales
the spread by the same factor as the values; a pure location
shift on a distribution bounded away from zero also
concentrates its decile quotients, but leaves the spread
unchanged, and is stated as a location contrast instead. Location and scale
p-values across the whole scan form one enumerable family
(levels × measures × the two tests) and are corrected
together by Benjamini–Hochberg; a form is stated only when
its effect bar clears and its q-value is at most 0.05. When
exactly one level of a grouping clears the location bar, the
claim adds how far the most-shifted other level sits from
its own pooled rest.

Two selection rules keep the scan from restating one fact
as several. A contrast that falls under its bar once the
pair's most extreme level on that form is set aside is not
stated: the location shift is recomputed against the rest
without the most-shifted level, and the IQR ratio against
the typical level without the widest or narrowest one. With
the extreme level counted, every other level of a small
grouping inherits a mirror contrast from it alone; the
primary level's own statement carries the fact. A grouping with exactly two levels states its contrast
once, keeping the larger effect — the two levels are each
other's rest, so a second statement would be the first one
mirrored.

With a numeric target, the pass also compares each two-level
column's difference in the target inside every level of each
other categorical column (2 to 8 levels) with the difference over
the whole table. When the rows that count as each level change
between the two groups, as when a stage cut on a severity score
moves between two eras, the target can rise inside every level
while the pooled target stays flat: rows near the cut move from
the better level to the worse one and raise the average of both.
The statement (type `conditioned_association`, form
`composition`) is made when every level with at least 10 rows on
each side (together at least 80% of the rows) moves the same way,
the inverse-variance pooled within-level difference is at least 4
standard errors and 0.2 target standard deviations from zero, the
pooled-table difference is at most half of it, and a level's
share moves by at least 0.10 between the groups (chi-square p at
most 1e-6). It gives both pooled means, each level's difference
and the level share that moved. For a two-level grouping, a
numeric column that one cut separates at 98% accuracy inside each
group is reported with the cut in each group and the accuracy it
reaches. The claim reads the change as rows moving across the cut
only when the cut moves by at least a quarter of that column's
standard deviation; otherwise it says only that the differences
inside the levels mix the change between the groups with the shift
in which rows each level holds. "Every level" is said only when
every level was compared; otherwise the claim names how many levels
had at least 10 rows on each side and lists only those. The
evidence carries the cells, the shares and the cut under `levels`
and `cut`. The pass checks at
most 200 column pairs.

Calendar parts of the frame's date axis enter the same scan
as derived groupings: day of week, month of year, and hour of
day (the last only when the axis carries times of day, not
bare dates). A calendar level is eligible only when its rows
span at least two distinct cycles — two different weeks for
a weekday, two different years for a month, two different
days for an hour — so a short extract cannot state a
"weekend" contrast observed once. Findings are ranked by
effect size and capped at 20, and at most 400 pairs are
examined; the coverage entry states the groupings and
measures considered, the pairs examined, the levels tested,
the size of the Benjamini–Hochberg family, and how many
findings were reported. The detector is in the default set:
its scans are exact quantile work in the same cost class as
the other exact passes, and it runs at every budget.

### Outcomes that wrap around

A numeric outcome can wrap: an hour of the day passes midnight, a
compass bearing passes north. Read on a line, sleep-onset hours
clustered either side of midnight have a mean near 9:30 and a middle
half from 0.5 to 23.2. The outcome account and the outcome contrasts
test the target's values for a wrap at 24 and at 360: every value
inside 0 to the period, a tenth or more of them in each end tenth of
that range, and a middle half that shrinks to at most half its
linear width once the values are unrolled around their circular
mean. Hours spread over the whole day, or clustered at midday, do
not wrap.

A wrapping target is summarised on its unrolled values and shown
back on its own scale: the account states the median, the circular
mean, the middle half and the range across the wrap ("middle half
23.6 to 0.724"), names the period, and gives the linear mean as the
figure not to use. Its evidence adds `wrap_period`,
`circular_mean` and `linear_mean`. The contrasts compare level
medians on the unrolled values and say they are read around the
circle. Other passes still read the column linearly.

### Incomplete follow-up

A binary outcome that is recorded some time after the row's own
time, such as a conversion after a click, is often extracted
before the latest rows have had the time to show it. Their
observed rate then falls toward the extract date with no change
in the true rate, and any rate or contrast that compares those
rows with earlier ones reports the shortfall as a difference. An
incomplete follow-up finding (`missingness` category, type
`incomplete_followup`) states this. The `missingness` detector
checks for it when a target is designated and the frame has a
time axis (declared by `hints.time` or detected).

The check needs three things. The target is a two-valued flag.
Another column of the same kind as the time axis (numeric, or a
date or datetime read in days) is present on the rows where the
target is true and absent where it is false, with at least 99%
agreement, and on at least 99% of the rows where it is present it
is not earlier than the time axis; it is read as the time the
outcome was recorded, and its difference from the time axis as
the delay. The delay window is the 99th percentile of the
delays, the extract is the latest event time, and the rows with
a time-axis value later than the extract minus the window are
the rows not yet followed for the full window.

The rows at or before that cutoff give the outcome rate and the
delay distribution. For each later row, the share of outcomes
already visible should be the delay distribution's value at the
row's age (the extract minus its time-axis value), which gives
an expected count for the later rows. The statement is made when
the delay distribution predicts a shortfall of at least 10% for
the later rows and their observed count is at least 4 binomial
standard errors below the earlier rate. It gives the window, the
extract, the cutoff, the earlier and later rates, and the rate
the delays predict, and says whether the observed rate matches
that prediction (within 3 standard errors) or falls further
below it, in which case part of the drop is not explained by
follow-up. The evidence carries `event_column`, `delay_window`,
`extract`, `cutoff`, `mature_rate`, `recent_rate`,
`expected_recent_rate`, `predicted_shortfall`, `drop_z` and
`fit_z`. The coverage entry of the `missingness` detector states
the check's outcome on every run that has a target and a time
axis, including when no event-time column was found.

### Observed values where a column is mostly missing

A flag often marks the rows where a column is missing (nonresponse
on `responded = 0`), and a few of those rows may still carry a
value, recovered by a follow-up or an administrative record. Those
values are the table's only evidence about the missing ones. The
`missingness` detector compares them with the values on the other
state of the flag: for each numeric column missing on 1% to 95% of
rows and each two-valued flag whose missing rates on its two states
differ by at least 50 points, with at least 20 observed values on
each state. The difference is stated as a `missing_values` finding
(algorithm `observed_by_flag`, subject the column and the flag) when
its Welch z clears a Bonferroni bar and it is at least 0.2 pooled
standard deviations. The Bonferroni family, at a family alpha of
0.01, is the column-by-flag pairs that pass the two filters above;
the filters use only where values are missing, not the values
compared.

The statement says that complete-case statistics of the column are
biased if the flagged side's observed values stand for its missing
ones, and goes no further about the missingness mechanism than what
was measured. When another numeric column correlates with the
column (|r| at least 0.3 on the observed rows), the difference at
the same value of the most correlated one is stated with its 95%
interval, from a least-squares fit on it and the flag, and read one
of three ways: the interval excludes zero (a straight-line
adjustment for that column does not account for the difference),
the interval lies inside plus or minus 0.2 pooled standard
deviations (it does), or neither (the interval is too wide to say).
The claim
names that column and says that other columns, and other forms of
it, were not checked. A gap that depends on a categorical column, or
on several columns together, is not tested. With no correlated
numeric column the claim says that it does not tell whether other
columns account for the difference. The evidence carries both means
and counts, the difference, `z`, `bar`, and `adjusted_for`,
`adjusted_difference`, `adjusted_se`, `adjusted_interval` and
`material_difference` when there is an adjusting column. The values
observed on the flagged side stand for the missing ones only if they
were observed at random within it, which the table cannot show.

### The designated outcome

Designating a target (the `target` argument) states the
outcome itself before anything about its drivers. The
`outcome_account` detector (type `outcome_distribution`,
category `concentration`) states the outcome's own
distribution: for a numeric outcome its median, mean, middle
half, and range over its finite values, in the outcome's
declared unit when one is declared; for a categorical outcome
the share and row count of each level (the eight largest in
the claim, every level in the evidence), and — when an event
is declared with the `event` hint — the event's share of all
rows and its rate on the event basis defined below.

The `outcome_contrasts` detector (type `outcome_contrast`,
category `dependencies`) states how the outcome varies across
the levels of each categorical grouping column, against the
pooled outcome rather than against the pooled rest: the
comparison a reader of the outcome asks first, which the
per-level contrasts above do not make (they compare levels of
a grouping on measures, with no designated outcome). A
grouping is eligible with at least two levels of 30 or more
rows and at least 60 rows in total; groupings past 64 levels
are not scanned, and integer columns past 25 levels are not
groupings at all — an integer column with forty distinct
values is a measure that happens to be discrete. Calendar parts of the frame's date axis
(day of week, month of year, hour of day) enter as groupings
of the same scan, under the level contrasts' gate: a calendar
level whose rows span fewer than two distinct cycles is not
a level of the grouping. A part finer than the axis's own
resolution does not enter at all — day of week requires a
sub-monthly modal gap between the axis's distinct values,
since the weekday of a monthly timestamp is an artifact of
the calendar, not a property of the rows. Grouping columns recorded after the outcome
(the `recorded_after` hint) and scaffold-derived columns are
excluded, and the coverage entry states the exclusions.

For a categorical outcome with a declared event, rates are
computed on the event basis: the rows carrying the event
level or the reference level, the target's modal other level
(for a binary outcome, every row). Each grouping is tested
by an omnibus chi-square over its eligible levels and each
level by a two-proportion z-test against the pooled event
rate; the two families are corrected separately by
Benjamini–Hochberg. A grouping enters when its omnibus
q-value is at most 0.05 and at least one level's rate differs
from the pooled rate by at least two percentage points with
q-value at most 0.05; an entered grouping states every
eligible level (at most twelve, largest rate difference
first), marking each level as a measured difference or as
beside the pooled rate. Without a declared event, contrasts
take the weaker per-level form: each level's share of each
outcome level against that outcome level's pooled share over
the eligible rows, one Benjamini–Hochberg family, stated at
the same bars, behind a chi-square omnibus over the grouping
(corrected across groupings as its own family, q-value at
most 0.05). For a
numeric outcome, each level's median is compared with the
pooled median by a rank-sum test against the rest; a grouping
enters when its Kruskal–Wallis omnibus q-value is at most
0.05 and a level's median clears half the pooled IQR with
q-value at most 0.05, and entered groupings state every
eligible level's median. The omnibus gates are the
grouping-level half of the entry rule in every form: without
them, entry rests on single levels or cells, and across the
hundreds a wide table offers, chance clears the bars on its
own.

Measured absences are stated as nulls at the same prominence
as measured differences — form `event_rate_null` for a
categorical outcome, form `location_null` for a numeric one —
but only in the pointed mode: when the caller declared
metadata (any of `gloss`, `units`, `event`, `entity`,
`recorded_after`, `purpose`, `questions`) alongside the
target. A categorical null requires the grouping's omnibus
p-value at least 0.10, every eligible level's 95% confidence
interval for its event rate to contain the pooled rate, and
every interval's half-width at most five percentage points —
a null is a measured absence precise enough to have seen a
difference, not a failure to look. A numeric null requires
every eligible level's median within a quarter of the pooled
IQR of the pooled median. Without declared metadata the
passes still state the account and the measured differences,
and their coverage entries state that nulls are not stated
and why: on an undeclared run a null would fire on any flat
grouping, including groupings whose flatness carries no
information for a reader who declared nothing.

### Level shifts against a trend

The level scans of the `ordered_axis` detector take the best split
of a series into two means. On any series that rises or falls along
the axis that split has a large t, so a trend or a change of slope
would read as a step. A `level_shift` is stated only when the step
also stands out from the trend: fitted together with a line along
the axis (or two joined lines bending at the located slope break,
when the slope scan fires), its t is at least 8, or two flat levels
fit the series better than that continuous trend does. A slope
change such as 0.8 per unit below 50 and 0.3 above is then stated as
a `slope_break` only.

### Distribution slices

`profile(df, detectors=["distribution_slices"])` searches for numeric
and categorical targets whose distribution changes inside a region of
the table. It emits `associations` findings of type `slice_shift`. The
forms are `marginal_distribution_shift` for numeric targets and
`categorical_distribution_shift` or `rare_level_shift` for categorical
targets. Use `target=` to prioritize a column. Strings, Booleans, and Polars categorical and
enum columns use the categorical comparison. Numeric counts use the
ordered comparison. Cast unordered numeric codes to strings to search
them as categories.

The pass takes a deterministic, position-based sample, split into
discovery and holdout halves independently of the values. On discovery
rows it builds conditions from supported categorical levels (up to 25
levels per column) and both sides of the numeric 12.5th, 25th, 50th, 75th
and 87.5th percentiles. It searches single conditions and conjunctions of
two conditions from different columns, including two numeric conditions
and interactions with no effect for either condition alone. The target
cannot appear in the rule. Identifier and scaffold exclusions from the
frame model apply to the automatic scan. Missing condition values are
outside the region. Missing and non-finite target values are excluded.

For each eligible numeric column, the score is the mean squared gap
between the region and complement empirical CDFs at up to 33 pooled
discovery quantiles, multiplied by the product of the two groups' shares.
For categorical columns, total variation is the sum of the positive
differences in level shares. The levels with those positive differences
form the set whose combined share rises most inside the slice. The
discovery score is the squared gap for that set multiplied by the
product of the two groups' shares. Several modest changes in the same
direction can therefore combine into a finding. [Total variation, Proposition 4.2](https://pages.uoregon.edu/dlevin/MARKOV/markovmixing.pdf)

Both groups need at least 25 eligible discovery values and at least 1%
of the discovery sample each. The largest CDF gap or categorical share
gap must reach 12 percentage points. Up to eight unique distribution
comparisons per target advance, with identical and complementary
discovery memberships counted once.

The rare-level comparison can advance up to four additional single-level
proposals per categorical target. In discovery it considers levels with
a gap below 12 points whose pooled share is at most 5%. The higher share
must be at least twice the lower share and have at least eight
occurrences. The lower share may be zero. Discovery ranks these proposals
by squared phi, which scales the squared share gap by group support and
the pooled Bernoulli variance.

Each proposal freezes its rule, target threshold, level set or single
level, and direction. On holdout it must reproduce the direction and
clear the corresponding effect floor, either a 12-point gap or the
rare-level rarity, ratio and occurrence requirements. Both need at
least 25 eligible values on each side. A one-sided Fisher exact test
and Holm correction across all proposals use a family-wise level of 0.05 under row
exchangeability. Repeated entities or serial dependence can weaken
this calibration. Numeric evidence carries both groups' quantiles
(10%, 25%, 50%, 75%, and 90%). Categorical evidence carries the
selected levels, their combined shares, and each discovery level's
holdout counts. New levels seen only on holdout count toward the
denominators and are reported separately in the level-set evidence.
The rare-level evidence gives the frozen `target_level`, both groups'
shares and occurrence counts, the percentage-point gap, the pooled
share and the high-to-low ratio. The ratio is null when the lower
share is zero. `report.rows(id, df)` extracts the region's rows with
eligible target values.

The standard and deep budgets use up to 20,000 and 50,000 rows by
default. The pass examines at most 12 categorical context columns,
12 numeric context columns, 24 numeric targets, and 8 categorical
targets with at most 25 observed discovery levels apiece. It can state
up to 20 findings. A work cap and cooperative deadline bound the scan.
Coverage gives the sample size, rules and rule × target comparisons
examined, held-out proposals and caps reached.

### Outcomes recorded on selected rows

The outcome account states the designated outcome's shares, or its
centre and spread, over the rows where it is recorded. When the
missing-values statement on the outcome names a column that decides
which rows are recorded (disease status checked for every
test-positive and one test-negative in ten), the account says so: it
names the column and the share of rows recorded on each side of the
pattern. When the statement's own pattern is a column that marks the
gaps exactly (a `verified` flag), the secondary pattern found without
that column is used, and a gap that opens along the time axis is
left to the incomplete follow-up statement. The two recorded shares
must differ by at least 20 points.

The account then gives the shares, or the mean, after each recorded
row is weighted by the inverse of its side's recorded share, on the
assumption that being recorded depends on that column alone. On the
screening example the recorded rows put disease at 32.8% and the
weighted share is 10.2%, against 10% in the generated data. The
evidence carries `selected_observation` with the column, the
condition, the recorded share on each side and the weighted figures.
Contrast statements compare against the rows where the outcome is
recorded, and say so, rather than against all rows.

### Trajectory slices

Use `profile(df, detectors=["trajectory_slices"], target="expenses")` to
search for rules that pick out different histories of a numeric measure.
Each entity contributes one curve on a common ordered grid. Rules compare
a subgroup with eligible entities outside it. A change can involve when a
measure rises, how much it varies, or how values persist across consecutive
periods even when each period's marginal distribution is the same.

```python
report = onceover.profile(
    df,
    target="expenses",
    detectors=["trajectory_slices"],
    hints={
        "time": "month",
        "trajectory_entities": [["department", "team"], ["department"]],
        "trajectory_aggregation": {"expenses": "sum"},
    },
)
```

- `time` or `ordered_axis` chooses the axis. Numeric, date, datetime, and
  declared categorical orderings are supported. Time values define the
  periods as supplied. For example, prepare a month column from daily dates
  when month is the intended period.
- `trajectory_entities` lists the grains to try in order. Each entry lists
  the key columns of one entity. With no list, the detector uses a declared
  `entity` or looks for panel grains in the frame. `target=` selects a
  numeric measure. Without it, the detector searches resolved measures.
- Each curve needs a finite value in every selected period. By default an
  entity with multiple finite values in a cell is excluded. Declare
  `trajectory_aggregation` per measure to reduce those cells using `sum`
  or `mean`. A rule attribute must have an observed value that agrees
  across its non-null observations for the entity. Unknown attributes
  exclude the entity from both sides of that rule.
- The search uses all eligible entities and every period with finite
  measure values somewhere in the input. It
  needs at least six periods and four entities on each side of a rule.
  The standard/deep budgets allow up to three/six grains, three/six
  measures, and 500,000/2,000,000 input rows. Work caps may limit which
  rules run or the number of permutations. Coverage states these limits.
- Requesting this detector on a LazyFrame or file reads the full source
  by default. Explicit source sampling controls still apply.

Findings use type `trajectory_slice` and form
`trajectory_distribution_shift`. The statement definition records the
grain, measure, axis values, reduction, and rule. The evidence carries the
curve representation (`aligned` or `entity_centered`) and the `full_panel`
comparison. This includes entity counts, the joint discrepancy, a
permutation p-value adjusted across rules and views, a histogram of the
shuffled maximum scores, and group means, medians, and percentile bands.
Curve summaries use up to 96 evenly spaced display points. The test and
row replay use every period. A `descriptive_contrast` can show a feature
of the two observed sets of curves. Its detail does not carry a
separate significance test.

The test permutes entire curves across entities. The adjusted reference
assumes exchangeable entities under the null. For example, highly
correlated entities within the same organization may call for analysis
at the organization grain.

`report.rows(id, df)` replays the rule on the supplied long-form frame and
returns contributing rows from matching complete curves on the recorded
grid. It includes `__row` positions and can return entities beyond the
discovery and holdout samples. See the
[methodology](book/methodology/trajectory_slices.ipynb) and
[case studies](book/case_studies/trajectory_slice_cases.ipynb).

### Calendar cycles of a series

The series detector reads a cycle from the autocorrelation of what a
line or a level shift leaves. A weekly cycle that is small against
persistent noise, or a yearly cycle in two years of daily data, does
not show there. On an evenly spaced date or datetime axis the periods
to look for are known, so each one the axis allows is fitted
directly: a day (steps of six hours or less, over at least four
days), a week (steps of 42 hours or less that divide a week, over at
least four weeks) and a year (steps of two months or less, over at
least 1.9 years). The fit is least squares on a line along the axis
plus up to three sine and cosine pairs per day or week and two per
year.

A cycle is kept when dropping its terms costs at least 3% of the
series' variance and the F test for those terms gives p < 0.001.
The test is deflated for the residuals' lag-1 autocorrelation at
the cycle's own frequency: by (1 + rho) / (1 - rho) for a yearly
cycle in daily data, and by about one for a weekly cycle, where
AR(1) noise has little more power than white noise. A yearly cycle
must also repeat: the series is cut into as many equal windows as it
spans whole years, and in each window the monthly means of what the
line and the other cycles leave must correlate at 0.3 or better with
the fitted cycle's monthly profile. A level collapse over one spring
projects onto the yearly terms but fails this check. Each kept cycle
is a `cycle` statement naming its highest and lowest weekday, month
or hour and the distance between them. Its evidence holds `period`
(`1 day`, `7 days` or `1 year`, spelled as the lag scan spells it),
`cycle` (`daily`, `weekly` or `yearly`), `lag_steps`, `harmonics`,
`variance_share`, `p_value`, `highest`, `lowest` and `range`.

When a cycle is kept, the trend and the persistence are read from
what the cycles leave. A trend is stated when a line explains at
least 10% of that remainder (rather than the 30% asked of the raw
series), explains more than a single level shift, and clears the
same autocorrelation-deflated t-test at p < 0.001. Persistence is
the lag-1 autocorrelation after the trend or level shift is also
removed. Both list the removed cycles under `cycles_removed`. A
trend read once the cycles are removed replaces the plain line's
trend, which partial years of a yearly cycle can bias. When no cycle
is kept, the pass works as before. In the digest each
series statement about a measure is its own line, so a cycle, a
trend and persistence are not hidden behind a change statement on
the same measure.

### Variance of what the fitted structure leaves

On a regularly spaced axis, with or without calendar cycles, the
series detector also tests what its fits leave (the trend or level
shift, and any calendar cycles) for one change in variance. The test
is the cumulative sum of squares of Inclán and Tiao with the
long-run variance of the squares in its denominator (the kappa-2
statistic of Sansó, Aragó and Carrion), a Bartlett kernel whose
bandwidth comes from the squares' own lag-1 autocorrelation, so
persistence and heavy tails in the remainder do not inflate it. Its
null distribution is the supremum of a Brownian bridge. The change is
stated as a `variance_change` statement when p < 0.01 and the
standard deviations before and after differ by a factor of at least
1.5; the location is the split where the cumulative sum departs
furthest from a straight line, inside the middle 80% of the points.
The claim names what was removed and gives both standard deviations;
the evidence carries `breakpoint`, `sd_before`, `sd_after`,
`statistic`, `p_value`, `bandwidth` and `removed`. The breaks
detector's own variance break on the same measure, read from the raw
series where the cycles and the trend move it, is then not stated,
and its coverage entry says so.

When no single change is stated, the pass checks whether calm and
variable stretches alternate, as in a series that switches between
regimes. The lag-1 autocorrelation of what the fits leave is taken
out first (u[t] = e[t] - r e[t-1]), so persistence alone does not make
the deviations cluster, and the sizes of the deviations are compared
by rank, so a heavy tail does not either. A `spells` statement is
made when the lag-1 rank autocorrelation of the sizes is at least
0.15 and its z (the autocorrelation times the square root of the
number of points) is at least 3.09. The claim gives the mean and
standard deviation of the last 2% of the points (at least 20)
against those of the whole series, since a forecast from the pooled
figures ignores which kind of stretch the series is in.

### Slice shifts

A slice shift (`associations` category, type `slice_shift`)
states that a target column behaves differently inside one
searched subset of the rows than in the table as a whole. The
group contrast above compares a subset the caller declared; this
pass searches for the subset, so its control stack is the point
of the statement. The `slice_shifts` detector is on request.

The search space is bounded. Conditions are levels of
bounded-cardinality categorical columns (string, boolean, and
integer columns with at most 25 distinct values on the sample;
at most 12 condition columns, keeping their most frequent
levels) and thresholds on numeric columns (the value above the
column's 75th or 90th percentile on the sample; at most 12
threshold columns). A slice is one condition, or a conjunction
of two — two levels of different columns, or one level and one
threshold. At the deep budget the search extends to depth 3 as a
beam: only depth-2 slices that cleared the search bars for some
target are extended, by one further categorical level. A slice
needs at least max(50, 1% of the sample) rows on the full sample
and at least 25 rows in each half of the split. Targets are
every numeric column (at most 24) and every eligible categorical
column's levels (at most 8 target columns). A slice never
conditions on its own target column. The pass runs on the shared
sample (20,000 rows at the standard budget, 50,000 at deep) and
stops at a stated work budget; its coverage entry states the
candidates evaluated, the slice definitions examined of the
total, and every cap that bound.

The sample is split deterministically into two halves. A
slice × target pair becomes a candidate when it clears a search
bar on the first half: for a numeric target, at least 15% of the
slice's rows above the target's global 95th percentile (the tail
form), or a slice median at least 0.75 IQR from the global
median (the median form); for a categorical level, a rate at
least twice or at most half the global rate, differing by at
least 0.02, with at least 5 expected positives. A candidate is
confirmed when the same form reappears on the held-out half —
tail share at least 10% and at least half the search-half share,
a median shift of at least 0.5 IQR in
the same direction, or a rate ratio of at least 1.5 (at most 0.5
in the low direction), with a rate of exactly 0 on the search
half confirmed when the held-out ratio is at most 0.25 — and
when its held-out p-value (Mann–Whitney for numeric targets, a
two-proportion z for rates) clears Benjamini–Hochberg q ≤ 0.05
across the family of candidates that cleared the search bars.
The evidence carries the search-half, held-out-half, and
full-sample statistics, the p- and q-values, and the candidate
counts; the validation method is the diagnostic holdout. The
claim states the full-sample figures.

Three selection rules then apply. Slices with identical row sets
are one statement, kept at the shallowest description. A deeper
slice whose row set is at least 90% the same as a shallower kept
slice for the same target is demoted as a restatement, not
removed. Findings are ranked by absolute effect size with
support, capped at 20 in all and at 8 per target column; a large
ratio on a small absolute difference never reaches the statement
on the ratio alone, and one target's family of near-restatements
cannot fill the statement cap. For a
numeric tail statement whose slice concentrates the target's
extreme values — at least 3 times its row share of the top-1%
values, and at least 8 such values — the claim adds that share:
a small slice can carry most of a column's extremes, and that is
part of what the statement says. A slice defined by what the
target means (the distribution of age inside a retired level, for
example) is a true, replicable statement and is not suppressed;
it competes on effect and support like any other.

The statistics are measured on the pass's sample and split, so
`report.verify` marks slice statements `not_checkable`: a recount
on the full frame reproduces neither the sample's quantiles nor
the split. The slice definition is carried as structured
predicates in the statement definition, so the slice itself can
be recounted on any row set directly.

### Columns that drift along an ordered axis

The predictability screen and the pairwise association passes treat
rows as exchangeable. When the rows are ordered along a declared
axis (the `ordered_axis` hint, or the `time` hint) and two columns
both drift along it, a random holdout keeps neighbouring rows on
both sides of the split, so two independent random walks predict
each other with a holdout R² near 0.85 and correlate at r = 0.9.

After the other passes, each statement relating two numeric columns
other than the axis is checked on the rows sorted along the axis.
The two columns share only a drift when both have lag-1
autocorrelation of at least 0.9 and the upper end of the 95%
interval for the correlation of their changes between neighbouring
rows is below 0.3. A numeric predictability statement whose
drivers all share only a drift with the target is rewritten to say
so ("y and x both drift along month ..., so the holdout R² = 0.85
for predicting y from x reflects the shared drift rather than a
dependence of y on x"). An association or dependence statement on
such a pair keeps its wording and gains the same clause. Both have
their interest lowered to at most 0.45 and record the measurements
under `shared_drift` in the evidence metrics. The axis itself as a
driver is a trend and is left alone. Rows with a repeated axis
value, as in a panel, are not checked, since a change from one row
to the next would mix entities. The holdout itself is not changed.

### Model failure slices

A model failure (`dependencies` category, type `model_failure`)
states that a model of the designated target fails inside one
searched subset of the rows. The group contrast compares a subset
the caller declared, and the slice shift searches for a subset
where a column's distribution differs; this pass searches for a
subset where a fitted model's errors are one-sided or large. The
`model_failures` detector is target-gated: it runs only when a
target is designated.

The model is the house GBM — the predictability screen's model,
with the same configuration — fitted by cross-fitting in 5
folds, so every modelled row's residual is out-of-fold: the
row's prediction comes from the fold model that held the row
out. In-sample residuals are never used; they shrink where the
model overfits and would hide or manufacture failure slices. If
the cross-fitted model's pooled out-of-fold fit is at or near
chance — R² at or below 0.01 for a numeric target, AUC at or
below 0.55 for a binary target — the pass records that in its
coverage entry and states nothing: where the model fails is not
a meaningful question for a model that does not fit anywhere.
Categorical targets with more than two classes are not evaluated
(the coverage entry says so); numeric and binary targets are.

Before fitting, the pass excludes every column that determines
the target exactly — the same determination test the leakage
screen states — from the model inputs and from the slice
variables, and the coverage entry names the excluded columns. A
column that restates the target (one derived from the outcome,
or the column a derived target was built from) would otherwise
hand the cross-fit a perfect score, and slices conditioned on
it are artifacts of the leak: within an all-events slice the
error is one minus the mean prediction by construction, so the
statements restate the leak instead of locating a failure. If
every strong column is excluded and the remaining model is at
chance, the chance gate above records coverage only.

The search space, the sample split, the confirmation and the
multiplicity control are the slice search's, unchanged.
Conditions are levels of bounded-cardinality categorical
columns and thresholds on numeric columns (the value above the
column's 75th or 90th percentile), at most 12 columns of each
kind; a slice is one condition or a conjunction of two, and
never conditions on the target column. A slice needs at least
max(50, 1% of the modelled rows) rows on the full residual set
and at least 25 rows in each half of the deterministic split.
Two failure forms are searched. A slice becomes a bias candidate
when its search-half mean residual is at least 0.5 × the model's
overall mean absolute error away from the overall mean residual,
and an accuracy candidate when its search-half mean absolute
error reaches 1.5 × the overall mean absolute error. A candidate
is confirmed when the same form reappears on the held-out half —
for bias, the same direction with at least 0.3 × the overall
mean absolute error and at least half the search-half effect;
for accuracy, a ratio of at least 1.25 with at least half the
search-half excess retained — and when its held-out p-value
(Mann–Whitney, slice against complement, on signed residuals
for bias and absolute residuals for accuracy) clears
Benjamini–Hochberg q ≤ 0.05 across the family of candidates
that cleared the search bars.

The claim states the slice, its size, its error, and the
model's overall error: for a numeric target, the slice's mean
residual against the overall mean residual (bias) or its mean
absolute error against the overall mean absolute error with the
ratio (accuracy); for a binary target, the slice's event rate
and mean predicted probability against the overall pair (bias),
or its mean absolute probability error against the overall one
(accuracy). Slices with identical row sets are one statement,
kept at the shallowest description; a deeper slice whose row
set is at least 90% the same as a shallower kept slice for the
same form is demoted as a restatement, not removed. Findings
are ranked by effect size with support, capped at 20 in all
and at 10 per form. The statistics are measured on the
cross-fitted residuals and the split, so `report.verify` marks
these statements `not_checkable`; the slice definition is
carried as structured predicates, so the slice itself can be
recounted on any row set directly.

### Pair slopes along an ordered axis

The association passes pool every row. When the rows are ordered
along an axis declared with `hints.ordered_axis` or `hints.time` and
the slope of one column on another reverses part way (+2 before day
400, -1 after), the pooled slope is a weak +0.6. With such an axis,
the ordered-axis pass checks the designated numeric target against
every other numeric column (without a numeric target, the numeric
pairs that association and dependence statements name). It checks
at most 64 pairs: those association and dependence statements name
come first, then the rest by name, and the coverage entry says how
many candidate pairs were dropped. It sorts each pair's rows along the axis, fits separate
least-squares lines before and after each split between distinct
axis values (each side keeps at least 30 rows and a tenth of them,
at most 20,000 rows by a stride), and keeps the split with the
largest t for the difference in slopes.

Rows along an ordered axis are usually not independent, and two
unrelated persistent series (lag-1 autocorrelation about 0.9) give
slopes whose sampling variance is several times the
independent-row formula. At the chosen split, the slope variance on
each side is multiplied by (1 + r_x r_u) / (1 − r_x r_u), where r_x
is the lag-1 autocorrelation of the other column on that side and
r_u that of the residuals from that side's line (the product is
floored at 0 and capped at 0.99), and the t for the slope
difference is recomputed with these variances.

The split is stated as a `slope_break` statement from the
`slope_stability` method when that t clears a Bonferroni bar over
every pair and split scanned (family-wise 0.01) and the two slopes
differ by at least the larger of them, so the relation reverses or
fades. The claim gives both slopes, the located range of the break
(splits within 3.84 residual variances of the best) and the pooled
slope; the evidence carries the slopes, their inflated standard
errors, the t statistic with and without the inflation, the two
sides' autocorrelations and inflation factors, the bar and the
counts scanned. A level shift in the
response alone does not fire, since each side has its own
intercept. Pooled association and dependence statements on the pair
gain a clause with the two slopes and `slope_along_axis` in their
evidence.

## Consolidation and selection

1. Enabled detectors produce candidate statements and evidence.
2. Conditional rules receive a common predicate evaluation on a deterministic
   diagnostic partition. Complete conditions and outcome define eligibility.
3. Canonically equivalent statements combine their evidence. Counts from
   overlapping samples or different methods are never pooled or averaged.
4. Shared selection considers validation, effect relative to baseline, support,
   complexity and explicit statement form. Limits apply across detectors.

Rule evidence uses explicit `eligible_rows`, `antecedent_count`, `outcome_count`,
`joint_count`, `joint_support`, `conditional_rate`, `baseline_rate`, and `lift`.
Discovery-specific quantities remain attached to the discovery method. In
particular, PRISM's score on uncovered positives is not relabeled as validation
precision. Rule descriptions use the common evaluator's counts.

The common partition is diagnostic: discovery may already have seen those rows,
and evaluation participates in selection. It is not an independent confirmation
sample and has no multiple-testing guarantee.

The covering rules search a categorical target whose majority class
holds 90% of rows or more only when the target model's error is at
most 0.35 of the minority share, as for a flag set by a rule on other
columns. On such a target only the minority classes are explained and
a rule needs precision 0.95. Its conditions on a numeric column may
be a threshold on the encoding's edges ("pre1 <= 33") as well as a
bin, and once a rule is grown each numeric condition is widened to
the threshold on the same column that covers the most positives at no
loss of precision. In the diagnostic partition every rule needs at
least 20 joint rows and 30 antecedent rows, except such a rare-class
rule that holds on at least 95% of its matching rows, which needs
only the 20 joint rows.

Selection defaults to at most 100 findings, 20 conditional rules, two rules per
outcome, and three predictive findings per target. Six per-detector caps bound
the report's context cost: at most 25 selected statements attributed to
`functional_dependencies`, 25 to `discontinuities`, 20 to `predictability`, 20 to
`missingness`, 20 to `row_consistency`, and 20 to `series`, where a statement is
attributed to the detector of its first evidence record. The 2026-11-02
battery measured the first two detectors producing about 41% of all report
characters (550,443 and 467,098 of 2,479,798); the 2026-11-04 battery added
the discontinuities cap after measuring it taking 81 of the 100 slots on the
state-unemployment panel, crowding out every predictability and numeric-dependence
statement (docs/benchmarks/2026-11-04-detector-battery-step2.md).

When the distinct candidate statements exceed the 100-finding cap, selection
also rations by statement class. Each statement is classified from its facets
and type as account (frame-scope statements and keys), structure
(dependencies, associations, conditional rules, duplicate encodings, and any
value- or segment-conditioned statement), shape (changes, and extreme values
in anomalies), or hygiene (the remaining data-quality statements). Account
statements are admitted in full. Structure and shape statements are admitted
in selection-score order, with at most 12 selected statements sharing one
(category, type, form) group, and two further per-detector caps binding only
under this pressure — at most 25 selected statements attributed to `breaks`
and 25 to `row_clusters`. The 2026-11-13 selection study
(docs/benchmarks/2026-11-13-report-selection.md) measured `breaks` taking 53
of one capped report's 100 slots; it also measured `row_clusters` producing 42
statements on a report whose candidates fit under the cap, which is why
these two caps bind only under pressure: an uncapped report's membership is
unchanged. Twenty hygiene statements, in score order, are admitted ahead
of structure and shape as a reserve, and the remaining hygiene statements
come last. The rationing decides which statements give way, not how short
the report is: slots it leaves empty are filled from the statements it
turned away, in score order and under the standing caps, so a report with
more candidates than the cap always carries 100 statements. One candidate
past the cap therefore changes the report by about one statement, as it
does below the cap; a report does not lose a block of statements because
one more candidate tipped it over. When the candidates fit under the cap,
none of this binds and selection is the plain score order.
A cap is never silent: when one
binds, coverage gains a `selection` entry with status `capped` stating how
many statements each cap turned away, and the report's `selection` record
gains per-class counts — `candidates_by_class`, `selected_by_class`, and
`capped_by_class` (candidates minus selected minus grouped, per class).
Rule evaluation requires at
least 30 eligible rows, 30 antecedent matches and 20 joint matches; the conditional
rate must exceed baseline and have at least 0.02 absolute improvement or lift
1.5. Rust `SelectionPolicy` configures these limits. Python exposes
`max_findings` and `max_rules`.

Different directions, inputs, conditions, references or expressions remain
separate statements. Correlation and prediction evidence are not interchangeable.
All predictors actually used by a fitted model are recorded; top feature
attributions are separate explanatory metadata.

`report.groups` is a connected view over selected statements. Group membership
asserts neither interchangeability nor redundancy. `report.selection` records
candidate, verified-candidate, distinct-statement and selected counts.

### Verified relationship families

Selection also consolidates statements that restate one exact relation
(schema 0.6). The library's passes verify the same relation in several
forms: an exact bijection between two columns is stated by the
duplicate-encoding pass and again by the functional-dependency pass in
both directions, and an exact identity such as `cnt = casual +
registered` is stated once per rearrangement, with a functional
dependency per direction besides. Reporting each restatement as its own
finding spends digest slots on one fact. A verified relationship family
keeps one lead statement in `findings` and moves the restatements to
`grouped_findings`, where each remains a full finding record carrying
`grouped_under` with the lead's id; the lead carries `grouped_members`
with the grouped ids. Grouped statements spend no selection slot and no
digest slot, and `report.selection` records the family count and the
grouped count alongside the standing counts. When grouping occurs, the
`selection` coverage entry states how many statements were grouped
under how many families.

Families form only over exact, unconditional statements — the producing
pass recorded zero violations (for a duplicate encoding, an exact
one-to-one pairing; for a rollup, zero exceptions) and the statement
carries no conditions. The seed cases are:

- A declared hierarchy that holds (see Declared expectations) leads,
  and every exact statement internal to its level columns groups
  under it: the declaration asserts the levels form one structure,
  so any exact relation among them restates it.
- A hierarchy chain: a connected set of at least three columns whose
  exact pairwise relations (single-input functional dependencies,
  rollups, duplicate encodings) totally order their equivalence
  classes by determination — columns that determine each other form
  one level, and each level determines the next. The lead is a
  constructed statement (type `duplicate_encoding`, form `hierarchy`)
  naming the levels in order, finest to coarsest, with each adjacent
  mapping's row support and every member relation in its evidence
  (`hierarchy_levels`, `hierarchy_mappings`, `member_relations`).
  Members are the exact statements internal to the chain's columns
  that respect its direction: pairwise statements, which built the
  chain, and multi-input dependencies whose target is no finer than
  every input and strictly coarser than at least one. A single
  equivalence class of three or more columns — one grouping stated
  by several mutually determining columns — collapses the same way.
  A structure that branches or merges (two incomparable levels both
  determining a third) is not a chain: nothing is grouped by this
  seed, and the statements fall through to the seeds below.
- An exact duplicate encoding leads, and the exact functional
  dependencies over its column pair, in both directions, group under
  it.
- An exact rollup leads, and the exact functional dependency in its
  own direction (the finer column determines the coarser one) groups
  under it.
- Exact identities and affine dependencies over one column set are
  partitioned by the relation they assert. Two linear statements are
  rotations of one relation exactly when their recorded coefficient
  vectors — weights and intercept — are proportional, whatever
  surface form the scan reported (a sum, a difference, or a fitted
  linear combination of the rearranged terms). Each rotation class
  forms one family, and the exact functional dependencies over the
  set attach to the first class family over that set: a functional
  dependency over an identity's columns restates the identity, since
  the identity itself makes each column a function of the others.
- A set of exact functional dependencies over one column set whose
  directions cover every column — each column is the target of a
  dependency on the rest — is the dependency signature of one exact
  relation and forms a family on its own, led by its highest-ranked
  member.

Directional and scoped distinctions are preserved. A prediction
statement is not equivalent to an exact mapping and is never absorbed
into a family. A statement that holds only within a slice (it carries
conditions, or a value- or segment-conditioned facet) is never a
member. Two different relations over the same columns — different
coefficients, a different intercept, a sum and a product that both
happen to hold — land in different rotation classes and stay distinct.
A distributional statement over a family's columns (a hotspot cell, a
column's role classification) is not implied by the exact relation and
stays independent.

A family competes in selection at its best-ranked member's position:
when the first member is reached, the lead is admitted through the
standing caps and counters, charged exactly as if it had been reached
at its own position. If the lead is admitted, the remaining members
are grouped. If the lead is turned away, the family does not form and
every member competes on its own, exactly as before families existed.
A hierarchy chain's lead is constructed by the ledger rather than
produced by a detector: it is charged to the detector of the member
it was built from (a rollup member when the chain has one), and if
that detector's cap turns it away, the refusal is not counted among
the detector's capped statements — the lead was never a candidate
statement of its own.
A lead presents at the earliest report band among itself and its
grouped members, because the lead stands for the family's strongest
content: a duplicate-encoding lead whose members are dependencies
presents with the relations, not with the column-structure statements.
The digest states the grouped count in its header and appends the
grouped ids to the lead's rolled line.

### What an exact linear identity implies

An exact multi-term identity among three or more columns, with no
violating row, now says what it means for reading those columns, with
the kind under `consequence` in the evidence:

- `composition`: a linear combination in which the target and every
  term have the same coefficient and a constant remains, such as four
  shares adding up to 1. None can rise without the others falling, so
  negative associations among them are partly forced, and a model
  cannot use all of them at once.
- `total_of_parts`: a sum form in which the target is the plain total
  of its terms. A model that uses the total beside all its parts
  cannot tell their effects apart.
- `linear_tie`: any other exact sum, difference or linear
  combination, such as cohort = period - age. A model that uses all
  of the columns cannot tell their separate linear effects apart;
  only combinations are estimable, and dividing an effect among them
  needs a constraint from outside the data.

Products, ratios, near identities and identities with violating rows
carry no such sentence.

## Declared expectations

Callers can declare structure the profiler cannot infer, through the
`hints` argument (Rust: `ProfileConfig.hints`):

- `time`: the time/ordering axis column; an integer period column
  (month 1..72) is accepted, and the series pass then counts in
  steps of it;
- `ordered_axis`: an ordering column that is not a date or datetime
  (a dose, an age, a sequence number); the along-axis passes scan
  it as they scan the time axis;
- `level_order`: per-column declared level orders for categorical
  columns (`{column: [levels in order]}`), never inferred; the
  ordered-axis pass scans the column in that order;
- `order_by`: columns the rows are claimed to be ordered by;
- `no_gaps`: columns expected to form a complete sequence;
- `cadence`: per-column cadence — `daily`, `business_day`, `weekly`,
  `monthly`, or a fixed day/step count;
- `dimensions`, `measures`: the panel's declared dimension and measure
  columns;
- `roles`: semantic roles for individual columns, overriding the roles
  the frame model infers — each value is one of `identifier`,
  `row_number`, `timestamp`, `timestamp_part`, `dimension`, `flag`,
  `measure`, or `text`; an
  entry naming a column the table does not have, or a role outside
  that vocabulary, is ignored;
- `hierarchies`: known hierarchies, one list of column names per
  path, finest to coarsest. `infer_spec()` proposes observed paths in
  `hierarchy_candidates`. Pass the paths you want as hints. Entity
  fingerprints uses checked paths for peer comparisons;
- `exclude_columns`: columns to leave out of the profile entirely;
- `labels`: display labels for individual columns — where a label is
  declared, finding claims and interpretations name the column by its
  label instead of its raw name, while subjects, specifications,
  evidence, and column cards keep the raw name; a label that cannot
  apply (its column is not in the table, the label is empty, or it
  collides with another column of the table or with another label) is
  not applied and is stated in the `labels` coverage entry;
- `contrast`: a group contrast — one subset of the rows (a boolean
  column's true rows, or the rows where a column equals a value)
  profiled against the rest of the table by the `group_contrast`
  pass (see "Group contrast" above);
- `weights`: numeric columns whose values weight rows. The
  `hotspots` pass compares cell weight shares with cell row shares.
  The on-request `entity_fingerprints` pass compares each entity's
  mix using each usable weight separately, or row counts when no
  weight applies. Missing, nonnumeric, negative, zero-total, and
  constant weight columns are refused and listed in the relevant
  pass's coverage. See [Entity fingerprints](#entity-fingerprints).
- `gloss`: what a column means, in the caller's words — a text per
  column, or, for a categorical column, a map of level label to
  text. Carried unchecked into the report's frame account
  (`frame.declarations`) and stated in the prose of selected
  findings whose subject is the column; per-level glosses are
  stated by the outcome passes where they name levels. A gloss
  naming a column the table does not have is not carried, and the
  `declarations` coverage entry states the case;
- `units`: per-column units (`{column: unit}`). Carried unchecked
  into the frame account and stated through the `unit` field of
  the outcome account's subject; a unit for an unknown column is
  not carried and is stated in the `declarations` coverage entry;
- `event`: the level of the designated target that counts as the
  event (a string, number, or boolean naming one of the target's
  levels). Checked against the target's levels when a target is
  designated: with it, the outcome account states the event's
  rate and the outcome contrasts state event rates and, in the
  pointed mode, event-rate nulls; an event that names no level of
  the target is refused in the `declarations` coverage entry and
  the contrasts take the per-level form;
- `entity`: the frame's entity column for the panel passes, used
  instead of the inferred entity. Checked to be a column of the
  table; a name that is not is refused in the `declarations`
  coverage entry and the inferred entity is used;
- `recorded_after`: columns recorded after the outcome or derived
  from it. Checked to be columns of the table. The leakage pass
  checks them first as declared suspects — a declared column that
  determines the target, or clears the leakage strength bar, is
  stated as a declared suspect, and every declared column's
  measured strength is stated in the `leakage` coverage entry —
  and they are excluded from the predictor pools of the
  model-failure and predictability screens and from the outcome
  contrasts' groupings, each stated in the passes' coverage;
- `purpose`: what the data is for, one string. Carried unchecked
  into the frame account and stated in the digest's account of
  the table;
- `questions`: the questions the data serves, a list of strings.
  Carried unchecked into the frame account. A selected finding
  whose subject names a column a question names (or the
  designated target, when the question names it) is marked in
  its evidence (`declared_questions`) and admitted ahead of an
  unmatched finding of equal selection score; the `questions`
  coverage entry states how many selected findings answer each
  question, including zero.

Declaring any of `gloss`, `units`, `event`, `entity`,
`recorded_after`, `purpose`, or `questions` engages the pointed
mode: the metadata is carried into `frame.declarations` (present
only when at least one key is declared), the `declarations`
coverage entry accounts for every key — what was checked, what
was carried unchecked, what was refused and why — and the
outcome contrasts state their measured nulls. Nothing declared
under these keys is silently dropped. The same coverage entry
also states the applied/refused decisions for `roles`,
`level_order`, `time`, and `ordered_axis`: these instructions
steer the frame model and the along-axis passes rather than
riding the frame account, but an unusable declaration is still
refused in the report.

The `expectations` pass checks the declarations exactly and tags its
evidence `reference_source: "declared"`, against the date_gaps pass's
`"inferred"`. Five checks run:

- **Declared-cadence gaps** on temporal columns, against the declared
  cadence (monthly included) with no minimum-series floor. A declared
  column is skipped by the inferred dates analysis, so a gap is
  reported once. A temporal `no_gaps` column without a declared
  cadence is enumerated at its modal interval.
- **Sequence completeness** on integer `no_gaps` columns, at the
  declared step or the modal step; the evidence lists the first 20
  absent values. Ranges wider than 1,000,000 expected values are
  skipped and noted in coverage.
- **Ordering**, in both directions: inversions against `order_by` are
  counted and the first offending rows located; a satisfied
  declaration yields the positive ordering statement.
- **Panel completeness**: the strict grid of declared dimension
  combinations × axis periods (declared-cadence enumeration, else the
  union of observed periods). Missing cells are counted with the
  worst groups and up to 10 absent cells in the evidence; when
  measures are declared, present cells null on every measure are
  counted separately as `measure_null_cells`.
- **Declared hierarchies**: every adjacent mapping of a declared
  hierarchy (each level determines the next) is verified exactly, on
  the rows where both levels are present. A hierarchy that holds
  yields one structural statement (type `duplicate_encoding`, form
  `hierarchy`; the declared levels and each mapping's row support in
  the evidence), and the inferred statements that restate the chain
  group under it as a verified relationship family. A hierarchy that
  does not hold yields one deviation statement naming every broken
  mapping, with the violating rows and the split levels per mapping
  in `broken_mappings`. The rule is symmetric with ordering: a
  satisfied declaration is stated once, a violated one is stated
  once, and neither is restated pair by pair.

Hints naming columns that are missing, or columns of an unusable type
for the check, are ignored with the reason recorded in the
`expectations` coverage entry; malformed hint values raise an error
at the API boundary.

Three declarations act outside the expectations pass. `exclude_columns`
is applied before any pass runs: an excluded column gets no column
card and no finding can name it, and the `column_exclusions` coverage
entry states the excluded columns, their source (user-declared), and
any declared names that are not columns of the table. `weights` is
consumed by the `hotspots` pass, whose coverage entry states the
weights applied and each declaration that was not applied, with the
reason. And the column
the frame model assembles as the report's time axis is excluded from
target roles and from being profiled as a measure by the series pass
by structure, whatever role it was assigned — the protection no
longer depends on the axis column happening to carry the timestamp
role, so a bare week integer with the measure role is not a target.
The passes' coverage entries state the exclusion. A `roles` entry
for the axis column is an explicit user declaration and wins over
the structural default; `time` chooses which column the axis is.

### Spread that fans out behind a weak association

When half the rows follow y = 4x and half y = -4x, the mean of y does
not move with x and every association measure calls the pair weak,
though x decides how far from zero y lies. After the association
passes, a designated numeric target is checked against every other
numeric column. With no target, or a target that is not numeric, both
directions of each numeric pair an association statement names are
checked instead. At most 64 pairs are checked, the first in name
order, and the coverage entry says how many were dropped. The
other column is cut into ten quantile bins of at least 30 rows, and
the standard deviation of the target is taken in each.

The pair is stated, as a `statistical` statement with form
`conditional_spread` from the `fan_spread` method, when the pooled
Pearson correlation is at most 0.3, the largest bin spread is at
least three times the smallest, and the bin spreads follow the other
column with a Spearman correlation of at least 0.8: rising, falling,
or growing with the distance from its median. When Sarle's
bimodality coefficient exceeds 0.6 in both outermost bins, the claim
adds that the target splits into two groups there, as a mixture of
opposite relations would. The evidence carries the bin centres and
spreads, the ratio, the shape and the pooled correlation.

## Detectors and extensions

```python
import onceover

onceover.available_detectors()
report = onceover.profile(df, detectors=["covering_rules", "association_rules"], max_rules=10)
```

Each registry entry lists its ID, produced categories, resource dependencies,
and two activation fields: `membership` — `default_set` or `on_request` —
and `trigger` — `always`, `hints`, or `target`.

<!-- generated:detectors -->
The default set has 31 of the 49 registered detectors; the other 18 run only when named in `detectors`.

| Detector | Categories | Membership | Trigger | Requires | Purpose |
|---|---|---|---|---|---|
| `column_profile` | `missingness`, `concentration`, `column_roles`, `formats` | `default_set` | `always` | — | Column summaries, role suggestions, missingness, concentration, string formats |
| `row_duplicates` | `duplicates` | `default_set` | `always` | — | Repeated rows under the stated comparison and missing-value policy |
| `keys` | `uniqueness` | `default_set` | `always` | — | Single-column, composite, and nearly unique keys |
| `pivot` | `column_roles` | `on_request` | `always` | — | Verified long layout and relationships in its wide form |
| `functional_dependencies` | `dependencies` | `default_set` | `always` | — | Exact or approximate value mappings, including multi-column determinants |
| `order_constraints` | `dependencies` | `default_set` | `always` | — | Pairwise order between two columns (a <= b), exact or with counted violations |
| `duplicate_encodings` | `column_roles` | `default_set` | `always` | — | Alternative labels for a grouping and finer-to-coarser rollups |
| `sortedness` | `ordering` | `default_set` | `always` | — | Order in the row sequence and late appended backfills |
| `granularity` | `formats` | `on_request` | `always` | — | Changes between fractional and integer-valued recording |
| `sentinels` | `missingness` | `default_set` | `always` | — | Repeated, windowed candidate missing-value codes |
| `boundary_mass` | `formats` | `default_set` | `always` | — | Mass piled at a numeric column's minimum or maximum, and interior mass points in zero-inflated columns |
| `missingness` | `missingness` | `default_set` | `always` | — | Each column's missing rate, the grouping level, threshold, or time point it follows, and columns missing on the same rows |
| `content_anomalies` | `formats` | `default_set` | `always` | — | What text columns hold (numbers, dates, recognized formats), label variants and likely misspellings, repeated extremes, stray signs, zero inflation, separated modes, and far-out dates |
| `series` | `gaps`, `changes` | `default_set` | `always` | — | Absent steps on the time axis; trend, cycle and persistence of each measure; grouping levels that appear, end or shift share over time |
| `row_consistency` | `duplicates`, `anomalies` | `default_set` | `always` | `numeric_dependence` | Rows repeating another on every column but one, rows far from the line two tight columns follow, and rows with two columns' values swapped |
| `digit_fingerprints` | `formats` | `default_set` | `always` | — | Heaping, terminal-digit preferences, and eligible Benford deviations |
| `date_gaps` | `gaps`, `anomalies` | `default_set` | `always` | — | Inferred calendar gaps and interval irregularity |
| `expectations` | `gaps`, `ordering` | `default_set` | `hints` | — | Declared sequences, calendars, ordering, and panel completeness |
| `panel_coverage` | `gaps` | `default_set` | `always` | — | Per-period row and entity volume on the time axis, against the typical period |
| `group_contrast` | `associations` | `default_set` | `hints` | — | How one declared subset of the rows differs from the rest of the table |
| `level_contrasts` | `associations` | `default_set` | `always` | — | Each level of a categorical column against the pooled rest on each numeric measure: location, scale, and constant-multiple contrasts, plus the date axis's calendar parts |
| `predictability` | `dependencies` | `default_set` | `always` | — | Predictability of eligible columns from the other columns |
| `decision_tables` | `dependencies` | `on_request` | `always` | `predictability` | Compact predictive tables selected by cross-validation |
| `covering_rules` | `conditional_rules` | `default_set` | `always` | `predictability` | Multi-condition rules for categorical targets |
| `regimes` | `dependencies`, `changes` | `default_set` | `always` | `predictability` | Local linear equations and dated reference-model residual shifts |
| `interactions` | `dependencies` | `on_request` | `always` | `predictability` | Non-additive predictor pairs under a fitted target model |
| `outcome_account` | `concentration` | `on_request` | `target` | — | The designated outcome's own distribution: center, spread, and range for a numeric outcome; the share of each level for a categorical one, with the declared event's rate when an event is declared |
| `outcome_contrasts` | `dependencies` | `on_request` | `target` | — | Per-level outcome contrasts for a designated target: each categorical level's event rate (or median, for a numeric outcome) against the pooled outcome, with measured absences stated as nulls in the pointed mode |
| `target_shapes` | `dependencies` | `on_request` | `target` | — | Line, curve, and step comparisons for a designated numeric target |
| `leakage` | `dependencies` | `on_request` | `target` | — | A column that determines the designated target exactly, or relates to it far more strongly than any other column does — the signature of a column derived from the outcome or recorded after it |
| `model_failures` | `dependencies` | `on_request` | `target` | — | Slices where a cross-fitted model of the designated target fails: out-of-fold errors one-sided or materially larger than the model's overall error |
| `breaks` | `changes`, `gaps` | `default_set` | `always` | — | Sustained level, trend, variance changes, and transient excursions |
| `ordered_partitions` | `changes` | `default_set` | `always` | — | Model-based recursive partitions of a numeric response along a time axis or a categorical dimension |
| `outliers` | `anomalies` | `default_set` | `always` | — | Isolated numeric values and context-breaking categorical values |
| `discontinuities` | `changes` | `default_set` | `always` | — | Axis-aligned and diagonal threshold jumps |
| `drift` | `changes` | `on_request` | `always` | `predictability` | Reference-period model-routing changes along a declared time axis |
| `distribution_change` | `changes` | `on_request` | `always` | — | Distribution changes in the measures jointly along the time axis, from classifier-based changepoint detection |
| `distribution_slices` | `associations` | `on_request` | `always` | — | Searched regions with shifted numeric or categorical marginal distributions, confirmed on held-out rows |
| `trajectory_slices` | `associations` | `on_request` | `always` | — | Subgroups with different joint distributions of aligned trajectories, tested by entity permutations |
| `slice_shifts` | `associations` | `on_request` | `always` | — | Searched conjunctions of conditions under which a target column's distribution shifts, confirmed on held-out rows |
| `ordered_axis` | `changes`, `associations` | `default_set` | `always` | — | Shape of a response along an ordered axis (monotonicity, reversal blocks, saturation) and located level, trend, slope, regime, and spike events along it, including inside one categorical level |
| `association_rules` | `conditional_rules`, `associations` | `default_set` | `always` | — | Pairwise nominal rules with train and diagnostic evidence |
| `hotspots` | `concentration` | `default_set` | `always` | — | Combinations concentrated beyond their marginal frequencies, in rows or in a declared weight |
| `numeric_dependence` | `associations` | `default_set` | `always` | — | Pearson, Spearman, and both directions of Chatterjee's xi |
| `partition_scagnostics` | `associations` | `on_request` | `always` | — | Scatterplot structure that strengthens within an observed partition, confirmed on held-out rows |
| `identities` | `dependencies` | `default_set` | `always` | `numeric_dependence` | Affine and small multi-term arithmetic relationships |
| `period_associations` | `associations` | `on_request` | `always` | `numeric_dependence` | Changes in pairwise correlation across calendar or year periods |
| `row_clusters` | `associations`, `changes`, `concentration`, `gaps` | `on_request` | `always` | — | Experimental shared row partitions, cluster differences, and density findings |
| `entity_fingerprints` | `associations`, `anomalies`, `concentration`, `changes` | `on_request` | `always` | — | Entity groups, continuums, misfits, specialists, and drift by dimension or pair, using row counts or declared weights |
<!-- /generated:detectors -->

### Repeated rows that are pattern counts

Exact duplicate rows are stated as a `duplicate_rows` statement
unless the compared columns allow too few distinct rows for repeats
to mean anything. Besides the case where at least 90% of a support
no larger than the table is realised, the repeats are now also
forced when the support is a tenth of the row count or less, so that
each possible row would appear ten times over: capture histories
over three lists with a size class have 16 possible rows, and 5,550
rows of them repeat whatever the data. Such a table is stated as the
`support_saturation` cardinality statement, out of the list of
problems.

When the support is at most 64 and some combinations never occur,
the statement names them, with `absent_combinations` in the
evidence. When they are one set of values on some columns under
every value of the rest, it says so once: capture data has no row
where every list is 0, whatever the size class. Associations among
the compared columns are then measured on rows selected by that
absence (a capture on one list makes a capture on another look less
likely), and the statement says so.

### Entity fingerprints

Name `entity_fingerprints` in `detectors` to compare entity mixes on
the resolved dimension columns. The detector uses row shares by
default. When `weights` resolves to one or more usable numeric
columns, it compares each weight separately. Missing and zero
weights contribute no mass. Coverage names the weights used and any
that were refused. Group sizes count entities, and the group and
overall weight shares pool the original measure over the entities
examined. Statistical support uses effective rows, so one large
weight cannot turn a handful of observations into a large sample.

A group needs at least five members with ten effective rows each.
An entity matches no group only when its mix differs materially
from every supported group's profile and every chi-square test
rejects. The fit uses a median-share reference with the entity
held out. Printed group shares still pool actual mass. The
`misfits` metric records the highest p-value across those tests and
the level with the largest share difference from that reference.

With a hierarchy hint, the detector checks each adjacent mapping
before selecting peers. It considers every applicable level in
every checked path. A host must have a complete, stable affiliation
at that level. When the hierarchy contains the entity column, only
its ancestors are eligible as peer groups. The comparison uses the
smallest supported pool, with declaration order breaking ties.
Sparse child groups can use a supported parent. Membership columns
from checked paths are peer keys and are excluded from the mix.

A static comparison requires ten effective rows in the subject and
each of at least five other entities. It reports an `entity_misfits`
finding when a level's share clears the peer range by ten percentage
points and passes the corrected probability bound. Pools with ten or
more peers omit the most extreme peer in that direction from the
range. The bound compares equally weighted peer shares, leaving the
subject out, and assumes independent observations conditional on the
weights. The evidence identifies the peer column, value and count.
A refused or unsupported declaration cannot silently become a
table-wide peer test. Without hierarchy hints, the original
comparison against fitted profiles applies.

Temporal peers must have support in both windows. The detector
applies its shared-change guard within each selected pool and
records the peer group with the individual comparison. With
hierarchies, `population_shifts` lists the shared changes across
pools, and `population_shift` remains the strongest one.

The pass also screens up to 12 pairs in column-name order, with up
to 30 observed joint levels in each. Pair evidence names both columns
in `dimensions`. A static pair must add joint signal beyond its two
marginal views. A temporal pair can drift even when that signal
cancels in the full-period mix. It tests each joint level only when
both of its marginal shares move by less than 10 percentage points.

With a resolved time or ordered axis, drift is reported as
`joint_distribution_change` with evidence method
`entity_mix_change`. Read `population_shift` for an entity-weighted
shared change and `entity_shifts` for individual examples with
their before and after shares, the matched peers' shares, window
bounds, and test sizes. `n_entity_shifts` counts all detected
entities, with up to 100 examples in the evidence. The row-count test
uses a conditional period-label null. The weighted test uses a
Hoeffding bound under independent level indicators conditional on
the weights. Coverage gives the actual period starts, eligible
entities, and windows excluded around shared changes. See the
[worked examples](book/methodology/entity_fingerprints.ipynb) for
the interpretation and limits.

The 2026-11-02 detector battery measured five of the on-request
detectors producing no findings in 40 runs over 20 datasets, so a
default run no longer spends time or report space on them; it
records each as skipped in coverage, naming it on-request (the
benchmark record is `docs/benchmarks/2026-11-02-detector-opt-in.md`).
`decision_tables` and `interactions` joined the
on-request set in the 2026-11-16 per-detector audit: across the gate
tables none of their findings matched a reference statement, and
neither is an integrity check (the record is
`docs/benchmarks/2026-11-16-detector-audit.md`). `hotspots` joined
the on-request set in the same audit and returned to the default
set in the 2026-11-16 gate-concentration change, which added the
concentration statements the audit's reference set lacked (the
record is `docs/benchmarks/2026-11-16-gate-concentration.md`).
`expectations` and `group_contrast` are in the default set with
the `hints` trigger: they engage only on declared hints.
`target_shapes`, `leakage` and `model_failures` carry the `target`
trigger: they run when a target is designated. Required detectors
may execute to supply shared target descriptions without
contributing their own findings. An empty selection still returns
column summaries and coverage but no detector findings.

The `discontinuities` detector (standard and deep budgets) scans for
cross-sectional step jumps: for each numeric target column, step
indicators along every other numeric column's axis and — at the deep
budget only — across diagonal boundaries in column pairs, each fitted
against a smooth background by OLS. Rows are split into a fit half
that ranks candidates and an evaluation half that estimates the jump,
so the reported `z` is not inflated by the search. A flagged
candidate is reported only when its local level gap is
scale-invariant (the gap between the nearest 60
evaluation points per side vs the nearest 15 stays near 1, with the
small-scale gap significant); a steep smooth transition, whose gap
grows with scale, is not reported as a jump. The exception is the
pair the caller asked about: with a designated target and a declared
`ordered_axis`, a candidate of the target along that axis that clears
the reporting bars below but not this typing test is reported as a
candidate jump, `ambiguous: true` in the evidence, with the claim
stating the typing numbers and that a smooth curve may fit as well;
the coverage entry counts these. Because the screen runs
for every numeric target, reporting applies stricter bars than
flagging: |z| >= 4 on the evaluation half and a held-out gain of at
least 0.5% of the target's evaluation-half variance. Diagonal
directions within one direction step of an axis are not scanned (the
axis scan covers them); at most one finding is reported per target
and axis set; and when an axis step and a near-parallel diagonal step
(within 25 degrees of the axis) type as the same jump at comparable
strength, the axis step is reported unless the diagonal's |z| is at
least 1.5x the axis step's. The finding is directed: `subject.target`
is the column whose level jumps and `subject.inputs` are the axis
columns, so `report.select(target="y", type="step_discontinuity")`
returns the jumps in `y`, and a jump in `x` along `y` is a separate
statement with its own id. Evidence carries `kind`
(`axis` or `diagonal`), `axes` (the axis columns in scan order),
`threshold` (original units for axis findings,
standardized for diagonal, with `direction_deg`), `jump`, `se`, `z`,
`t_fit`, held-out `gain`, `type_ratio`, `type_gap_t`, and `type_z`.
A diagonal finding also carries `boundary`: the line
`c1 * axes[0] + c2 * axes[1] = k` in original units, with
`coefficients` giving the same `c1` and `c2` keyed by column name.
`subject.inputs` is sorted by name, so read the coefficients by name
or through `axes`, never by position in `inputs`. The
2026-11-02 battery measured this detector as the runtime outlier (0.43 s
median marginal cost, +83.0 s of excess across 20 datasets), with the
cost concentrated in the diagonal scan on wide tables. The diagonal
scan therefore runs only at the deep budget; the standard budget scans
axes only. At the deep budget, a table with more than 20 numeric axes
pairs the 10 strongest axes per target — 45 column pairs; tables with
at most 20 numeric axes scan every pair.

A default run scans along a declared numeric `ordered_axis` only. When
the caller designates a target (`profile(df, target="y")`) and the
target is a numeric column the frame model calls a measure, with at
least two distinct finite values, a default run without a declared axis
screens that one target along every eligible numeric column instead:
axis units only, at most 20,000 rows, with the thresholds, holdout split
and typing above. Recodings and identity partners of the target are not
axes. The coverage entry begins `target-only scan` and states the
number of axes. Other numeric columns are not screened as targets in
that run; declare an `ordered_axis` or name the detector to screen
them. At the quick budget the screen does not run.

The `drift` detector (standard and deep budgets) compares periods of a
declared time axis. It is on request: select it explicitly with
`detectors=["drift", ...]`. It engages only when the caller passes
`hints={"time": "<column>"}`; without a declared axis it records coverage
and emits nothing. The time column's rows are cut into contiguous periods
of roughly equal row counts (at most 8 at standard, 12 at deep; a period
needs at least 100 rows). Like the other model-based passes, it works on
the shared encoded row sample (20,000 rows at standard, 50,000 at deep):
on larger frames the periods are cut over the sample, the period row
counts in the evidence are sample counts, and the coverage detail states
the sample size. For each numeric target column other than the
time column itself, the screen's gradient-boosting model is fitted on the
earliest period's rows, with the time column withheld from the predictor
set — a model that splits on the time axis routes every later period to
one side by construction, which would read as maximal drift on stable
data. The reference model must reach a holdout R² of at least 0.2 for its
splits to be used. Each later period is then scored by routing its rows
and an equal number of reference-period rows through the fitted trees:
at every split, the two periods' left/right routing counts form a 2×2
table whose chi-square is computed, and the drift score is the mean
chi-square across splits, weighted by each split feature's share of the
reference model's total gain — splits on features the model barely uses
contribute almost nothing, however noisy their routing counts are.
Under no drift the score averages near 1; it grows with the size of the
shift and with the compared row count, which is why both sides are
compared at the smaller period's row count. A second score,
`concept_drift`, restricts the mean to splits with a leaf child. A
finding of type `predictor_drift` is emitted when a period's drift
score reaches 5.0 and the maximum over periods also beats a permutation
null: the reference rows and every period's compared rows are pooled,
reassigned to a pseudo-reference group and pseudo-period groups of the
original sizes, every period is rescored against the shared
pseudo-reference, and the maximum is retaken, over 16 replicates.
Evidence carries `time_column`,
`reference_period` (the first period's value range), `reference_rows`,
`reference_r2`, `periods` (one entry per later period with its value
range, row counts, `drift` and `concept_drift`; periods under 100
compared rows record null scores), `max_score`, `max_period` and
`null_max` (the largest replicate maximum). The
score sees only the variables the reference model splits on: drift in an
unused variable, or drift in the target's own distribution with its
predictors unchanged, does not register.

The `duplicate_encodings` detector (standard and deep budgets) reads pairs of
label-like columns — text categories and whole-number codes, excluding
identifiers and columns with fewer than 3 or more than n/2 levels — and states
the reading the functional-dependency findings underneath do not: the two
columns record the same grouping, or one rolls up to the other. A pair is a
candidate when its distinct value pairs number at most 1.02 times the larger
column's level count, counted on rows where both columns are present (at most
100,000 rows at standard, 250,000 at deep); candidates are verified on exact
canonical encodings before a finding is emitted. When the smaller level count
is at least 0.9 of the larger, the form is `duplicate_encoding` and the
evidence field `exact` says whether the pairing is one-to-one on every
verified row; below that share the form is `rollup`, the subject lists the
finer column first, and `exceptions` counts the rows breaking the
finer-to-coarser mapping (for a duplicate encoding, the rows breaking the
majority pairing in either direction). Above the row cap the verified rows
are a sample: the claim scopes its counts to that sample and names the
population, with `sampled: true` and `population_rows` in the evidence, so
"one-to-one on all rows" is stated only after a full-data check. The advisory's scores (0.62 exact, 0.56 partial, 0.5 rollup) sit
below an exact functional dependency's, so when both describe one pair the
dependency finding ranks first. The verifier recounts the full correspondence
for both forms — the levels on each side, the distinct pairs, the rows
breaking each direction's majority mapping, the exceptions, and whether an
exact pairing is one-to-one — so a statement of either form edited after the
fact fails verification.

The experimental `row_clusters` detector is excluded from the default selection.
Request it explicitly at the standard or deep budget. It uses
`concentration/modal_share` for concentrated modeled values within fitted clusters and
`concentration/spike_cells` for cells below its predictive-density threshold.
It also emits `changes/residual_shift` for differences between unordered
clusters; these findings do not identify a temporal breakpoint. See the
[row-clusters reference](book/methodology/view_clusters_reference.ipynb) for how to
interpret these outputs.

Rust extensions implement `Detector`, declare a `DetectorDescriptor`, and return
`Finding` candidates from `discover(&DetectorContext)`. The context provides the
normalized table, column summaries, optional shared encoding and configuration.
`profile_with_detectors` adds registered extensions. Output categories, subject
columns and statement definitions are validated. The shared consolidator and
selector handle extension results like built-in results. Failed or invalid
extensions are reported in coverage rather than silently changing the taxonomy.

## Migration from schema 0.1

| Previous kind | Current statement |
|---|---|
| `all_null` | `missingness` |
| `constant_column`, `near_constant`, `high_concentration` | `concentration` |
| `likely_categorical`, `identifier_like` | `column_roles`, with a role definition |
| `likely_primary_key`, `composite_key`, `dirty_key` | `uniqueness` |
| `duplicate_rows` | `duplicates`, unit `rows` |
| `format_inconsistency` | `formats` |
| `functional_dependency`, `approximate_fd` | `dependencies/functional`, form `value_mapping`; inspect violations |
| `arithmetic_identity` | `dependencies/arithmetic_identity` |
| `predictable_from`, `decision_table` | `dependencies/predictive` |
| `piecewise_relationship` | `dependencies/predictive`, form `piecewise_linear` |
| `interaction_h` | `dependencies/predictive`, form `interaction_h` |
| `step_shape`, `curved_shape` | `dependencies/predictive`, forms `step_shape` / `curved_shape` (target-aware mode only) |
| `hinge_shape`, `unordered_levels` | `dependencies/predictive`, forms `hinge_shape` / `unordered_levels` (target-aware mode only) |
| `prism_rule`, `association_rule` | `conditional_rules/if_then` |
| `dependence` | `associations/statistical` |
| `period_associations` | `associations/period_association` |
| `redundant_group` | Derived `report.groups` view |
| `date_gap` | `gaps`, with a temporal domain and reference |
| `irregular_interval` | `anomalies` |
| `extreme_value` | `anomalies/extreme_value` |
| `categorical_outlier` | `anomalies/categorical_outlier` |
| `sorted_by_index` | `ordering` |
| `residual_shift` | `changes/residual_shift` |
| `level_shift` | `changes/level_shift` |
| `trend_change` | `changes/trend_change` |
| `variance_change` | `changes/variance_change` |
| `transient_excursion` | `changes/transient_excursion` |
| `slope_break` | `changes/slope_break` |
| `regime_contrast` | `changes/regime_contrast` |
| `spike_contrast` | `changes/spike_contrast` |
| `axis_shape` | `associations/axis_shape` |

The scientific notebook `notebooks/onceover_analysis.ipynb` uses schema 0.4; CI
executes it against the installed wheel. The notebook profiles with the
default set plus the on-request `date_gaps` detector (its calendar-completeness
results report the date-gap finding); the selection is shared with the
test suite as `notebook_detectors()` in `notebooks/onceover_example.py`.
