"""Selection rules on a rare flag (issue #499).

A programme flag set for the schools of one district whose baseline
score falls in the bottom tenth holds on 5% of rows. The covering
rules used to skip any target whose majority class holds 90% of
rows, and split a cutoff into several one-bin rules that each fell
below the support bar. A rare class the target model separates almost
perfectly is now searched (its rules need precision 0.95), single-bin
conditions widen to the cutoff on the same column, and a rule that
holds on every matching diagnostic row needs only the support bar.
"""

import random

import polars as pl

import onceover


def _schools(rule: bool, seed: int = 1) -> pl.DataFrame:
    rng = random.Random(seed)
    rows = []
    for district in ("A", "B"):
        block = []
        for _ in range(2000):
            ability = rng.gauss(50, 8)
            block.append([district, ability + rng.gauss(0, 10), ability + rng.gauss(0, 10)])
        cutoff = sorted(r[1] for r in block)[200]
        for r in block:
            if rule:
                flag = int(district == "A" and r[1] < cutoff)
            else:
                flag = int(rng.random() < 0.05)
            rows.append((r[0], r[1], r[2], flag))
    return pl.DataFrame(rows, schema=["district", "pre1", "post", "in_program"], orient="row")


def _flag_rules(report) -> list[dict]:
    return [
        f
        for f in report.findings
        if f["type"] == "if_then" and "in_program = 1" in f["claim"]
    ]


def test_selection_rule_on_a_rare_flag_is_stated():
    report = onceover.profile(_schools(rule=True))
    hits = _flag_rules(report)
    assert hits, [f["claim"] for f in report.findings]
    claim = hits[0]["claim"]
    assert 'district = "A"' in claim and "pre1 <=" in claim
    assert "in_program = 1" in report.to_digest(4000)


def test_random_rare_flag_has_no_rule():
    assert _flag_rules(onceover.profile(_schools(rule=False))) == []
