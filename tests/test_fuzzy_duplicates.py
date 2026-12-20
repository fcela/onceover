"""Duplicate records with small differences in several fields
(issue #515).

A customer entered twice with a typo in the name and another in the
email, and perhaps a spend figure that has since moved. The
row-consistency pass finds candidate pairs from blocks on single
fields and scores each field as in record linkage; unique identifiers
such as the email take part (docs in crates/onceover-mines/src/rows.rs,
`fuzzy_duplicates`).
"""

import random
import string

import polars as pl

import onceover

FIRST = ["James", "Mary", "John", "Patricia", "Robert", "Jennifer", "Michael", "Linda", "David", "Barbara"]
LAST = ["Smith", "Johnson", "Williams", "Brown", "Jones", "Garcia", "Miller", "Davis", "Wilson", "Taylor"]


def _typo(rng: random.Random, s: str) -> str:
    chars = list(s)
    k = rng.choice([j for j, c in enumerate(chars) if c.isalpha()])
    chars[k] = rng.choice([c for c in string.ascii_lowercase if c != chars[k].lower()])
    return "".join(chars)


def _accounts(duplicates: int, seed: int = 1, n: int = 2000, move_spend: float = 0.0,
              coarse: bool = False) -> pl.DataFrame:
    """Accounts whose name and email are unique on every row (a
    middle name and the row number make them so); the duplicates
    carry a typo in both, and with `move_spend` a share of them a
    different spend."""
    rng = random.Random(seed)
    rows = []
    for i in range(n):
        middle = "".join(rng.choice(string.ascii_lowercase) for _ in range(5)).capitalize()
        name = f"{rng.choice(FIRST)} {middle} {rng.choice(LAST)}"
        spend = 180 + rng.gauss(0, 50)
        rows.append(
            {
                "account_id": i,
                "full_name": name,
                "email": name.lower().replace(" ", ".") + f"{i}@example.com",
                "dob": f"19{60 + i % 40}-0{1 + i % 9}-1{i % 9}",
                "postcode": f"010{10 + i % 10}",
                "loyalty": int(rng.random() < 0.4),
                "annual_spend": round(spend, -1) if coarse else round(spend, 2),
            }
        )
    for k in range(duplicates):
        r = dict(rows[k])
        local, domain = r["email"].split("@")
        r.update(
            account_id=n + k,
            full_name=_typo(rng, r["full_name"]),
            email=_typo(rng, local) + "@" + domain,
        )
        if rng.random() < move_spend:
            r["annual_spend"] = round(r["annual_spend"] + rng.uniform(20, 60), 2)
        rows.append(r)
    return pl.DataFrame(rows)


def _fuzzy(report) -> list[dict]:
    return [
        f
        for f in report.findings
        if f["type"] == "near_duplicate_rows"
        and f["evidence"][0]["method"]["algorithm"] == "record_linkage_score"
    ]


def test_typo_duplicates_with_unique_identifiers_are_stated():
    df = _accounts(300)
    assert df["email"].n_unique() == df.height and df["full_name"].n_unique() == df.height
    report = onceover.profile(df)
    (hit,) = _fuzzy(report)
    m = hit["evidence"][0]["metrics"]
    assert 285 <= m["near_duplicates"] <= 305
    assert set(m["varying_columns"]) == {"email", "full_name"}
    assert "email" in m["compared_columns"] and "account_id" not in m["compared_columns"]
    assert m["over_chance"] >= 4
    assert "if the fields agreed independently of one another" in hit["claim"]
    assert "small differences" in report.to_digest(4000)


def test_a_moved_spend_does_not_hide_the_duplicate():
    (hit,) = _fuzzy(onceover.profile(_accounts(300, move_spend=0.5)))
    m = hit["evidence"][0]["metrics"]
    assert 285 <= m["near_duplicates"] <= 305
    assert m["different_pairs_by_column"].get("annual_spend", 0) >= 100


def test_coarse_other_fields_still_find_the_duplicates():
    # Spend rounded to tens and a flag: no exact field identifies a
    # row, but the text fields' prefixes and suffixes still pair them.
    (hit,) = _fuzzy(onceover.profile(_accounts(300, coarse=True)))
    assert 285 <= hit["evidence"][0]["metrics"]["near_duplicates"] <= 305


def test_no_duplicates_no_statement():
    assert _fuzzy(onceover.profile(_accounts(0))) == []


def test_households_with_related_fields_are_not_duplicates():
    # Clean data whose fields move together: members of a household
    # share the surname, postcode and email domain, and spend follows
    # loyalty. No row repeats another person, and no two members share
    # a first name (and so an email).
    rng = random.Random(4)
    rows = []
    for h in range(700):
        surname = rng.choice(LAST) + rng.choice(["", "son", "er", "ley"])
        postcode = f"{rng.randint(10000, 99999)}"
        domain = f"{surname.lower()}{rng.randint(1, 99)}.net"
        loyalty = int(rng.random() < 0.4)
        # Members of a household have different first names.
        for first in rng.sample(FIRST, rng.randint(2, 4)):
            rows.append(
                {
                    "member_id": len(rows),
                    "full_name": f"{first} {surname}",
                    "email": f"{first.lower()}@{domain}",
                    "dob": f"19{rng.randint(40, 99)}-0{rng.randint(1, 9)}-1{rng.randint(0, 9)}",
                    "postcode": postcode,
                    "loyalty": loyalty,
                    "annual_spend": round(150 + 60 * loyalty + rng.gauss(0, 30), 2),
                }
            )
    assert _fuzzy(onceover.profile(pl.DataFrame(rows))) == []
