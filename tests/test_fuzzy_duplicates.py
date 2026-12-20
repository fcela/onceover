"""Duplicate records with small spelling differences in several text
fields (issue #515).

A customer entered twice with a typo in the name and another in the
email agrees exactly on every other field. The row-consistency pass
blocks rows on the non-text, non-unique columns and compares text
columns by edit similarity; it states the rows when at least two
text fields differ slightly, against a chance baseline (docs in
crates/onceover-mines/src/rows.rs, `fuzzy_duplicates`).
"""

import random
import string

import polars as pl

import onceover

FIRST = ["James", "Mary", "John", "Patricia", "Robert", "Jennifer", "Michael", "Linda"]
LAST = ["Smith", "Johnson", "Williams", "Brown", "Jones", "Garcia", "Miller", "Davis"]


def _accounts(duplicates: int, seed: int = 1, n: int = 2000) -> pl.DataFrame:
    rng = random.Random(seed)
    rows = []
    for i in range(n):
        name = f"{rng.choice(FIRST)} {rng.choice(LAST)}"
        rows.append(
            {
                "account_id": i,
                "full_name": name,
                "email": name.lower().replace(" ", ".") + f"{i % 89}@example.com",
                "loyalty": int(rng.random() < 0.4),
                "annual_spend": round(180 + rng.gauss(0, 50), 2),
            }
        )

    def typo(s: str) -> str:
        chars = list(s)
        k = rng.choice([j for j, c in enumerate(chars) if c.isalpha()])
        chars[k] = rng.choice([c for c in string.ascii_lowercase if c != chars[k].lower()])
        return "".join(chars)

    for k in range(duplicates):
        r = dict(rows[k])
        local = r["email"].split("@")[0]
        r.update(account_id=n + k, full_name=typo(r["full_name"]), email=typo(local) + "@example.com")
        rows.append(r)
    return pl.DataFrame(rows)


def _fuzzy(report) -> list[dict]:
    return [
        f
        for f in report.findings
        if f["type"] == "near_duplicate_rows"
        and f["evidence"][0]["method"]["algorithm"] == "blocked_text_similarity"
    ]


def test_typo_duplicates_in_two_fields_are_stated():
    report = onceover.profile(_accounts(300))
    (hit,) = _fuzzy(report)
    m = hit["evidence"][0]["metrics"]
    # A few chance coincidences may join them (the baseline is stated).
    assert 280 <= m["near_duplicates"] <= 305
    assert sorted(m["varying_columns"]) == ["email", "full_name"]
    assert m["over_chance"] >= 4
    assert "small spelling differences" in report.to_digest(4000)


def test_no_duplicates_no_statement():
    assert _fuzzy(onceover.profile(_accounts(0))) == []


def test_coarse_blocks_are_not_compared():
    # Without the spend column the remaining non-text column (loyalty)
    # does not resolve rows, so no pair is compared.
    df = _accounts(300).drop("annual_spend")
    assert _fuzzy(onceover.profile(df)) == []
