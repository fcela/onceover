"""A slope change along an ordered axis is not a step (issue #522).

The ordered-axis level scan takes the best two-mean split, which on
any monotone series has a large t. A level shift is now stated only
when the step also stands out from the trend along the axis (bent at
the located slope break, when there is one).
"""

import random

import polars as pl

import onceover


def _relation(kind: str, seed: int = 0, n: int = 6000) -> pl.DataFrame:
    rng = random.Random(seed)
    rows = []
    for _ in range(n):
        r = rng.uniform(25, 80)
        if kind == "kink":
            y = 20 + 0.8 * r - 0.5 * max(0.0, r - 50) + rng.gauss(0, 4)
        elif kind == "step":
            y = 20 + 0.5 * r + 8 * (r > 50) + rng.gauss(0, 4)
        else:
            y = 20 + 0.5 * r + rng.gauss(0, 4)
        rows.append((r, y))
    return pl.DataFrame(rows, schema=["r", "y"], orient="row")


def _axis(report, kind: str) -> list[dict]:
    return [
        f
        for f in report.findings
        if f["type"] == kind and f["evidence"][0]["method"]["detector"] == "ordered_axis"
    ]


def _profile(kind: str):
    return onceover.profile(_relation(kind), target="y", hints={"ordered_axis": "r"})


def test_slope_change_is_not_stated_as_a_step():
    report = _profile("kink")
    assert _axis(report, "level_shift") == [], [f["claim"] for f in report.findings]
    (slope,) = _axis(report, "slope_break")
    assert 48 < slope["evidence"][0]["metrics"].get("break_value", 50) < 52 or "50." in slope["claim"]
    assert "steps up" not in report.to_digest(4000)


def test_a_step_on_a_trend_is_still_stated():
    assert len(_axis(_profile("step"), "level_shift")) == 1


def test_a_straight_line_has_no_step():
    assert _axis(_profile("line"), "level_shift") == []
