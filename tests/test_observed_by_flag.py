"""Observed values where a column is mostly missing, against where it
is present (issue #498).

Income is missing on nonrespondents (`responded = 0`), and an
administrative follow-up recovers it for a random tenth of them. The
missingness pass compares the values observed on the flag state that
marks the gaps with those on the other state, overall and at the
same value of the most correlated other column (docs in
crates/onceover-mines/src/nonresponse.rs).
"""

import math
import random

import polars as pl

import onceover


def _survey(mechanism: str, seed: int = 20261218, n: int = 8000) -> pl.DataFrame:
    """`mechanism`: "income" (missing depends on income itself),
    "x" (depends on x only) or "random"."""
    rng = random.Random(seed)
    rows = []
    for i in range(n):
        x = rng.gauss(0, 1)
        y = 50 + 10 * x + rng.gauss(0, 12)
        if mechanism == "income":
            p = 1 / (1 + math.exp(-(-1.2 + 0.045 * (y - 50))))
        elif mechanism == "x":
            p = 1 / (1 + math.exp(-(-1.2 + 0.9 * x)))
        else:
            p = 0.25
        missing = rng.random() < p
        follow = missing and rng.random() < 0.1
        income = y if (not missing or follow) else None
        rows.append((i, x, income, int(not missing), int(follow)))
    return pl.DataFrame(
        rows, schema=["id", "x", "income", "responded", "followup_admin"], orient="row"
    )


def _observed(report) -> list[dict]:
    return [
        f
        for f in report.findings
        if f["evidence"][0]["method"]["algorithm"] == "observed_by_flag"
    ]


def test_followup_values_unlike_respondents_are_stated():
    report = onceover.profile(_survey("income"))
    (hit,) = _observed(report)
    m = hit["evidence"][0]["metrics"]
    assert m["column"] == "income" and m["flag_column"] == "responded"
    assert m["difference"] > 5 and m["adjusted_for"] == "x"
    assert m["adjusted_interval"][0] > 0
    assert "a straight-line adjustment for x does not account for it" in hit["claim"]
    assert "other columns, and other forms of x, were not checked" in hit["claim"]
    assert "random" not in hit["claim"]
    assert "values observed where responded = 0" in report.to_digest(4000)


def test_gaps_that_depend_on_x_are_accounted_for_within_a_bound():
    report = onceover.profile(_survey("x"))
    (hit,) = _observed(report)
    m = hit["evidence"][0]["metrics"]
    lo, hi = m["adjusted_interval"]
    assert -m["material_difference"] < lo and hi < m["material_difference"]
    assert "a straight-line adjustment for x accounts for it" in hit["claim"]


def test_gaps_that_depend_on_a_category_are_not_called_random():
    # Income differs by region and the gaps depend on region only: no
    # numeric column explains it, so the claim must not reach any
    # conclusion about the other columns.
    rng = random.Random(7)
    effect = {"north": -12, "south": -4, "east": 4, "west": 12}
    p_miss = {"north": 0.1, "south": 0.2, "east": 0.35, "west": 0.55}
    rows = []
    for i in range(8000):
        region = rng.choice(list(effect))
        y = 50 + effect[region] + rng.gauss(0, 8)
        missing = rng.random() < p_miss[region]
        follow = missing and rng.random() < 0.1
        rows.append((i, region, rng.gauss(0, 1), y if (not missing or follow) else None, int(not missing)))
    df = pl.DataFrame(rows, schema=["id", "region", "noise", "income", "responded"], orient="row")
    (hit,) = _observed(onceover.profile(df))
    assert "adjusted_for" not in hit["evidence"][0]["metrics"]
    assert "does not say whether other columns account for the difference" in hit["claim"]
    assert "random" not in hit["claim"] and "imputation" not in hit["claim"]


def test_an_imprecise_adjusted_gap_is_not_read_as_explained():
    # Few follow-ups: the adjusted gap's interval is wider than the
    # materiality bound, so the claim says it cannot tell.
    rng = random.Random(11)
    rows = []
    for i in range(8000):
        x = rng.gauss(0, 1)
        y = 50 + 20 * x + rng.gauss(0, 20)
        missing = rng.random() < 1 / (1 + math.exp(-(-1.2 + 1.5 * x)))
        follow = missing and rng.random() < 0.02
        rows.append((i, x, y if (not missing or follow) else None, int(not missing)))
    df = pl.DataFrame(rows, schema=["id", "x", "income", "responded"], orient="row")
    (hit,) = _observed(onceover.profile(df))
    m = hit["evidence"][0]["metrics"]
    lo, hi = m["adjusted_interval"]
    assert lo < 0 < hi and hi - lo > 2 * m["material_difference"]
    assert "too wide to say whether x accounts for it" in hit["claim"]


def test_random_gaps_state_nothing():
    assert _observed(onceover.profile(_survey("random"))) == []
