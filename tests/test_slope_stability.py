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


def _ar1(rng, n, rho):
    e = rng.normal(0, 1, n)
    out = np.empty(n)
    out[0] = e[0] / np.sqrt(1 - rho * rho)
    for i in range(1, n):
        out[i] = rho * out[i - 1] + e[i]
    return out


def test_independent_persistent_series_are_not_stated():
    hits = 0
    for seed in range(10):
        rng = np.random.default_rng(100 + seed)
        n = 730
        df = pl.DataFrame({"day": np.arange(n), "x": _ar1(rng, n, 0.9), "y": _ar1(rng, n, 0.9)})
        hits += len(_slope_findings(onceover.profile(df, target="y", hints={"ordered_axis": "day"})))
    assert hits <= 1


def test_stable_slope_with_persistent_x_and_residuals_is_not_stated():
    hits = 0
    for seed in range(10):
        rng = np.random.default_rng(200 + seed)
        n = 730
        x = _ar1(rng, n, 0.9)
        y = 5 + 1.5 * x + 1.5 * _ar1(rng, n, 0.9)
        df = pl.DataFrame({"day": np.arange(n), "x": x, "y": y})
        hits += len(_slope_findings(onceover.profile(df, target="y", hints={"ordered_axis": "day"})))
    assert hits <= 1


def test_large_offset_columns_keep_their_slopes():
    df = _issue_frame()
    df = df.with_columns(x=pl.col("x") + 1.6e9, y=pl.col("y") + 1.6e9)
    (f,) = _slope_findings(onceover.profile(df, target="y", hints={"ordered_axis": "day"}))
    m = f["evidence"][0]["metrics"]
    assert 1.7 < m["slope_before"] < 2.3
    assert -1.2 < m["slope_after"] < -0.6
