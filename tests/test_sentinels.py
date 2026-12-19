"""Sentinel values as missing-data encodings (issue #55): a
repeated implausible value concentrated in a row window is
reported with its extent; genuine repeated values stay quiet."""

import random

import polars as pl

import onceover


def _hits(report) -> list:
    return [f for f in report.findings if f.get("type") == "sentinel_values"]


def _gaussian(seed: int, n: int = 2000) -> list[float]:
    rng = random.Random(seed)
    return [rng.gauss(50, 10) for _ in range(n)]


def test_sentinel_block_is_named_with_its_window():
    vals = _gaussian(44)
    rng = random.Random(7)
    for i in range(600, 760):
        if rng.random() < 0.5:
            vals[i] = -999.0
    report = onceover.profile(pl.DataFrame({"amount": vals}))
    hits = _hits(report)
    assert len(hits) == 1
    claim = hits[0]["claim"]
    assert "-999" in claim and "amount" in claim
    payload = hits[0]["evidence"][0]["metrics"]
    assert payload["value"] == -999.0
    assert payload["occurrences"] >= 20
    # The reported window is the shortest covering >= 80% of the
    # occurrences; it must lie inside the planted block (it need
    # not start at the block's edge).
    assert 600 <= payload["window_start_row"]
    assert payload["window_end_row"] <= 759
    assert payload["window_span_rows"] <= 160
    assert payload["window_occurrences"] * 5 >= payload["occurrences"] * 4
    assert payload["mean_excluding"] > 45.0 > payload["mean_with"]


def test_negative_code_in_nonnegative_counts_fires():
    rng = random.Random(3)
    vals = [rng.randrange(0, 6) for _ in range(1500)]
    for i in range(300, 420):
        vals[i] = -1
    report = onceover.profile(pl.DataFrame({"count": vals}))
    hits = _hits(report)
    assert len(hits) == 1
    assert hits[0]["evidence"][0]["metrics"]["value"] == -1.0


def test_clean_gaussian_is_quiet():
    report = onceover.profile(pl.DataFrame({"amount": _gaussian(45)}))
    assert _hits(report) == []


def test_zero_inflated_counts_are_quiet():
    rng = random.Random(5)
    vals = [0 if rng.random() < 0.4 else rng.randrange(1, 8) for _ in range(2000)]
    report = onceover.profile(pl.DataFrame({"count": vals}))
    assert _hits(report) == []


def test_scattered_far_value_is_quiet():
    vals = _gaussian(46)
    for i in range(0, 2000, 80):
        vals[i] = -999.0
    report = onceover.profile(pl.DataFrame({"amount": vals}))
    assert _hits(report) == []


def test_constant_column_is_quiet():
    report = onceover.profile(pl.DataFrame({"x": [7.5] * 500}))
    assert _hits(report) == []


# Issue #495: 0 is an ordinary value of an integer code range. In a
# frame sorted by the column every value sits in a narrow row window,
# so the first id is not a missing-data code.


def test_first_id_of_a_sorted_entity_column_is_quiet():
    rng = random.Random(7)
    clinic = [c for c in range(60) for _ in range(80)]
    program = {c: rng.randrange(2) for c in range(60)}
    df = pl.DataFrame(
        {
            "clinic_id": clinic,
            "patient_id": list(range(4800)),
            "clinic_program": [program[c] for c in clinic],
            "risk_score": [rng.gauss(0, 1) for _ in range(4800)],
            "outcome": [rng.gauss(0, 1) for _ in range(4800)],
        }
    )
    report = onceover.profile(df, target="outcome", hints={"entity": "clinic_id"})
    assert _hits(report) == []


def test_first_level_of_sorted_groups_with_uneven_sizes_is_quiet():
    # #501: region 0 of 40 sorted regions holding 60-400 rows each.
    rng = random.Random(11)
    region = [r for r in range(40) for _ in range(rng.randrange(60, 400))]
    report = onceover.profile(pl.DataFrame({"region": region}))
    assert _hits(report) == []


def test_indicator_block_is_quiet():
    # #509: a 0/1 period indicator, 1 on the last quarter of the rows.
    post = [0] * 3000 + [1] * 1000
    rng = random.Random(3)
    report = onceover.profile(
        pl.DataFrame({"post": post, "y": [rng.gauss(0, 1) for _ in range(4000)]})
    )
    assert _hits(report) == []


def test_zero_block_among_scattered_counts_fires():
    # The zero rule still holds when 0 is concentrated in a window
    # while its neighbouring values are spread over the rows.
    rng = random.Random(1)
    vals = [rng.randrange(1, 20) for _ in range(3000)]
    for i in range(200, 500):
        vals[i] = 0
    hits = _hits(onceover.profile(pl.DataFrame({"count": vals})))
    assert len(hits) == 1
    assert hits[0]["evidence"][0]["metrics"]["value"] == 0.0


def test_zero_far_below_an_integer_range_fires():
    rng = random.Random(2)
    vals = [rng.randrange(18, 90) for _ in range(3000)]
    for i in range(1000, 1100):
        vals[i] = 0
    hits = _hits(onceover.profile(pl.DataFrame({"age": vals})))
    assert len(hits) == 1
    assert hits[0]["evidence"][0]["metrics"]["value"] == 0.0


def test_negative_code_in_a_sorted_id_column_fires():
    ids = [c for c in range(60) for _ in range(80)]
    for i in range(2000, 2100):
        ids[i] = -1
    hits = _hits(onceover.profile(pl.DataFrame({"account_id": ids})))
    assert len(hits) == 1
    assert hits[0]["evidence"][0]["metrics"]["value"] == -1.0
