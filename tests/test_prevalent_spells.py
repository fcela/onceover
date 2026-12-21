"""Spells observed while under way: time spent and time to come (#558)."""

import json

import polars as pl
import pytest

import onceover

np = pytest.importorskip("numpy", reason="the generated frames need numpy")


def _hits(df):
    rep = onceover.profile(df)
    return rep, [
        f
        for f in json.loads(rep.to_json())["findings"]
        if f["evidence"][0]["method"]["detector"] == "prevalent_spells"
    ]


def test_in_progress_spells_are_stated_with_the_length_weighted_mean():
    rng = np.random.default_rng(20261220)
    n = 4000
    length = np.exp(rng.normal(np.log(6) + 0.64, 0.8, n))
    u = rng.uniform(size=n)
    df = pl.DataFrame(
        {
            "spell_id": np.arange(1, n + 1),
            "elapsed_months": np.round(u * length, 3),
            "residual_months": np.round((1 - u) * length, 3),
        }
    )
    rep, (f,) = _hits(df)
    m = f["evidence"][0]["metrics"]
    assert 15 < m["mean_total"] < 16.5
    assert 7.8 < m["length_weighted_mean_total"] < 8.8
    assert "over-represent long ones" in rep.to_digest()


def test_independent_skewed_columns_and_fixed_splits_are_not_stated():
    rng = np.random.default_rng(4)
    n = 4000
    pairs = [
        (rng.exponential(5, n), rng.exponential(5, n)),
        (np.exp(rng.normal(1, 1.2, n)), np.exp(rng.normal(1, 1.2, n))),
    ]
    u = rng.uniform(size=n)
    pairs.append((10 * u, 10 * (1 - u)))
    for a, b in pairs:
        _, hits = _hits(pl.DataFrame({"a": np.round(a, 3), "b": np.round(b, 3)}))
        assert hits == []


def _spells(seed=20261220, n=4000):
    rng = np.random.default_rng(seed)
    length = np.exp(rng.normal(np.log(6) + 0.64, 0.8, n))
    u = rng.uniform(size=n)
    return np.round(u * length, 3), np.round((1 - u) * length, 3)


def test_roles_follow_the_names_not_the_column_order():
    spent, to_come = _spells()
    df = pl.DataFrame({"months_remaining": to_come, "months_elapsed": spent})
    _, (f,) = _hits(df)
    assert "months_elapsed looks like the time already spent" in f["claim"]
    assert "months_remaining the time still to come" in f["claim"]


def test_without_names_the_roles_are_not_assigned():
    a, b = _spells()
    _, (f,) = _hits(pl.DataFrame({"a": a, "b": b}))
    assert "the data cannot say which is which" in f["claim"]
