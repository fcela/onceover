# Trajectory slices validation

## State unemployment

The BLS/FRED long panel supplies monthly rates for 50 states and DC. In the
January 2019–December 2022 window, the original split assigned four Northeast
states to discovery and five to holdout, under its threshold of eight per
side in each half. The Northeast rule never reached scoring.

The full-panel scan scores the nine Northeast states against the remaining
42 jurisdictions. It recovers the Northeast on the entity-centered curves.
Seven unique regional partitions times two curve views yield 14 comparisons.
The maximum-score null from 8,191 shuffles gives an adjusted p-value of
0.0428. The data show April 2020 medians of 15.7% in the Northeast and 12.65%
elsewhere. The January 2019–December 2022 window and region mapping are in
the [case study notebook](../book/case_studies/trajectory_slice_cases.ipynb).

A second run retained all 608 observed months in the archive. October
2025 has no recorded rate for any state. The Northeast (adjusted p =
0.0013) and Midwest (0.0300) were identified over the full historical
span.

An independent SciPy calculation used pairwise Gaussian kernels across the
same full panel and 19,999 whole-entity shuffles. Its adjusted p-value was
0.0414 with squared MMD 0.21268 for the centered Northeast comparison. The
two calculations use distinct fixed shuffle streams. The calibration
assumes exchangeable state trajectories.

## Controls and simulated spending

- In the 128-branch control, every weekly marginal agrees. The detector
  recovers different persistence only when the group patterns differ.
- The three-year engineering simulation has 90 departments and 270 teams.
  It includes variable team payroll, annual raises, monthly noise, one-off
  charges, renewals with variable dates, and missing department-months.
  The eligible panel comprises 84 departments and 254 teams. The
  Accounting-or-HR rule puts 39.2% of expenses in the last month of each
  quarter at department grain, versus 33.4% for the other departments.
  The same rule appears at team grain.

The [integration tests](../../tests/test_trajectory_slices.py) cover full
period scope, missing periods, deterministic replay, and source loading as
well as the Northeast result.

## New data: Seoul bike rentals

The UCI Seoul Bike Sharing Demand dataset contributes 352 full operating
days and 24 hours per day. The search over calendar day type and season
tested 28 distinct rules in two curve views. The work budget allowed 385
permutations. The top rule, winter, had 438.3 mean rentals at 18:00 versus
1,935.5 on other operating days. The weekday rule appeared on daily-centered
curves. At 08:00 the weekday mean was 557.9 above each day's own average
hourly volume, versus 255.6 below on weekends. Both adjusted p-values were
0.0026. [UCI dataset record](https://archive.ics.uci.edu/dataset/560/seoul%2Bbike%2Bsharing%2Bdemand)

## Corpus compatibility

The baseline corpus passed 223 of 228 machine-verified expectations.
Its four existing expectation failures were `south-german-credit`,
`nab-nyc-taxi`, `nab-ec2-latency`, and `daily_regime_break`.
The rerun had the same outcome for every corpus expectation and the
same category and finding counts for each of the 61 datasets.
