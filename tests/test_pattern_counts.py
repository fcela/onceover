"""Rows that are counts of a few patterns, not duplicated records (#531)."""

import json

import polars as pl
import pytest

import onceover

np = pytest.importorskip("numpy", reason="the generated frames need numpy")


def _capture(seed=2, N=10000):
    rng = np.random.default_rng(seed)
    large = rng.random(N) < 0.3
    p = np.where(large, 0.6, 0.15)
    caps = np.column_stack([rng.random(N) < p for _ in range(3)]).astype(int)
    keep = caps.sum(1) > 0
    obs = caps[keep]
    return pl.DataFrame(
        {
            "size_class": np.where(large[keep], "large", "small"),
            "list1": obs[:, 0],
            "list2": obs[:, 1],
            "list3": obs[:, 2],
        }
    )


def _findings(rep):
    return json.loads(rep.to_json())["findings"]


def test_capture_histories_are_patterns_with_the_empty_history_absent():
    rep = onceover.profile(_capture())
    fs = _findings(rep)
    assert not [f for f in fs if f.get("type") == "duplicate_rows"]
    (sat,) = [
        f
        for f in fs
        if f["evidence"][0]["method"]["algorithm"] == "support_saturation"
    ]
    assert "no row has list1 = 0, list2 = 0 and list3 = 0 together" in sat["claim"]
    absent = sat["evidence"][0]["metrics"]["absent_combinations"]
    assert len(absent) == 2
    assert all(a["list1"] == "0" and a["list2"] == "0" and a["list3"] == "0" for a in absent)
    assert "What is wrong" not in rep.to_digest(20000)


def test_duplicated_records_are_still_duplicates():
    rng = np.random.default_rng(5)
    n = 2000
    df = pl.DataFrame(
        {"id_text": [f"r{i}" for i in rng.integers(0, 1500, n)], "amount": rng.normal(100, 20, n).round(2)}
    )
    df = pl.concat([df, df.head(300)])
    fs = _findings(onceover.profile(df))
    assert [f for f in fs if f.get("type") == "duplicate_rows"]
