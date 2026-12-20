"""An outcome recorded only on rows another column selects (#529)."""

import json
import re

import polars as pl
import pytest

import onceover

np = pytest.importorskip("numpy", reason="the generated frames need numpy")


def _account(rep, target):
    for f in json.loads(rep.to_json())["findings"]:
        ev = f["evidence"][0]
        if ev["method"]["detector"] == "outcome_account" and target in f["subject"]["columns"]:
            return f
    raise AssertionError("no outcome account")


def _screening(seed=20261221, n=20000):
    rng = np.random.default_rng(seed)
    dis = (rng.random(n) < 0.10).astype(int)
    test = np.where(dis == 1, rng.random(n) < 0.80, rng.random(n) < 0.10).astype(int)
    ver = np.where(test == 1, 1, (rng.random(n) < 0.10).astype(int))
    disease = pl.Series([int(d) if v == 1 else None for d, v in zip(dis, ver)], dtype=pl.Int64)
    return pl.DataFrame({"test_positive": test, "verified": ver, "disease": disease})


def test_verified_only_prevalence_is_qualified_and_reweighted():
    rep = onceover.profile(_screening(), target="disease")
    f = _account(rep, "disease")
    assert "depends on test_positive" in f["claim"]
    sel = f["evidence"][0]["metrics"]["selected_observation"]
    assert sel["column"] == "test_positive"
    m = re.search(r"'1' (\d+\.\d)%", sel["reweighted"])
    assert m and 8.0 < float(m.group(1)) < 12.0, sel["reweighted"]
    brief = rep.to_brief(5000)
    assert "of all rows" not in brief
    assert "of the rows where disease is recorded" in brief


def test_gaps_at_random_leave_the_account_alone():
    rng = np.random.default_rng(4)
    n = 5000
    g = rng.integers(0, 2, n)
    y = (rng.random(n) < 0.3).astype(int)
    y = pl.Series([int(v) if rng.random() > 0.4 else None for v in y], dtype=pl.Int64)
    rep = onceover.profile(pl.DataFrame({"g": g, "y": y}), target="y")
    f = _account(rep, "y")
    assert "selected_observation" not in f["evidence"][0]["metrics"]
    assert "recorded, and whether" not in f["claim"]


def test_numeric_outcome_selected_on_a_threshold():
    rng = np.random.default_rng(9)
    n = 6000
    x = rng.normal(0, 1, n)
    y = 10 + 3 * x + rng.normal(0, 1, n)
    keep = (x > 0) | (rng.random(n) < 0.15)
    df = pl.DataFrame({"x": x, "y": pl.Series([v if k else None for v, k in zip(y, keep)])})
    rep = onceover.profile(df, target="y")
    f = _account(rep, "y")
    sel = f["evidence"][0]["metrics"].get("selected_observation")
    assert sel and sel["column"] == "x"
    mean = float(re.search(r"the mean is (-?[\d.]+)", sel["reweighted"]).group(1))
    observed_mean = float(np.mean(y[keep]))
    assert abs(mean - 10) < abs(observed_mean - 10) and abs(mean - 10) < 0.6, (mean, observed_mean)
