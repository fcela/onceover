"""Report diff mode and digest rollup exemplars (issue #27)."""

import random

import polars as pl
import pytest

import onceover


def _frame(dup_rows: int) -> pl.DataFrame:
    cities = ["Chicago", "Springfield", "Aurora"]
    states = ["IL", "IL", "IL"]
    rows = [(cities[i % 3], states[i % 3], 10.0 + i) for i in range(90)]
    rows += [rows[0]] * dup_rows
    return pl.DataFrame(rows, schema=["city", "state", "amt"], orient="row")


def test_diff_identical_reports_is_empty():
    report = onceover.profile(_frame(0))
    d = report.diff(report)
    assert d["added"] == [] and d["removed"] == [] and d["changed"] == []
    assert d["unchanged"] == len(report.findings)
    assert d["coverage_changes"] == {}


def test_diff_reports_added_duplicates():
    base = onceover.profile(_frame(0))
    other = onceover.profile(_frame(6))
    d = base.diff(other)
    added_cats = {e["category"] for e in d["added"]}
    assert "duplicates" in added_cats
    for e in d["added"]:
        assert other.finding(e["id"]) is not None
        assert base.finding(e["id"]) is None
    # Duplicating rows also retires the base frame's uniqueness
    # finding on `amt` (its values are no longer all distinct), so
    # `removed` is not empty here; every removed entry must resolve
    # in the base report only.
    for e in d["removed"]:
        assert base.finding(e["id"]) is not None
        assert other.finding(e["id"]) is None


def test_diff_reports_changed_claim():
    base = onceover.profile(_frame(3))
    other = onceover.profile(_frame(30))
    d = base.diff(other)
    dup_changes = [c for c in d["changed"] if c["category"] == "duplicates"]
    assert dup_changes, "growing the duplicate block should change the finding"
    entry = dup_changes[0]
    assert entry["claim"][0] != entry["claim"][1]
    # The entry carries the score pair either way; on this fixture
    # the duplicates score saturates, so the claim is what moved.
    assert len(entry["interestingness"]) == 2


def test_digest_merges_role_findings_into_their_column_facts():
    df = pl.DataFrame(
        {
            "a": [1.0, None, 3.0, None, 5.0] * 20,
            "b": [None, 2.0, None, 4.0, 5.0] * 20,
        }
    )
    report = onceover.profile(df)
    # Both columns draw categorical-role findings over the same
    # column sets as their missingness findings. The briefing
    # merges findings that share a column set into one fact with
    # one line and one id (issue #317 phase 2); the old
    # "[exemplars: ...]" rollup suffix is gone.
    roles = report.select(category="column_roles", type="categorical_role")
    assert len(roles) >= 2
    digest = report.to_digest(8000)
    assert "[exemplars:" not in digest
    lines = digest.splitlines()
    for column in ("a", "b"):
        members = [
            f for f in report.data["findings"]
            if (f.get("subject") or {}).get("columns") == [column]
        ]
        assert len(members) >= 2
        carriers = [
            ln for ln in lines
            if any(ln.endswith(f"[{m['id']}]") for m in members)
        ]
        assert len(carriers) == 1, digest


def _card_v1() -> pl.DataFrame:
    return pl.DataFrame(
        {
            "city": ["Chicago", "Springfield", "Aurora", "Chicago"] * 10,
            "amt": [10.0, 20.0, None, 40.0] * 10,
            "code": list(range(40)),
            "gone": [1.5] * 40,
        }
    )


def _card_v2() -> pl.DataFrame:
    return pl.DataFrame(
        {
            "city": ["Chicago", "Springfield", "Aurora", "Chicago"] * 10,
            "amt": [10.0, 20.0, None, None] * 10,
            "code": [str(i) for i in range(40)],
            "fresh": [True] * 40,
        }
    )


def test_diff_columns_added_removed_retyped_changed():
    base = onceover.profile(_card_v1())
    other = onceover.profile(_card_v2())
    cols = base.diff(other)["columns"]
    assert [e["name"] for e in cols["added"]] == ["fresh"]
    assert cols["added"][0]["dtype"] == other.columns["fresh"]["dtype"]
    assert cols["added"][0]["card_role"] == other.columns["fresh"]["card_role"]
    assert [e["name"] for e in cols["removed"]] == ["gone"]
    assert cols["removed"][0]["dtype"] == base.columns["gone"]["dtype"]
    # `code` was recast from integer to string: a retype, stated
    # distinctly from a removal plus an addition.
    assert [e["name"] for e in cols["retyped"]] == ["code"]
    assert cols["retyped"][0]["dtype"] == [
        base.columns["code"]["dtype"],
        other.columns["code"]["dtype"],
    ]
    assert base.columns["code"]["dtype"] != other.columns["code"]["dtype"]
    changed = {e["name"]: e["changes"] for e in cols["changed"]}
    assert set(changed) == {"amt"}
    amt = changed["amt"]
    # Nulls doubled (10 -> 20 of 40 rows); the mean and the maximum
    # moved with the lost 40.0 values; the minimum did not move.
    assert amt["null_count"]["before"] == 10
    assert amt["null_count"]["after"] == 20
    assert amt["null_count"]["delta"] == 10
    assert amt["null_count"]["relative"] == 1.0
    assert amt["null_fraction"]["before"] == 0.25
    assert amt["null_fraction"]["after"] == 0.5
    assert amt["distinct"]["before"] == 3
    assert amt["distinct"]["after"] == 2
    assert amt["mean"]["before"] == base.columns["amt"]["numeric_stats"]["mean"]
    assert amt["mean"]["after"] == other.columns["amt"]["numeric_stats"]["mean"]
    assert amt["mean"]["delta"] == amt["mean"]["after"] - amt["mean"]["before"]
    assert amt["max"]["before"] == 40.0
    assert amt["max"]["after"] == 20.0
    assert "min" not in amt
    assert "n" not in amt  # both versions carry 40 rows
    # `city` is the one shared column whose card did not move.
    assert cols["unchanged"] == 1


def test_diff_columns_identical_data_is_empty():
    frame = _card_v1()
    cols = onceover.profile(frame).diff(onceover.profile(frame))["columns"]
    assert cols["added"] == [] and cols["removed"] == []
    assert cols["retyped"] == [] and cols["changed"] == []
    assert cols["unchanged"] == frame.width


def test_diff_columns_do_not_depend_on_budget():
    # The compared card quantities are computed by the column pass
    # on the full table, before budget gating: a quick profile and
    # a standard profile of the same data diff empty.
    frame = _card_v1()
    quick = onceover.profile(frame, budget="quick")
    standard = onceover.profile(frame, budget="standard")
    cols = quick.diff(standard)["columns"]
    assert cols["added"] == [] and cols["removed"] == []
    assert cols["retyped"] == [] and cols["changed"] == []
    assert cols["unchanged"] == frame.width


def _two_populations():
    # Issue #502: a source and a target population, x shifted by 1.2 SD.
    rng = random.Random(11)
    src = pl.DataFrame(
        {"x": [round(rng.gauss(0, 1), 3) for _ in range(3000)], "pop": ["source"] * 3000}
    )
    tgt = pl.DataFrame(
        {"x": [round(rng.gauss(1.2, 1), 3) for _ in range(2000)], "pop": ["target"] * 2000}
    )
    return src, tgt


def test_combined_profile_digest_states_the_population_shift():
    # The duplicate rows over (x, pop) are a statement about rows, not a
    # relation between x and pop: they must not hide the contrast in the
    # digest of a two-column frame.
    src, tgt = _two_populations()
    report = onceover.profile(pl.concat([src, tgt]), hints={"contrast": ("pop", "target")})
    digest = report.to_digest(8000)
    assert "duplicate row" in digest
    assert "pooled standard deviations" in digest


def test_diff_mean_crossing_zero_has_no_relative_change():
    src, tgt = _two_populations()
    mean = onceover.profile(src.drop("pop")).diff(onceover.profile(tgt.drop("pop")))
    (entry,) = mean["columns"]["changed"]
    shift = entry["changes"]["mean"]
    assert "relative" not in shift
    assert 1.1 < shift["standardized"] < 1.35
    # A count keeps its relative change.
    assert entry["changes"]["n"]["relative"] == pytest.approx(-1 / 3)


def test_diff_relative_change_on_a_ratio_scale():
    a = onceover.profile(pl.DataFrame({"amt": [10.0, 20.0, 30.0, 40.0] * 25}))
    b = onceover.profile(pl.DataFrame({"amt": [20.0, 40.0, 60.0, 80.0] * 25}))
    (entry,) = a.diff(b)["columns"]["changed"]
    assert entry["changes"]["mean"]["relative"] == pytest.approx(1.0)


def test_diff_rejects_a_dataframe_with_a_type_error():
    src, tgt = _two_populations()
    with pytest.raises(TypeError, match="profile reports"):
        onceover.profile(src).diff(tgt)


def test_support_saturation_statement_does_not_hide_a_relation():
    # Issue #500's data: two low-cardinality columns realising all 10
    # combinations. The repeats are stated as a support-saturation
    # statement over both columns, which is about rows, not about how
    # the columns relate, and must not hide the association.
    np = pytest.importorskip("numpy")
    rng = np.random.default_rng(7)
    n = 4000
    program = rng.integers(0, 2, n)
    latent = np.where(
        program == 0,
        rng.normal(0, 1, n),
        np.where(rng.random(n) < 0.5, rng.normal(1.2, 0.8, n), rng.normal(-1.2, 0.8, n)),
    )
    score = np.digitize(latent, [-1.2, -0.4, 0.4, 1.2]) + 1
    df = pl.DataFrame({"program": program, "satisfaction": score})
    digest = onceover.profile(df, target="satisfaction").to_digest(8000)
    assert "possible combinations" in digest
    assert "program and satisfaction" in digest
