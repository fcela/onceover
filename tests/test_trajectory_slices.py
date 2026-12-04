import datetime as dt
import json

import polars as pl
import pytest

import onceover


def profile(df, **kwargs):
    return onceover.profile(df, detectors=["trajectory_slices"], **kwargs)


def dependence_panel():
    return pl.DataFrame(
        [
            (
                f"branch_{i:03}",
                period,
                "persistent" if i < 64 else "switching",
                float((i % 2) ^ (i >= 64 and period % 2)),
            )
            for i in range(128)
            for period in range(12)
        ],
        schema=["branch", "week", "operating_model", "backlog"],
        orient="row",
    )


def test_detects_persistence_at_equal_period_margins_and_replays_rows():
    panel = dependence_panel()
    marginals = panel.group_by("week", "operating_model").agg(pl.col("backlog").mean())
    assert marginals["backlog"].to_list() == [0.5] * 24

    kwargs = {"hints": {"ordered_axis": "week"}, "target": "backlog"}
    report = profile(panel, **kwargs)
    (finding,) = report.select(type="trajectory_slice")
    evidence = finding["evidence"][0]["metrics"]
    assert finding["facets"]["temporality"] == "ordered"
    assert evidence["entity_grain"] == ["branch"]
    assert evidence["descriptive_contrast"]["kind"] == "successive_persistence"
    assert evidence["full_panel"]["p_adjusted"] <= 0.05
    assert evidence["full_panel"]["inside_entities"] == 64
    assert evidence["full_panel"]["outside_entities"] == 64
    assert finding["evidence"][0]["validation"]["method"] == "entity_full_panel_max_permutation"
    assert evidence["descriptive_contrast"]["inside_mean"] == 1.0
    assert evidence["descriptive_contrast"]["outside_mean"] == 0.0
    rows = report.rows(finding["id"], panel.lazy())
    assert rows["operating_model"].unique().to_list() == ["persistent"]
    assert rows["branch"].n_unique() == 64
    assert rows.height == 64 * 12
    assert len(evidence["full_panel"]["inside_curve"]) == 12

    replay = profile(panel.reverse().select(reversed(panel.columns)), **kwargs)
    (same,) = replay.select(type="trajectory_slice")
    assert same["id"] == finding["id"]
    assert same["evidence"] == finding["evidence"]


def quarter_panel():
    functions = ["Accounting", "HR", "Sales", "Product", "Operations"]
    return pl.DataFrame(
        [
            (
                f"dep_{department:03}",
                str(team),
                functions[department % len(functions)],
                dt.date(2024 + period // 12, 1 + period % 12, 1),
                ((16.0 if period % 3 == 2 else 4.0) if department % 5 < 2 else 8.0)
                * (1 + (department % 7) / 20 + team / 13),
            )
            for department in range(100)
            for team in range(2)
            for period in range(12)
        ],
        schema=["department", "team", "support", "month", "expenses"],
        orient="row",
    )


def test_composite_and_rollup_grains_find_calendar_pattern_and_typed_union():
    panel = quarter_panel()
    hints = {
        "time": "month",
        "trajectory_entities": [["department", "team"], ["department"]],
        "trajectory_aggregation": {"expenses": "sum"},
    }
    report = profile(panel, target="expenses", hints=hints)
    findings = report.select(type="trajectory_slice")
    matching = {}
    for finding in findings:
        definition = finding["specification"]["definition"]
        metrics = finding["evidence"][0]["metrics"]
        rule = definition["rule"]
        if rule == [{"op": "in", "column": "support", "values": ["Accounting", "HR"]}]:
            matching[tuple(definition["entity_grain"])] = finding
            assert metrics["descriptive_contrast"]["kind"] == "quarter_end_share"
            assert metrics["descriptive_contrast"]["inside_mean"] == pytest.approx(2 / 3)
            assert metrics["descriptive_contrast"]["outside_mean"] == pytest.approx(1 / 3)
            assert definition["aggregation"] == "sum"
            assert report.rows(finding["id"], panel).height == 40 * 2 * 12
    assert set(matching) == {("department",), ("department", "team")}
    assert len(json.loads(report.to_json())["findings"]) >= 2


def test_missingness_and_repeated_cells_are_disclosed():
    panel = dependence_panel()
    panel = panel.filter(~((pl.col("branch") == "branch_000") & (pl.col("week") == 0)))
    panel = pl.concat([panel, panel.filter((pl.col("branch") == "branch_001") & (pl.col("week") == 0))])
    report = profile(
        panel, target="backlog", hints={"time": "week", "trajectory_entities": [["branch"]]}
    )
    detail = report.coverage["trajectory_slices"]["detail"]
    assert "1 incomplete, 1 repeated cells" in detail
    (finding,) = report.select(type="trajectory_slice")
    subset = report.rows(finding["id"], panel)
    assert subset["branch"].n_unique() == 62


def test_controls_and_coverage():
    panel = dependence_panel().with_columns(
        ((pl.col("branch").str.slice(-3).cast(pl.Int64) % 2) == 0)
        .cast(pl.Float64).alias("backlog")
    )
    kwargs = {"target": "backlog", "hints": {"time": "week", "entity": "branch"}}
    report = profile(panel, **kwargs)
    assert not report.select(type="trajectory_slice")
    assert report.coverage["trajectory_slices"]["status"] == "ran_exact"
    assert profile(panel, **kwargs, budget="quick").coverage["trajectory_slices"]["status"] == "skipped"
    assert profile(panel, **kwargs, deadline_seconds=0).coverage["trajectory_slices"]["status"] == "skipped"
    assert onceover.profile(panel).coverage["trajectory_slices"]["status"] == "skipped"
    assert profile(panel, hints={"time": "week", "trajectory_entities": [["unavailable"]]}).coverage[
        "trajectory_slices"
    ]["status"] == "not_applicable"


def test_declared_ordinal_axis_and_large_unsigned_rule_cutoff():
    periods = [f"week_{i}" for i in range(12)]
    base = 2**63
    panel = dependence_panel().with_columns(
        pl.col("week").replace_strict(dict(enumerate(periods))).alias("week"),
        (pl.col("branch").str.slice(-3).cast(pl.UInt64) + base).alias("capacity"),
    ).drop("operating_model")
    report = profile(panel, target="backlog", hints={
        "ordered_axis": "week", "level_order": {"week": periods}, "entity": "branch",
        "roles": {"capacity": "measure"},
    })
    finding = report.select(type="trajectory_slice")[0]
    rule = finding["specification"]["definition"]["rule"][0]
    assert evidence_of(finding)["periods"] == periods
    assert rule["column"] == "capacity"
    cutoff = rule["value"]
    assert isinstance(cutoff, int) and base < cutoff < base + 127
    cond = pl.col("capacity") <= cutoff if rule["op"] == "le" else pl.col("capacity") > cutoff
    assert report.rows(finding["id"], panel).height == panel.filter(cond).height


def evidence_of(finding):
    return finding["evidence"][0]["metrics"]


def test_full_time_span_is_scored_and_replayed():
    panel = pl.concat([
        dependence_panel().with_columns(pl.col("week") + start)
        for start in range(0, 108, 12)
    ])
    report = profile(panel, target="backlog", hints={"time": "week", "entity": "branch"})
    entry = report.coverage["trajectory_slices"]
    assert "108 periods (0 to 107)" in entry["detail"]
    (finding,) = report.select(type="trajectory_slice")
    shown = evidence_of(finding)["full_panel"]["curve_periods"]
    assert (shown[0], shown[-1], len(shown)) == ("0", "107", 96)
    rows = report.rows(finding["id"], panel)
    assert (rows["week"].min(), rows["week"].max()) == (0, 107)
    assert rows.height == 64 * 108


def test_lazy_trajectory_input_uses_the_full_source_by_default(monkeypatch):
    from onceover import _source

    monkeypatch.setattr(_source, "_DEFAULT_SOURCE_ROW_CAP", 200)
    panel = dependence_panel().lazy()
    kwargs = {"target": "backlog", "hints": {"time": "week", "entity": "branch"}}
    report = profile(panel, **kwargs)
    assert report.source["basis"] == "full"
    assert report.select(type="trajectory_slice")
    sampled = profile(panel, source_row_cap=200, **kwargs)
    assert sampled.source["basis"] == "sampled"


def test_small_real_panel_tests_the_northeast_as_its_own_rule():
    from pathlib import Path

    regions = {
        "Northeast": "CT ME MA NH RI VT NJ NY PA",
        "Midwest": "IL IN MI OH WI IA KS MN MO NE ND SD",
        "South": "DE DC FL GA MD NC SC VA WV AL KY MS TN AR LA OK TX",
        "West": "AZ CO ID MT NV NM UT WY AK CA HI OR WA",
    }
    lookup = {state: region for region, states in regions.items() for state in states.split()}
    root = Path(__file__).resolve().parents[1]
    panel = (
        pl.read_csv(
            root / "benchmarks/corpus/data/crosscat/state-unemployment-long/data.csv",
            try_parse_dates=True,
        )
        .filter(pl.col("date").is_between(dt.date(2019, 1, 1), dt.date(2022, 12, 1)))
        .with_columns(pl.col("state").replace_strict(lookup).alias("region"))
    )
    report = profile(panel, target="unemployment_rate", hints={"time": "date", "entity": "state"})
    finding = next(
        f for f in report.select(type="trajectory_slice")
        if f["specification"]["definition"]["rule"] ==
        [{"op": "in", "column": "region", "values": ["Northeast"]}]
    )
    evidence = evidence_of(finding)
    assert finding["evidence"][0]["validation"]["method"] == "entity_full_panel_max_permutation"
    assert evidence["view"] == "entity_centered"
    assert evidence["confirmation_family"] == 14
    assert evidence["full_panel"]["inside_entities"] == 9
    assert evidence["full_panel"]["outside_entities"] == 42
    assert 0.02 < evidence["full_panel"]["p_adjusted"] < 0.05
    assert report.rows(finding["id"], panel).height == 9 * 48


def test_period_empty_for_entire_panel_does_not_make_every_entity_incomplete():
    panel = dependence_panel()
    panel = pl.concat([
        panel,
        panel.filter(pl.col("week") == 0).with_columns(
            pl.lit(12).cast(pl.Int64).alias("week"),
            pl.lit(None).cast(pl.Float64).alias("backlog"),
        ),
    ])
    report = profile(panel, target="backlog", hints={"time": "week", "entity": "branch"})
    (finding,) = report.select(type="trajectory_slice")
    assert evidence_of(finding)["periods"] == [str(i) for i in range(12)]
    assert "omitted 1 axis period(s) with no finite measure values" in report.coverage[
        "trajectory_slices"
    ]["detail"]
    assert report.rows(finding["id"], panel).height == 64 * 12
