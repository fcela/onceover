"""Within-entity against pooled association on panel data (issue
#493).

When rows are entity by time and a target is designated, the
dependence screen compares the pooled rank correlation of each
numeric predictor with the target against the correlation within
each level of a key column (ranks demeaned by level). A reversal is
stated when the within correlation has the opposite sign and clears
a Bonferroni bar; "mostly between" when its 99% interval stays below
half the pooled one (docs in
crates/onceover-mines/src/within_entity.rs).
"""

import math
import random

import polars as pl

import onceover


def _stores(within_slope: float, between: float = 2.0, seed: int = 7) -> pl.DataFrame:
    """120 stores x 52 weeks. Store size q sets both the base price
    (expensive stores are bigger) and log sales; within a store, log
    sales move by `within_slope` per unit of price."""
    rng = random.Random(seed)
    rows = []
    for s in range(120):
        q = rng.gauss(0, 1)
        base = 10 + between * q
        for w in range(52):
            price = base + rng.gauss(0, 0.6)
            sales = math.exp(5 + 0.9 * q + within_slope * (price - base) + rng.gauss(0, 0.35))
            rows.append((s, w, price, sales))
    return pl.DataFrame(rows, schema=["store_id", "week", "price", "sales"], orient="row")


def _within(report) -> list[dict]:
    return [
        f
        for f in report.findings
        if f["type"] == "conditioned_association"
        and f["specification"].get("form") == "within_entity"
    ]


def test_reversal_within_stores_is_stated():
    report = onceover.profile(_stores(-0.35), target="sales")
    hits = _within(report)
    assert len(hits) == 1, [f["claim"] for f in report.findings]
    m = hits[0]["evidence"][0]["metrics"]
    assert m["entity_column"] == "store_id"
    assert m["outcome"] == "reversal"
    assert m["pooled_rho"] > 0.5 and m["within_r"] < -0.2
    assert m["levels"] == 120
    assert "opposite directions within store_id" in report.to_digest(4000)


def test_association_mostly_between_stores_is_stated():
    report = onceover.profile(_stores(0.0), target="sales")
    hits = _within(report)
    assert len(hits) == 1, [f["claim"] for f in report.findings]
    m = hits[0]["evidence"][0]["metrics"]
    assert m["outcome"] == "between"
    assert abs(m["within_r"]) < 0.1


def test_same_direction_within_and_between_stays_quiet():
    # Price varies within stores as much as between them, with the
    # same effect: no decomposition to state.
    rng = random.Random(3)
    rows = []
    for s in range(60):
        for w in range(40):
            price = rng.gauss(10, 2)
            rows.append((s, w, price, math.exp(5 - 0.3 * price + rng.gauss(0, 0.3))))
    df = pl.DataFrame(rows, schema=["store_id", "week", "price", "sales"], orient="row")
    assert _within(onceover.profile(df, target="sales")) == []


def test_no_target_no_check():
    assert _within(onceover.profile(_stores(-0.35))) == []
