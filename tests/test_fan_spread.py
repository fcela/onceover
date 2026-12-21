"""A relation carried by spread behind a weak association (#549)."""

import json

import polars as pl
import pytest

import onceover

np = pytest.importorskip("numpy", reason="the generated frames need numpy")


def _fans(rep):
    return [
        f
        for f in json.loads(rep.to_json())["findings"]
        if f["evidence"][0]["method"]["detector"] == "fan_spread"
    ]


def test_sign_cancelling_mixture_is_stated():
    rng = np.random.default_rng(2802)
    n = 2000
    x = rng.normal(0, 1, n)
    cls = rng.random(n) < 0.5
    y = np.where(cls, 4 * x, -4 * x) + rng.normal(0, 1, n)
    rep = onceover.profile(pl.DataFrame({"dose_z": x, "response": y}), target="response")
    (f,) = _fans(rep)
    m = f["evidence"][0]["metrics"]
    assert m["shape"] == "outward"
    assert m["spread_ratio"] > 4
    assert m["bimodal_ends"] is True
    assert "two separate groups" in rep.to_digest()


def test_independent_noise_and_strong_relations_are_not_stated():
    rng = np.random.default_rng(1)
    n = 2000
    x = rng.normal(0, 1, n)
    for y in (rng.normal(0, 1, n), 2 * x + rng.normal(0, 1, n) * np.abs(x)):
        rep = onceover.profile(pl.DataFrame({"x": x, "y": y}), target="y")
        assert _fans(rep) == []
