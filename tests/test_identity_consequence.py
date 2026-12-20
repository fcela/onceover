"""What an exact linear identity means for reading its columns (#530)."""

import json

import polars as pl
import pytest

import onceover

np = pytest.importorskip("numpy", reason="the generated frames need numpy")


def _identities(rep):
    return [
        f
        for f in json.loads(rep.to_json())["findings"]
        if f.get("type") == "arithmetic_identity"
    ]


def test_shares_summing_to_one_are_a_composition():
    rng = np.random.default_rng(1)
    n = 3000
    shares = rng.dirichlet([2, 3, 3, 2], n)
    df = pl.DataFrame({f"share_{c}": shares[:, i] for i, c in enumerate("abcd")})
    df = df.with_columns(pl.Series("y", 3 * shares[:, 0] + rng.normal(0, 1, n)))
    found = [
        f
        for f in _identities(onceover.profile(df, target="y"))
        if f["evidence"][0]["metrics"].get("consequence") == "composition"
    ]
    assert found
    assert "add up to 1 on every row" in found[0]["claim"]


def test_age_period_cohort_is_a_linear_tie():
    rng = np.random.default_rng(2)
    n = 3000
    period = rng.integers(1990, 2021, n)
    age = rng.integers(20, 80, n)
    df = pl.DataFrame(
        {"age": age, "period": period, "cohort": period - age, "y": rng.normal(0, 3, n)}
    )
    found = [
        f
        for f in _identities(onceover.profile(df, target="y"))
        if f["evidence"][0]["metrics"].get("consequence") == "linear_tie"
    ]
    assert found
    assert "cannot tell their separate linear effects apart" in found[0]["claim"]


def test_total_of_parts():
    rng = np.random.default_rng(3)
    n = 2000
    parts = rng.gamma(2, 10, (n, 3))
    df = pl.DataFrame(
        {"a": parts[:, 0], "b": parts[:, 1], "c": parts[:, 2], "total": parts.sum(1)}
    )
    kinds = {
        f["evidence"][0]["metrics"].get("consequence") for f in _identities(onceover.profile(df))
    }
    assert "total_of_parts" in kinds
