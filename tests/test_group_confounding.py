"""A declared group contrast mixed with another grouping (#563)."""

import json

import polars as pl
import pytest

import onceover

np = pytest.importorskip("numpy", reason="the generated frames need numpy")


def _frame(rng, n, treated_share_by_batch, batch_shift=1.5):
    batch = np.array([1] * (n // 2) + [2] * (n // 2))
    treated = np.zeros(n, int)
    for b, share in zip((1, 2), treated_share_by_batch):
        idx = np.where(batch == b)[0]
        treated[rng.choice(idx, int(round(share * len(idx))), replace=False)] = 1
    expr = rng.normal(0, 1, (n, 40))
    expr[:, :5] += treated[:, None] * 1.2
    expr[:, 5:25] += (batch == 2)[:, None] * batch_shift
    return pl.DataFrame({"batch": batch, "treated": treated}).with_columns(
        [pl.Series(f"gene_{j:03d}", expr[:, j]) for j in range(40)]
    )


def _mixed(rep):
    return [
        f
        for f in json.loads(rep.to_json())["findings"]
        if f["specification"].get("form") == "mixed_grouping"
    ]


def test_batch_confounded_contrast_is_named_and_qualified():
    df = _frame(np.random.default_rng(0), 120, (0.2, 0.8))
    rep = onceover.profile(df, target="treated", hints={"contrast": ("treated", 1)})
    (f,) = _mixed(rep)
    m = f["evidence"][0]["metrics"]
    assert m["stratifier"] == "batch"
    verdicts = {r["measure"]: r["verdict"] for r in m["measures"]}
    assert all(verdicts[f"gene_{j:03d}"] == "holds" for j in range(5))
    assert sum(v == "gone" for v in verdicts.values()) >= 10
    digest = rep.to_digest()
    assert "mixed with batch" in digest
    assert "unadjusted" in digest
    assert "152333%" not in digest


def test_balanced_batch_or_inert_grouping_is_not_named():
    rng = np.random.default_rng(1)
    rep = onceover.profile(
        _frame(rng, 120, (0.5, 0.5)), target="treated", hints={"contrast": ("treated", 1)}
    )
    assert _mixed(rep) == []
    rep = onceover.profile(
        _frame(rng, 120, (0.2, 0.8), batch_shift=0.0),
        target="treated",
        hints={"contrast": ("treated", 1)},
    )
    assert _mixed(rep) == []
