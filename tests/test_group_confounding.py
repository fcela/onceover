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


def _custom(rng, n, shares, columns, float_batch=False):
    """columns: list of (group effect, batch shift) per measure."""
    batch = np.array([1] * (n // 2) + [2] * (n // 2))
    treated = np.zeros(n, int)
    for b, share in zip((1, 2), shares):
        idx = np.where(batch == b)[0]
        treated[rng.choice(idx, int(round(share * len(idx))), replace=False)] = 1
    data = {"batch": batch.astype(float) if float_batch else batch, "treated": treated}
    for j, (effect, shift) in enumerate(columns):
        data[f"m_{j:02d}"] = rng.normal(0, 1, n) + effect * treated + shift * (batch == 2)
    return pl.DataFrame(data)


def _verdicts(rep):
    (f,) = _mixed(rep)
    return f, {r["measure"]: r["verdict"] for r in f["evidence"][0]["metrics"]["measures"]}


def test_shrunk_but_clear_and_reversed_differences_are_not_called_gone():
    rng = np.random.default_rng(5)
    cols = [(0.0, 1.5)] * 6 + [(1.2, 4.0), (-1.0, 4.0)]
    df = _custom(rng, 400, (0.2, 0.8), cols)
    rep = onceover.profile(df, target="treated", hints={"contrast": ("treated", 1)})
    f, v = _verdicts(rep)
    assert v["m_06"] == "weakened", v
    assert v["m_07"] == "reverses", v
    other_way = f["claim"].split("differ the other way (")[1].split(")")[0]
    assert "m_07" in other_way.split(", ")
    # Every checked measure appears in the sentence exactly once.
    m = f["evidence"][0]["metrics"]
    assert sum(m[k] for k in ("held", "gone", "weakened", "reversed", "not_attributable")) == len(v)


def test_shrunk_but_clear_difference_on_an_unshifted_measure_is_weakened():
    # m_06's raw difference is partly carried by six treated rows in
    # three batches the pooled difference cannot use (fewer than three
    # treated rows each). Within the usable batches it is still clear
    # of zero but under half its raw size, and batch does not shift it.
    rng = np.random.default_rng(1)
    sizes = {1: 200, 2: 200, 3: 100, 4: 100, 5: 100}
    batch = np.concatenate([[b] * s for b, s in sizes.items()])
    treated = np.zeros(len(batch), int)
    for b, share in ((1, 0.3), (2, 0.7)):
        idx = np.where(batch == b)[0]
        treated[rng.choice(idx, int(share * len(idx)), replace=False)] = 1
    uncovered = []
    for b in (3, 4, 5):
        idx = np.where(batch == b)[0]
        treated[idx[:2]] = 1
        uncovered += list(idx[:2])
    n = len(batch)
    data = {"batch": batch, "treated": treated}
    for j in range(6):
        data[f"m_{j:02d}"] = rng.normal(0, 1, n) + 1.5 * (batch == 2)
    x = rng.normal(0, 1, n) + 0.6 * treated
    x[uncovered] += 20
    data["m_06"] = x
    rep = onceover.profile(
        pl.DataFrame(data), target="treated", hints={"contrast": ("treated", 1)}
    )
    f, v = _verdicts(rep)
    (row,) = [r for r in f["evidence"][0]["metrics"]["measures"] if r["measure"] == "m_06"]
    assert row["stratifier_shift_p"] > 1e-3
    assert abs(row["adjusted_difference"] / row["adjusted_se"]) >= 3
    assert abs(row["adjusted_difference"]) < abs(row["difference"]) / 2
    assert v["m_06"] == "weakened", v
    still = f["claim"].split("but by less than half as much, or not clearly (")[1].split(")")[0]
    assert "m_06" in still.split(", ")
    assert "does not move" not in f["claim"]


def test_float_coded_batch_is_a_grouping_candidate():
    df = _frame(np.random.default_rng(0), 120, (0.2, 0.8)).with_columns(
        pl.col("batch").cast(pl.Float64)
    )
    rep = onceover.profile(df, target="treated", hints={"contrast": ("treated", 1)})
    (f,) = _mixed(rep)
    assert f["evidence"][0]["metrics"]["stratifier"] == "batch"
