"""A power-law tail is stated as a tail, not as an isolated cluster (#544)."""

import json

import polars as pl
import pytest

import onceover

np = pytest.importorskip("numpy", reason="the generated frames need numpy")


def _losses(seed=3, n=20000, alpha=1.8):
    rng = np.random.default_rng(seed)
    return pl.DataFrame({"loss": 50 * (1 - rng.uniform(0, 1, n)) ** (-1 / alpha)})


def _findings(rep):
    return json.loads(rep.to_json())["findings"]


def test_pareto_losses_state_the_tail_not_a_cluster():
    rep = onceover.profile(_losses())
    fs = _findings(rep)
    assert not [f for f in fs if "isolated high cluster" in f["claim"]]
    (tail,) = [f for f in fs if f["evidence"][0]["metrics"].get("kind") == "power_law_tail"]
    assert 1.5 < tail["evidence"][0]["metrics"]["tail_index"] < 2.3
    assert "as heavy as a power law" in tail["claim"]


def test_target_account_carries_the_tail():
    rep = onceover.profile(_losses(), target="loss")
    acc = next(f for f in _findings(rep) if f["evidence"][0]["method"]["detector"] == "outcome_account")
    assert 1.5 < acc["evidence"][0]["metrics"]["tail_index"] < 2.3
    assert "as heavy as a power law" in rep.to_brief(3000)


def test_light_tails_state_none():
    rng = np.random.default_rng(1)
    for v in (rng.normal(100, 15, 5000), rng.exponential(10, 5000), rng.gamma(2, 10, 5000)):
        rep = onceover.profile(pl.DataFrame({"y": v}), target="y")
        assert "power law" not in rep.to_json()


def test_planted_cluster_on_a_heavy_tail_stays_a_cluster():
    df = _losses()
    loss = df["loss"].to_numpy().copy()
    # Three distinct values far beyond the column's own largest
    # (16,697): the tail fitted without them expects about 0.02 values
    # there, so they stay an extreme-value statement.
    loss[:3] = [60000.0, 61000.0, 62500.0]
    fs = _findings(onceover.profile(pl.DataFrame({"loss": loss})))
    assert not [f for f in fs if f["evidence"][0]["metrics"].get("kind") == "power_law_tail"]
    cluster = [f for f in fs if "isolated high cluster of 3 values" in f["claim"]]
    assert cluster, [f["claim"] for f in fs]


def test_tail_statement_names_the_floor():
    fs = _findings(onceover.profile(_losses()))
    (tail,) = [f for f in fs if f["evidence"][0]["metrics"].get("kind") == "power_law_tail"]
    m = tail["evidence"][0]["metrics"]
    assert 50 <= m["lower_bound"] < 50.1
    assert "lower bound" in tail["claim"]
    assert m["cluster_size"] == 2 and m["cluster_probability"] > 0.05


def test_lognormal_tail_names_no_floor():
    rng = np.random.default_rng(5)
    fs = _findings(onceover.profile(pl.DataFrame({"y": rng.lognormal(0, 1.5, 20000)})))
    for f in fs:
        assert "lower_bound" not in f["evidence"][0]["metrics"]
