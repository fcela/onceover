"""The default detector set and its coverage disclosure.

The 2026-11-02 detector battery (docs/benchmarks/2026-11-02-detector-
opt-in.md) measured five detectors producing zero findings in 40 runs
over 20 datasets; they run on request, like the experimental
row-clusters pass. A default run must say so in coverage, per
detector, and an explicit selection must still run them. The
per-detector report caps on functional_dependencies, predictability,
and discontinuities (the last added by the 2026-11-04 battery) must
likewise be disclosed with counts, never applied silently.
"""

import datetime as dt
import inspect
import random

import polars as pl

import onceover

ON_REQUEST = [
    "row_clusters",
    "pivot",
    "period_associations",
    "drift",
    "granularity",
    "distribution_change",
    "slice_shifts",
    "distribution_slices",
    "trajectory_slices",
    # On request since the 2026-11-16 per-detector audit
    # (docs/benchmarks/2026-11-16-detector-audit.md).
    "decision_tables",
    "interactions",
    # Hint-triggered and on request: it runs only when named.
    "entity_fingerprints",
    "partition_scagnostics",
]


def _frame() -> pl.DataFrame:
    days = [dt.date(2024, 1, 1) + dt.timedelta(days=i) for i in range(300)]
    return pl.DataFrame(
        {
            "day": days,
            "region": [["emea", "amer", "apac"][i % 3] for i in range(300)],
            "amount": [float(i % 17) + 0.5 for i in range(300)],
        }
    )


def test_registry_membership_trigger_partition():
    registry = {d["id"]: d for d in onceover.available_detectors()}
    assert len(registry) == 49
    on_request = sorted(
        d["id"] for d in registry.values() if d["membership"] == "on_request"
    )
    assert on_request == sorted(
        ON_REQUEST
        + [
            "leakage",
            "model_failures",
            "outcome_account",
            "outcome_contrasts",
            "target_shapes",
        ]
    )
    hint_triggered = sorted(
        d["id"] for d in registry.values() if d["trigger"] == "hints"
    )
    assert hint_triggered == ["expectations", "group_contrast"]
    assert all(
        registry[d]["membership"] == "default_set"
        for d in ("expectations", "group_contrast")
    )
    assert registry["entity_fingerprints"]["membership"] == "on_request"
    target_triggered = sorted(
        d["id"] for d in registry.values() if d["trigger"] == "target"
    )
    assert target_triggered == [
        "leakage",
        "model_failures",
        "outcome_account",
        "outcome_contrasts",
        "target_shapes",
    ]
    default_always = [
        d["id"]
        for d in registry.values()
        if d["membership"] == "default_set" and d["trigger"] == "always"
    ]
    assert len(default_always) == 29


def test_signature_shows_the_recommended_registry_ids():
    recommended = [d["id"] for d in onceover.available_detectors() if d["membership"] == "default_set"]
    default = inspect.signature(onceover.profile).parameters["detectors"].default
    assert default is onceover.RECOMMENDED_DETECTORS
    assert list(default) == recommended
    assert repr(default) == repr(recommended)
    assert onceover.profile(_frame(), target="amount").data == onceover.profile(
        _frame(), target="amount", detectors=None,
    ).data


def test_every_registry_id_runs_when_selected_on_an_eligible_frame():
    rng = random.Random(47)
    rows = []
    for step in range(36):
        for i in range(24):
            x = rng.gauss(0, 1)
            sign = 1 if i < 12 else -1
            rows.append((
                dt.date(2024, 1, 1) + dt.timedelta(days=step),
                f"E{i:02}", "A" if sign == 1 else "B", step,
                x, sign * x + 0.1 * rng.gauss(0, 1), float(rng.randrange(2)), x > 0,
            ))
    df = pl.DataFrame(
        rows,
        schema=["day", "entity", "group", "step", "x", "y", "amount", "flag"],
        orient="row",
    )
    hints = {
        "time": "day",
        "entity": "entity",
        "order_by": ["day"],
        "contrast": {"column": "group", "value": "A"},
    }
    coverage_keys = {
        "column_profile": "column_cards",
        "covering_rules": "prism_rules",
        "identities": "arithmetic_identities",
        "numeric_dependence": "dependence_screen",
        "predictability": "predictability_screen",
    }
    # Trajectory validation needs support on both sides of two entity halves.
    trajectory_panel = pl.concat([
        df,
        df.with_columns(pl.concat_str(pl.lit("more_"), "entity").alias("entity")),
    ])
    assert onceover.ALL_DETECTORS == tuple(d["id"] for d in onceover.available_detectors())
    for detector in onceover.ALL_DETECTORS:
        eligible = trajectory_panel if detector == "trajectory_slices" else df
        report = onceover.profile(eligible, detectors=[detector], hints=hints, target="y")
        entry = report.coverage[coverage_keys.get(detector, detector)]
        assert entry["status"] in {"ran_exact", "ran_sampled", "capped"}, (detector, entry)

    combined = onceover.profile(df, detectors=onceover.ALL_DETECTORS, hints=hints, target="y")
    assert combined.coverage["partition_scagnostics"]["status"] == "ran_exact"
    assert combined.select(type="partitioned_shape")


def test_default_run_discloses_on_request_passes_as_skipped():
    report = onceover.profile(_frame())
    for detector in ON_REQUEST:
        entry = report.coverage[detector]
        assert entry["status"] == "skipped", (detector, entry)
        assert "on-request" in entry["detail"], (detector, entry)
        assert detector in entry["detail"], (detector, entry)
    entry = report.coverage["target_shapes"]
    assert entry["status"] == "skipped"
    assert "target" in entry["detail"]
    # No per-detector cap binds on a frame this small, so there is no
    # selection entry: the disclosure appears only when a cap binds.
    assert "selection" not in report.coverage


def test_opt_in_detector_runs_when_selected():
    days = [dt.date(2024, 1, 1) + dt.timedelta(days=i) for i in range(100)]
    days = [d for d in days if d.weekday() < 5 and d != dt.date(2024, 2, 7)]
    report = onceover.profile(pl.DataFrame({"date": days}), detectors=["date_gaps"])
    assert report.coverage["date_gaps"]["status"] == "ran_exact"
    assert report.select(category="gaps")


def test_functional_dependency_cap_is_disclosed_with_counts():
    # Lace satellites: the functional-dependency detector produces
    # more statements than the per-detector report cap of 25
    # (74 statements past the cap in the measured default run; see
    # the benchmark record).
    path = "benchmarks/corpus/data/crosscat/lace-satellites/data.csv"
    df = pl.read_csv(path, infer_schema_length=None)
    report = onceover.profile(df)
    fd = [
        f
        for f in report.findings
        if f["category"] == "dependencies"
        and f["evidence"][0]["method"]["detector"] == "functional_dependencies"
    ]
    assert 0 < len(fd) <= 25
    entry = report.coverage["selection"]
    assert entry["status"] == "capped"
    assert "functional_dependencies" in entry["detail"]


def test_discontinuities_cap_is_disclosed_with_counts():
    # State unemployment (wide panel): the discontinuities detector
    # produced 81 selected statements in the 2026-11-04 battery's
    # default run, crowding out every predictability and numeric-dependence
    # statement; the per-detector report cap of 25 now bounds it and
    # must be disclosed the same way.
    path = "benchmarks/corpus/data/crosscat/state-unemployment/data.csv"
    df = pl.read_csv(path, infer_schema_length=None, try_parse_dates=True)
    # The screen is axis-gated in a default run (issue #317 phase 3);
    # the cap disclosure is exercised with the detector named.
    report = onceover.profile(df, detectors=["discontinuities"])
    disc = [
        f
        for f in report.findings
        if f["evidence"][0]["method"]["detector"] == "discontinuities"
    ]
    assert 0 < len(disc) <= 25
    entry = report.coverage["selection"]
    assert entry["status"] == "capped"
    assert "discontinuities" in entry["detail"]


def test_disabled_passes_use_the_registry_pass_names():
    report = onceover.profile(pl.DataFrame({"x": [1, 2, 3, 4]}),
                              budget="standard", detectors=["missingness"])
    coverage = report.coverage
    # The detector id is `covering_rules`, but its coverage has always
    # been named `prism_rules`; do not emit a second stale entry. It
    # runs here as a required resource of the selected detector.
    assert "covering_rules" not in coverage
    assert coverage["prism_rules"]["status"] in ("ran", "ran_exact", "ran_sampled")
    assert coverage["functional_dependencies"]["detail"] == "detector not enabled"

    # A deadline stamp applied before the enabled check must be
    # replaced: a detector that was never enabled did not skip because
    # of the deadline.
    fast = onceover.profile(pl.DataFrame({"x": [1, 2, 3, 4]}),
                            budget="standard", detectors=["missingness"],
                            deadline_seconds=0.0)
    for name in ("functional_dependencies", "prism_rules", "row_clusters"):
        detail = fast.coverage[name]["detail"]
        assert "deadline" not in detail, (name, detail)
