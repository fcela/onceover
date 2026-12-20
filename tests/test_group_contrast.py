"""Group contrast: a declared subset of the rows against the rest.

The pass is hint-gated: `hints={"contrast": {"column": ..., "value":
...}}` names the group (a boolean column needs no value), and each
other column is compared between the group and the rest — means
with Cohen's d for numeric columns, level shares for categorical
columns, the true share for boolean columns. A difference is
reported only when it clears the stated bars (docs in
crates/onceover-mines/src/contrast.rs): |d| >= 0.5 or a share
difference >= 0.10, each at least 3 times its standard error, with
at least 10 rows and 10 known values on each side.
"""

import json
import random

import polars as pl

import onceover


def _planted() -> pl.DataFrame:
    """2,000 rows; the 36 'north' rows average double the tokens of
    the rest and are 'pro' on plan 60% of the time against 20%."""
    region, tokens, plan = [], [], []
    for i in range(2000):
        if i < 36:
            region.append("north")
            tokens.append(400.0 + (i % 7))
            plan.append("pro" if i % 5 < 3 else "free")
        else:
            region.append(["south", "east", "west"][i % 3])
            tokens.append(200.0 + (i % 7))
            plan.append("pro" if i % 5 == 0 else "free")
    return pl.DataFrame({"region": region, "tokens": tokens, "plan": plan})


def _contrast(report) -> list[dict]:
    return [f for f in report.findings if f["type"] == "group_contrast"]


def test_planted_difference_fires_with_direction_and_size():
    report = onceover.profile(
        _planted(), hints={"contrast": {"column": "region", "value": "north"}}
    )
    hits = _contrast(report)
    assert len(hits) == 2, [f["claim"] for f in report.findings]
    for f in hits:
        assert f["category"] == "associations"
        assert f["facets"]["conditionality"] == "segment_conditioned"
        assert f["evidence"][0]["method"]["detector"] == "group_contrast"
    by_column = {f["evidence"][0]["metrics"]["column"]: f for f in hits}
    m = by_column["tokens"]["evidence"][0]["metrics"]
    assert m["group_rows"] == 36 and m["rest_rows"] == 1964
    assert abs(m["group_mean"] - 403.0) < 1.0
    assert abs(m["rest_mean"] - 203.0) < 1.0
    assert m["difference"] > 199.0
    assert m["effect_size"] > 50.0
    assert "tokens averages" in by_column["tokens"]["claim"]
    m = by_column["plan"]["evidence"][0]["metrics"]
    assert m["level"] == "pro"
    assert abs(m["group_share"] - 0.61) < 0.02
    assert abs(m["rest_share"] - 0.20) < 0.02
    assert "plan is 'pro'" in by_column["plan"]["claim"]
    entry = report.coverage["group_contrast"]
    assert entry["status"] == "ran_exact", entry
    assert "36 rows against 1964 rest rows" in entry["detail"]


def test_boolean_column_defines_the_group_without_a_value():
    flag = [i % 10 == 0 for i in range(500)]
    score = [(10.0 if f else 5.0) + (i % 3) * 0.01 for i, f in enumerate(flag)]
    df = pl.DataFrame({"flag": flag, "score": score})
    report = onceover.profile(df, hints={"contrast": {"column": "flag"}})
    hits = _contrast(report)
    assert len(hits) == 1
    m = hits[0]["evidence"][0]["metrics"]
    assert m["column"] == "score"
    assert m["group_rows"] == 50 and m["rest_rows"] == 450
    assert m["group_value"] is None


def test_random_split_reports_nothing():
    # Membership from a fixed hash-like pattern, columns cycling
    # independently of it: every apparent difference is sampling
    # noise and must stay under the bars.
    n = 2000
    member = [((i * 2654435761) % 100) < 30 for i in range(n)]
    df = pl.DataFrame(
        {
            "member": member,
            "amount": [float((i * 37) % 101) for i in range(n)],
            "kind": [["a", "b", "c"][(i * 11) % 3] for i in range(n)],
            "flag": [(i * 13) % 2 == 0 for i in range(n)],
        }
    )
    report = onceover.profile(df, hints={"contrast": {"column": "member"}})
    assert _contrast(report) == []
    entry = report.coverage["group_contrast"]
    assert entry["status"] == "ran_exact", entry
    assert "0 contrasts cleared" in entry["detail"]


def test_unusable_declarations_are_coverage_not_errors():
    df = _planted()
    report = onceover.profile(df, hints={"contrast": {"column": "nope", "value": "x"}})
    entry = report.coverage["group_contrast"]
    assert entry["status"] == "skipped"
    assert "not a column" in entry["detail"]

    report = onceover.profile(
        df, hints={"contrast": {"column": "region", "value": "arctic"}}
    )
    entry = report.coverage["group_contrast"]
    assert entry["status"] == "skipped"
    assert "names no rows" in entry["detail"]

    whole = pl.DataFrame({"cohort": ["all"] * 200, "x": [float(i % 9) for i in range(200)]})
    report = onceover.profile(whole, hints={"contrast": {"column": "cohort", "value": "all"}})
    entry = report.coverage["group_contrast"]
    assert entry["status"] == "skipped"
    assert "no rest to contrast against" in entry["detail"]

    report = onceover.profile(df, hints={"contrast": {"column": "region"}})
    entry = report.coverage["group_contrast"]
    assert entry["status"] == "skipped"
    assert "needs a value" in entry["detail"]


def test_no_declaration_no_contrast_and_no_other_change():
    df = _planted()
    plain = onceover.profile(df)
    assert _contrast(plain) == []
    entry = plain.coverage["group_contrast"]
    assert entry["status"] == "skipped"
    assert "no group contrast declared" in entry["detail"]

    hinted = onceover.profile(
        df, hints={"contrast": {"column": "region", "value": "north"}}
    )
    plain_ids = [f["id"] for f in plain.findings]
    other_ids = [f["id"] for f in hinted.findings if f["type"] != "group_contrast"]
    assert other_ids == plain_ids


def test_two_level_headline_names_the_overrepresented_level():
    # A two-level column's levels move by exactly opposite amounts;
    # the headline must name the level the group over-represents,
    # not whichever the float subtraction happens to make larger.
    region = ["north"] * 40 + ["south"] * 2000
    plan = (["pro"] * 24 + ["free"] * 16) + (["pro"] * 400 + ["free"] * 1600)
    df = pl.DataFrame({"region": region, "plan": plan})
    report = onceover.profile(
        df, hints={"contrast": {"column": "region", "value": "north"}}
    )
    hits = _contrast(report)
    assert len(hits) == 1
    m = hits[0]["evidence"][0]["metrics"]
    assert m["level"] == "pro"
    assert abs(m["group_share"] - 0.6) < 1e-9
    assert abs(m["rest_share"] - 0.2) < 1e-9


def test_group_column_itself_is_never_contrasted():
    report = onceover.profile(
        _planted(), hints={"contrast": {"column": "region", "value": "north"}}
    )
    for f in _contrast(report):
        assert f["evidence"][0]["metrics"]["column"] != "region"


def _arms_by_region(effect_region: int | None, seed: int = 11) -> pl.DataFrame:
    """40 regions of 150 to 300 rows, half treated at random. The
    outcome is 50 plus noise (sd 10); treatment adds 8 in
    `effect_region` only, so the pooled effect is about 0.2."""
    rng = random.Random(seed)
    region, treated, outcome = [], [], []
    for reg in range(40):
        for _ in range(rng.randint(150, 300)):
            t = rng.randint(0, 1)
            lift = 8.0 if reg == effect_region and t else 0.0
            region.append(reg)
            treated.append(t)
            outcome.append(round(50.0 + lift + rng.gauss(0.0, 10.0), 2))
    return pl.DataFrame({"region": region, "treated": treated, "outcome": outcome})


def _interactions(report) -> list[dict]:
    return [
        f
        for f in _contrast(report)
        if f["evidence"][0]["metrics"]["kind"] == "interaction"
    ]


def test_contrast_concentrated_in_one_level_is_reported():
    # Issue #501: the pooled treated-vs-rest difference is near zero
    # and clears no bar, but the whole effect sits in one region.
    report = onceover.profile(
        _arms_by_region(17),
        target="outcome",
        hints={"contrast": {"column": "treated", "value": 1}},
    )
    hits = _interactions(report)
    assert len(hits) == 1, [f["claim"] for f in report.findings]
    m = hits[0]["evidence"][0]["metrics"]
    assert m["grouping_column"] == "region"
    assert m["level"] == "17"
    assert m["column"] == "outcome"
    assert m["level_difference"] > 3.0
    assert abs(m["other_difference"]) < 1.0
    assert abs(m["z"]) >= m["bar"]
    assert m["levels_tested"] == 40
    assert "varies by region" in report.to_digest(8000)


def test_uniform_contrast_reports_no_interaction():
    for seed in range(5):
        report = onceover.profile(
            _arms_by_region(None, seed),
            target="outcome",
            hints={"contrast": {"column": "treated", "value": 1}},
        )
        assert _interactions(report) == [], [f["claim"] for f in report.findings]


def _polarized(seed: int = 7, n: int = 4000) -> pl.DataFrame:
    # Issue #500: a 1-5 satisfaction score whose two extremes double
    # under the program while the mean and median stay put.
    import random

    rng = random.Random(seed)
    program, score = [], []
    for _ in range(n):
        p = rng.randrange(2)
        if p == 0:
            z = rng.gauss(0, 1)
        else:
            z = rng.gauss(1.2 if rng.random() < 0.5 else -1.2, 0.8)
        program.append(p)
        score.append(1 + sum(z > c for c in (-1.2, -0.4, 0.4, 1.2)))
    return pl.DataFrame({"program": program, "satisfaction": score})


def _contrasts(report) -> list:
    return [f for f in report.findings if f.get("type") == "group_contrast"]


def test_polarization_with_an_unchanged_centre_is_stated():
    report = onceover.profile(
        _polarized(), target="satisfaction", hints={"contrast": ("program", 1)}
    )
    (hit,) = _contrasts(report)
    m = hit["evidence"][0]["metrics"]
    assert abs(m["effect_size"]) < 0.2
    assert m["spread_cleared"] and m["spread_ratio"] > 1.25
    moved = {lvl["level"]: lvl["difference"] for lvl in m["levels"]}
    assert moved[1.0] > 0.10 and moved[5.0] > 0.10
    assert "shape, not centre" in hit["claim"]


def test_narrower_group_is_stated_as_less_spread():
    import random

    rng = random.Random(11)
    rows = [(1, rng.gauss(50, 4)) for _ in range(1500)]
    rows += [(0, rng.gauss(50, 10)) for _ in range(1500)]
    df = pl.DataFrame(rows, schema=["treated", "y"], orient="row")
    (hit,) = _contrasts(onceover.profile(df, hints={"contrast": ("treated", 1)}))
    m = hit["evidence"][0]["metrics"]
    assert m["spread_ratio"] < 0.8
    assert "less spread in the group" in hit["claim"]


def test_same_distribution_on_both_sides_stays_quiet():
    import random

    rng = random.Random(13)
    rows = [(rng.randrange(2), rng.choice([1, 2, 3, 3, 4, 5])) for _ in range(4000)]
    df = pl.DataFrame(rows, schema=["arm", "score"], orient="row")
    assert _contrasts(onceover.profile(df, hints={"contrast": ("arm", 1)})) == []


def _issue_strength(seed: int) -> pl.DataFrame:
    """The reproduction in #501: 40 regions of 60 to 400 rows, half
    treated at random, +6 in region 17 only."""
    rng = random.Random(seed)
    region, treated, outcome = [], [], []
    for reg in range(40):
        for _ in range(rng.randint(60, 400)):
            t = rng.randint(0, 1)
            region.append(reg)
            treated.append(t)
            outcome.append(round(50.0 + (6.0 if reg == 17 and t else 0.0) + rng.gauss(0.0, 10.0), 2))
    return pl.DataFrame({"region": region, "treated": treated, "outcome": outcome})


def test_contrast_at_the_issues_strength_is_reported():
    report = onceover.profile(
        _issue_strength(0), target="outcome", hints={"contrast": ["treated", 1]}
    )
    (hit,) = _interactions(report)
    m = hit["evidence"][0]["metrics"]
    assert m["grouping_column"] == "region" and m["level"] == "17"


def test_levels_closer_than_six_decimals_stay_distinct():
    # Five levels 1e-7 apart: a six-decimal rendering would merge them
    # into one or two levels and report the rounded label.
    rng = random.Random(3)
    rows = []
    for k in range(5):
        for _ in range(300):
            t = rng.randint(0, 1)
            lift = 8.0 if k == 3 and t else 0.0
            rows.append((k * 1e-7, t, 50.0 + lift + rng.gauss(0.0, 10.0)))
    df = pl.DataFrame(rows, schema=["dose", "treated", "outcome"], orient="row")
    report = onceover.profile(df, target="outcome", hints={"contrast": ["treated", 1]})
    hits = _interactions(report)
    levels = {h["evidence"][0]["metrics"]["level"] for h in hits}
    assert "0.0000003" in levels, levels
    top = max(hits, key=lambda h: abs(h["evidence"][0]["metrics"]["z"]))
    m = top["evidence"][0]["metrics"]
    assert m["level"] == "0.0000003" and m["levels_tested"] == 5
    assert "the other 4 levels" in top["claim"]


def test_a_wide_frame_bounds_the_scan_and_says_so():
    # 300 continuous columns and 30 grouping columns: 9,000
    # measure-by-grouping pairs without a target. The scan keeps to its
    # bound and the coverage entry says how many pairs were left out.
    rng = random.Random(9)
    n = 400
    data = {"treated": [rng.randint(0, 1) for _ in range(n)]}
    for j in range(30):
        data[f"g{j:02d}"] = [rng.randint(0, 4) for _ in range(n)]
    for j in range(300):
        data[f"m{j:03d}"] = [rng.gauss(0.0, 1.0) for _ in range(n)]
    report = onceover.profile(pl.DataFrame(data), hints={"contrast": ["treated", 1]})
    cov = json.dumps(json.loads(report.to_json())["coverage"])
    assert "256 of 9000 measure-by-grouping pairs scanned" in cov
