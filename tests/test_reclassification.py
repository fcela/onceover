"""A change inside every level that the pooled target does not show (#561)."""

import json

import polars as pl
import pytest

import onceover

np = pytest.importorskip("numpy", reason="the generated frames need numpy")


def _frame(seed, cuts, era_effect=0.0):
    rng = np.random.default_rng(seed)
    parts = []
    for era, cut in enumerate(cuts):
        n = 4000
        s = rng.normal(0, 1, n)
        surv = np.clip(12 - 3 * s + era * era_effect + rng.normal(0, 2, n), 0.5, None)
        parts.append(
            pl.DataFrame(
                {
                    "patient_id": range(era * n, (era + 1) * n),
                    "era": era,
                    "stage": np.where(s > cut, "advanced", "early"),
                    "severity_score": np.round(s, 3),
                    "survival_years": np.round(surv, 3),
                }
            )
        )
    return pl.concat(parts)


def _hits(rep):
    return [
        f
        for f in json.loads(rep.to_json())["findings"]
        if f["evidence"][0]["method"]["detector"] == "reclassification"
    ]


def test_stage_migration_is_stated_with_the_moving_cut():
    rep = onceover.profile(_frame(20261220, (0.8, 0.0)), target="survival_years")
    (f,) = _hits(rep)
    m = f["evidence"][0]["metrics"]
    assert m["contrast_column"] == "era" and m["grouping_column"] == "stage"
    assert abs(m["pooled_difference"]) < 0.3
    assert m["within_difference"] > 1.3
    assert m["cut"]["column"] == "severity_score"
    lo, hi = m["cut"]["cuts"]
    assert abs(lo - 0.8) < 0.05 and abs(hi) < 0.05
    digest = rep.to_digest()
    assert "barely moves between era = 0 and era = 1" in digest
    assert "holds on all but 1 of 8000 rows" in digest


def test_fixed_cut_with_or_without_a_real_change_is_not_stated():
    for effect in (0.0, 1.5):
        rep = onceover.profile(_frame(5, (0.5, 0.5), effect), target="survival_years")
        assert _hits(rep) == []


def test_fixed_cut_with_a_shifted_score_gets_no_moving_cut_reading():
    # Severity is higher in era 1 and survival is truly better at equal
    # severity, with the stage cut unchanged: the change inside the
    # stages is real, so the claim must not read it as rows crossing a
    # moving cut.
    rng = np.random.default_rng(11)
    parts = []
    for era, shift in enumerate((0.0, 0.5)):
        n = 4000
        s = rng.normal(shift, 1, n)
        surv = 12 - 3 * s + 1.5 * era + rng.normal(0, 2, n)
        parts.append(
            pl.DataFrame(
                {
                    "era": era,
                    "stage": np.where(s > 0.5, "advanced", "early"),
                    "severity_score": np.round(s, 3),
                    "survival_years": np.round(surv, 3),
                }
            )
        )
    rep = onceover.profile(pl.concat(parts), target="survival_years")
    hits = _hits(rep)
    assert len(hits) == 1
    assert "as the cut moves" not in hits[0]["claim"]
    assert "mix the change between the groups" in hits[0]["claim"]


def test_small_levels_are_named_as_not_compared():
    df = _frame(20261220, (0.8, 0.0))
    extra = df.head(12).with_columns(pl.lit("unstaged").alias("stage"))
    rep = onceover.profile(pl.concat([df, extra]), target="survival_years")
    (f,) = _hits(rep)
    assert "inside every level" not in f["claim"]
    assert "with at least 10 rows on each side" in f["claim"]
