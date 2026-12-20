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
