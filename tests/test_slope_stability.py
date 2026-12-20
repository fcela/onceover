"""A relation that reverses along a declared ordered axis (#542)."""

import json

import polars as pl
import pytest

import onceover

np = pytest.importorskip("numpy", reason="the generated frames need numpy")


def _slope_findings(rep):
    return [
        f
        for f in json.loads(rep.to_json())["findings"]
        if f["evidence"][0]["method"]["detector"] == "slope_stability"
    ]


def _issue_frame(seed=7, n=730, before=2.0, after=-1.0):
    rng = np.random.default_rng(seed)
    day = np.arange(n)
    x = rng.normal(0, 1, n)
    y = 10 + np.where(day < 400, before, after) * x + rng.normal(0, 1.5, n)
    return pl.DataFrame({"day": day, "x": x, "y": y})


def test_sign_flip_along_the_axis_is_stated():
    rep = onceover.profile(_issue_frame(), target="y", hints={"ordered_axis": "day"})
    (f,) = _slope_findings(rep)
    m = f["evidence"][0]["metrics"]
    assert 1.7 < m["slope_before"] < 2.3
    assert -1.2 < m["slope_after"] < -0.6
    assert 380 <= float(m["breakpoint"]) <= 420
    assert m["reverses"] is True
    brief = rep.to_brief(2500)
    assert "reverses along day" in brief
    assert "describes neither part" in brief


def test_stable_slope_and_level_shift_are_not_stated():
    rng = np.random.default_rng(1)
    n = 730
    day = np.arange(n)
    x = rng.normal(0, 1, n)
    y = 10 + 1.5 * x + np.where(day < 400, 0.0, 5.0) + rng.normal(0, 1.5, n)
    rep = onceover.profile(
        pl.DataFrame({"day": day, "x": x, "y": y}), target="y", hints={"ordered_axis": "day"}
    )
    assert _slope_findings(rep) == []


def test_no_declared_axis_runs_no_scan():
    rep = onceover.profile(_issue_frame(), target="y")
    assert _slope_findings(rep) == []
