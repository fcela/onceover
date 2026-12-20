"""Two series that drift along a declared ordered axis look related in
levels while their changes are unrelated (#525)."""

import json

import polars as pl
import pytest

import onceover

np = pytest.importorskip("numpy", reason="the generated frames need numpy")


def _walks(seed=3, n=300):
    rng = np.random.default_rng(seed)
    x = np.cumsum(rng.normal(0.08, 1.0, n))
    y = np.cumsum(rng.normal(0.05, 1.0, n))
    return pl.DataFrame({"month": np.arange(n), "x": x, "y": y})


def _xy_findings(rep):
    out = []
    for f in json.loads(rep.to_json())["findings"]:
        cols = set(f["subject"]["columns"]) - {"month"}
        if cols == {"x", "y"}:
            out.append(f)
    return out


def test_independent_walks_are_not_called_predictable():
    rep = onceover.profile(_walks(), target="y", hints={"ordered_axis": "month"})
    digest = rep.to_digest()
    assert "y is predictable from x" not in digest
    assert "reflects the shared drift" in digest
    found = _xy_findings(rep)
    assert found
    for f in found:
        assert "shared drift" in f["claim"], f["claim"]
        drift = f["evidence"][0]["metrics"]["shared_drift"]
        assert drift["axis"] == "month"
        assert abs(drift["drivers"][0]["change_correlation"]) < 0.2


def test_related_walks_keep_the_statement():
    rng = np.random.default_rng(5)
    n = 300
    x = np.cumsum(rng.normal(0.08, 1.0, n))
    y = 2.0 * x + rng.normal(0.0, 0.5, n)
    df = pl.DataFrame({"month": np.arange(n), "x": x, "y": y})
    rep = onceover.profile(df, target="y", hints={"ordered_axis": "month"})
    for f in _xy_findings(rep):
        assert "shared drift" not in f["claim"], f["claim"]
        assert "shared_drift" not in f["evidence"][0]["metrics"]


def test_no_declared_axis_leaves_statements_alone():
    rep = onceover.profile(_walks(), target="y")
    for f in _xy_findings(rep):
        assert "shared drift" not in f["claim"], f["claim"]


def test_repeated_axis_values_are_not_checked():
    df = _walks()
    panel = pl.concat([df, df.with_columns(pl.col("x") + 1.0, pl.col("y") - 1.0)])
    rep = onceover.profile(panel, target="y", hints={"ordered_axis": "month"})
    for f in _xy_findings(rep):
        assert "shared drift" not in f["claim"], f["claim"]
