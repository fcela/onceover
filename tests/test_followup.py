"""Incomplete follow-up of a delayed binary outcome (issue #509).

A conversion recorded some days after the click, extracted before
the latest clicks have had the time to convert: the latest rows'
observed rate falls toward the extract date with no change in the
true rate. The missingness pass states it when an event-time column
is present exactly where the target is true, never precedes the time
axis, and the latest rows are measurably short of the earlier rate
(docs in crates/onceover-mines/src/followup.rs).
"""

import datetime as dt
import random

import polars as pl

import onceover


def _clicks(extract: float = 60.0, seed: int = 7, per_day: int = 300) -> pl.DataFrame:
    """60 days of clicks; true conversion 10% throughout; delays
    lognormal around 3 or 7 days, capped by a 21-day window and by
    the extract time."""
    rng = random.Random(seed)
    rows = []
    for day in range(1, 61):
        for _ in range(per_day):
            mobile = rng.random() < 0.5
            converts = rng.random() < 0.10
            delay = rng.lognormvariate(1.95 if mobile else 1.10, 0.7) if converts else None
            seen = bool(converts and delay <= 21 and day + delay <= extract)
            rows.append(
                {
                    "click_day": day,
                    "device": "mobile" if mobile else "desktop",
                    "post": int(day >= 46),
                    "converted": int(seen),
                    "conversion_day": day + delay if seen else None,
                }
            )
    return pl.DataFrame(rows)


def _followup(report) -> list[dict]:
    return [f for f in report.findings if f["type"] == "incomplete_followup"]


def test_latest_rows_short_of_follow_up_are_stated():
    report = onceover.profile(_clicks(), target="converted", hints={"time": "click_day"})
    hits = _followup(report)
    assert len(hits) == 1, [f["claim"] for f in report.findings]
    f = hits[0]
    assert f["category"] == "missingness"
    assert sorted(f["subject"]["columns"]) == ["click_day", "conversion_day", "converted"]
    m = f["evidence"][0]["metrics"]
    assert m["event_column"] == "conversion_day"
    assert 15 <= m["delay_window"] <= 21
    assert 39 <= m["cutoff"] <= 45
    assert abs(m["mature_rate"] - 0.10) < 0.01
    assert m["recent_rate"] < m["mature_rate"] - 0.02
    # The drop is what the delays predict: the true rate is flat.
    assert abs(m["fit_z"]) <= 3.0
    assert "predict" in f["claim"] and "from incomplete follow-up alone" in f["claim"]
    assert "not yet fully observed" in report.to_digest(4000)


def test_full_follow_up_states_nothing():
    report = onceover.profile(
        _clicks(extract=90.0), target="converted", hints={"time": "click_day"}
    )
    assert _followup(report) == []
    assert "incomplete follow-up" in report.coverage["missingness"]["detail"]


def test_no_target_no_check():
    report = onceover.profile(_clicks(), hints={"time": "click_day"})
    assert _followup(report) == []


def test_date_axis_reads_in_days():
    df = _clicks(seed=3)
    start = dt.datetime(2026, 1, 1)
    df = df.with_columns(
        (pl.lit(start) + pl.duration(days=pl.col("click_day"))).alias("click_at"),
        (pl.lit(start) + pl.duration(seconds=(pl.col("conversion_day") * 86400).round())).alias(
            "converted_at"
        ),
    ).drop("click_day", "conversion_day", "post")
    report = onceover.profile(df, target="converted", hints={"time": "click_at"})
    hits = _followup(report)
    assert len(hits) == 1, [f["claim"] for f in report.findings]
    assert hits[0]["evidence"][0]["metrics"]["event_column"] == "converted_at"
    assert "days" in hits[0]["claim"] and "2026-03" in hits[0]["claim"]
