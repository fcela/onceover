"""An integer period index declared as the time axis (issue #504).

`hints={"time": "month"}` on an integer column (month 1..72) used to
leave the series pass skipped, because it read only calendar axes.
It now describes each measure along the integer steps: a trend per
step, a cycle counted in steps, or step-to-step persistence. Calendar
gaps, dimension shares and per-entity series still need a date axis.
"""

import math
import random

import polars as pl

import onceover


def _monthly(seed: int = 11, cycle: float = 6.0, trend: float = 0.1, rho: float = 0.6):
    rng = random.Random(seed)
    eps, rows = 0.0, []
    for t in range(1, 73):
        eps = rho * eps + rng.gauss(0, 1.2)
        y = 50 + trend * t + cycle * math.sin(2 * math.pi * (t - 46) / 12) + eps
        rows.append((t, round(y, 3), int(t >= 49)))
    return pl.DataFrame(rows, schema=["month", "visits", "intervention"], orient="row")


def _series(report) -> list[dict]:
    return [f for f in report.findings if f["type"] == "series_structure"]


def test_cycle_counted_in_steps():
    report = onceover.profile(_monthly(), hints={"time": "month"})
    (hit,) = [f for f in _series(report) if f["evidence"][0]["metrics"]["kind"] == "cycle"]
    m = hit["evidence"][0]["metrics"]
    assert m["lag_steps"] == 12 and m["period"] == "12 steps"
    assert "visits repeats every 12 steps along month" in report.to_digest(3000)
    assert report.coverage["series"]["status"].startswith("ran")


def test_persistence_and_trend_per_step():
    rng = random.Random(5)
    eps, rows = 0.0, []
    for t in range(200):
        eps = 0.8 * eps + rng.gauss(0, 1)
        rows.append((t, 0.05 * t + eps))
    df = pl.DataFrame(rows, schema=["period", "level"], orient="row")
    report = onceover.profile(df, hints={"time": "period"})
    kinds = {f["evidence"][0]["metrics"]["kind"]: f for f in _series(report)}
    assert "trend" in kinds, [f["claim"] for f in report.findings]
    m = kinds["trend"]["evidence"][0]["metrics"]
    assert abs(m["slope_per_step"] - 0.05) < 0.02
    assert "per step" in kinds["trend"]["claim"]
    assert "persistence" in kinds


def test_without_a_declared_axis_the_skip_says_how_to_declare_one():
    report = onceover.profile(_monthly())
    assert _series(report) == []
    assert "hints.time" in report.coverage["series"]["detail"]
