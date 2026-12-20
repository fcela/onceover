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
    assert m["adjusted_difference"] / m["adjusted_se"] > 3
    assert "imputation that treats its gaps as random" in hit["claim"]
    assert "values observed where responded = 0" in report.to_digest(4000)


def test_gaps_random_given_x_are_said_to_be_so():
    report = onceover.profile(_survey("x"))
    (hit,) = _observed(report)
    assert "the gaps look random given x" in hit["claim"]


def test_random_gaps_state_nothing():
    assert _observed(onceover.profile(_survey("random"))) == []
