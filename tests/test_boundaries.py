"""Boundary mass (issue #119): values piled at the edge of a
numeric column's observed support, and unusual interior mass
points in zero-inflated columns. The finding states the pile-up
as observed — count, share, local baseline, the shape of the
rest of the column — and names top-coding only as one possible
cause in the interpretation. Controls: legitimate bounded
scores reaching their bounds, count columns, constant columns,
and ordinary zero inflation must stay quiet.
"""

import math
import random

import polars as pl

import onceover


def _hits(report, column=None) -> list:
    return [
        f
        for f in report.findings
        if f.get("type") == "boundary_mass"
        and (column is None or column in f["subject"]["columns"])
    ]


def _payload(finding) -> dict:
    return finding["evidence"][0]["metrics"]


def test_top_coded_income_fires_with_exact_count_and_baseline():
    # Adult-shaped: 0 on ~92% of rows, a thin spread of nonzero
    # amounts, exactly 244 values piled at the 99,999 maximum.
    rng = random.Random(20261104)
    vals = [0.0] * 4480
    amounts = [float(rng.randrange(1, 45000)) for _ in range(340)]
    vals.extend(amounts)
    vals.extend([99999.0] * 244)
    rng.shuffle(vals)
    report = onceover.profile(pl.DataFrame({"capital_gain": vals}))
    hits = _hits(report, "capital_gain")
    assert len(hits) == 1
    claim = hits[0]["claim"]
    assert "piles 244 values" in claim
    assert "at its maximum, 99999" in claim
    payload = _payload(hits[0])
    assert payload["count"] == 244
    assert payload["value"] == 99999.0
    assert payload["boundary"] == "maximum"
    assert payload["n"] == len(vals)
    assert payload["population_rows"] == len(vals)
    assert payload["zero_count"] == 4480
    # The implicated scope is retrievable: the example rows hold
    # the piled value.
    rows = payload["example_rows"]
    assert rows and all(vals[r] == 99999.0 for r in rows)
    assert vals[payload["first_row"]] == 99999.0
    assert vals[payload["last_row"]] == 99999.0
    # Scope: full scan, missingness stated.
    scope = hits[0]["evidence"][0]["scope"]
    assert scope["sampling"] == "full"
    assert scope["rows_evaluated"] == len(vals)
    # Language discipline: the claim states the observation;
    # top-coding appears only in the interpretation, as one
    # possible cause.
    assert "top-cod" not in claim
    assert "top-coding" in hits[0]["interpretation"]
    assert "genuine upper bound" in hits[0]["interpretation"]


def test_isolated_minimum_pile_fires_without_impossibility_claim():
    # Metro-shaped: a continuous measure whose minimum sits far
    # below the bulk, with a handful of rows piled on it.
    rng = random.Random(11)
    vals = [243.0 + 70.0 * rng.random() for _ in range(5000)]
    vals.extend([rng.choice([270.5, 280.25, 291.75]) for _ in range(200)])
    vals.extend([0.0] * 10)
    rng.shuffle(vals)
    report = onceover.profile(pl.DataFrame({"temp": vals}))
    hits = _hits(report, "temp")
    assert len(hits) == 1
    payload = _payload(hits[0])
    assert payload["boundary"] == "minimum"
    assert payload["value"] == 0.0
    assert payload["count"] == 10
    assert payload["bulk_min"] > 240.0
    # No physical-impossibility language anywhere: without a
    # declared domain constraint the pile is reported as boundary
    # mass at the observed minimum, with distribution evidence.
    assert "impossible" not in hits[0]["claim"]
    assert "impossible" not in hits[0]["interpretation"]


def test_interior_mass_points_fire_under_zero_inflation():
    # capital_loss-shaped: 0 on ~95% of rows; the nonzero amounts
    # are thin except for repeated exact amounts.
    rng = random.Random(5)
    vals = [0.0] * 4760
    vals.extend(float(1700 + rng.randrange(0, 2600)) for _ in range(90))
    vals.extend([1902.0] * 60)
    vals.extend([1977.0] * 50)
    rng.shuffle(vals)
    report = onceover.profile(pl.DataFrame({"capital_loss": vals}))
    hits = _hits(report, "capital_loss")
    by_value = {p["value"]: p for p in (_payload(f) for f in hits)}
    assert by_value[1902.0]["count"] == 60
    assert by_value[1902.0]["boundary"] == "interior"
    assert by_value[1977.0]["count"] == 50


def test_bounded_scores_with_genuine_mass_at_bounds_stay_quiet():
    # Graded exam scores 0-100, clipped at the bounds: mass at
    # 100 is the scale working as designed, and neighbouring
    # scores carry comparable counts, so the local baseline is
    # not dominated. Several (mean, sd) shapes, including an easy
    # exam (85, 8) whose mass crowds the top of the scale.
    for mu, sd in ((72, 14), (85, 8), (60, 10)):
        rng = random.Random(21)
        vals = [
            float(min(100, max(0, round(rng.gauss(mu, sd)))))
            for _ in range(6000)
        ]
        report = onceover.profile(pl.DataFrame({"exam_score": vals}))
        assert _hits(report) == [], (mu, sd)


def test_percentages_saturating_at_bounds_stay_quiet():
    # Task completion percentages with genuine atoms at 0 and
    # 100 (not started / finished) on a rounded grid.
    rng = random.Random(31)
    vals = [0.0] * 900 + [100.0] * 1100
    vals.extend(round(rng.uniform(1, 99), 2) for _ in range(4000))
    report = onceover.profile(pl.DataFrame({"pct_complete": vals}))
    assert _hits(report) == []


def test_declining_count_distribution_stays_quiet():
    # Bank-shaped (evaluation audit): a zero-inflated count
    # column whose nonzero counts decline monotonically — every
    # low value beats the median of its thinner upper neighbours,
    # so a one-sided comparison fires all along the decline. An
    # interior mass point must dominate the local mass on each
    # side separately; a decline has no such point.
    counts = [2772, 2106, 1142, 714, 452, 301, 205, 129, 92, 67, 65]
    vals = [0.0] * 8000
    for k, c in enumerate(counts, start=1):
        vals.extend([float(k)] * c)
    # Thin tail out to 41 distinct nonzero values.
    vals.extend(float(k) for k in range(12, 42) for _ in range(3))
    report = onceover.profile(pl.DataFrame({"contacts_before": vals}))
    assert _hits(report) == []


def test_count_columns_stay_quiet():
    rng = random.Random(41)
    small = [float(rng.randrange(0, 7)) for _ in range(4000)]
    report = onceover.profile(pl.DataFrame({"children": small}))
    assert _hits(report) == []
    wide = [float(max(0, round(rng.gauss(300, 40)))) for _ in range(4000)]
    report = onceover.profile(pl.DataFrame({"hourly_count": wide}))
    assert _hits(report) == []


def test_constant_column_stays_quiet():
    report = onceover.profile(pl.DataFrame({"flag_level": [7.0] * 2000}))
    assert _hits(report) == []


def test_ordinary_zero_inflation_stays_quiet():
    # 60% zeros with continuous positives approaching zero: no
    # pile at either boundary, no interior mass point.
    rng = random.Random(51)
    vals = [0.0] * 3000
    vals.extend(0.05 + 240.0 * rng.random() ** 2 for _ in range(2000))
    report = onceover.profile(pl.DataFrame({"rain_mm": vals}))
    assert _hits(report) == []


def test_rounded_zero_inflation_edge_pile_stays_quiet():
    # Regression (evaluation control, seed 5002): zero-inflated
    # rain rounded to 2dp piles 14 rows on the smallest positive
    # grid value, 0.05 — a rounding artifact at the edge of the
    # nonzero support, 4.7x its local baseline. Interior mass
    # points carry a higher count floor than boundary piles, so
    # this stays quiet; the measured genuine mass points in the
    # evaluation clear the floor several times over.
    rng = random.Random(5002)
    vals = [0.0] * 3000
    vals.extend(round(0.05 + 240.0 * rng.random() ** 2, 2) for _ in range(2000))
    report = onceover.profile(pl.DataFrame({"rain_mm": vals}))
    assert _hits(report) == []


def test_small_frames_and_floors_stay_quiet():
    # Below the evaluated-rows floor nothing fires, however
    # extreme the pile.
    vals = [1.0 + (i % 50) * 0.31 for i in range(60)] + [999.0] * 30
    report = onceover.profile(pl.DataFrame({"x": vals}))
    assert _hits(report) == []


def test_detector_is_registered_and_ran():
    registry = {d["id"]: d for d in onceover.available_detectors()}
    assert "boundary_mass" in registry
    assert registry["boundary_mass"]["categories"] == ["formats"]
    rng = random.Random(61)
    vals = [rng.gauss(50, 10) for _ in range(1500)]
    report = onceover.profile(pl.DataFrame({"x": vals}))
    assert report.coverage["boundary_mass"]["status"] == "ran_exact"
    assert "numeric columns scanned for boundary mass" in (
        report.coverage["boundary_mass"]["detail"]
    )


def test_planted_caps_are_recalled_across_positions_shares_and_seeds():
    # A continuous sensor hard-capped at a known value: the cap
    # collects the whole upper tail. Recall over cap positions
    # (tail shares) and seeds.
    cases = 0
    found = 0
    for tail_share in (0.10, 0.025, 0.005):
        for seed in range(5):
            rng = random.Random(1000 + seed)
            n = 20000
            raw = [rng.gauss(100.0, 15.0) for _ in range(n)]
            cap = sorted(raw)[int(n * (1 - tail_share))]
            vals = [min(v, cap) for v in raw]
            report = onceover.profile(pl.DataFrame({"sensor": vals}))
            hits = _hits(report, "sensor")
            cases += 1
            if hits and abs(_payload(hits[0])["value"] - cap) < 1e-9:
                assert _payload(hits[0])["count"] == sum(
                    1 for v in raw if v >= cap
                )
                found += 1
    assert found == cases, f"recall {found}/{cases}"


def _bunching(column) -> list:
    return [
        f
        for f in column
        if f.get("type") == "boundary_mass"
        and f["evidence"][0]["metrics"].get("boundary") == "bunching"
    ]


def _incomes(shift_share: float, seed: int = 7, n: int = 20000) -> list[int]:
    # Issue #507: lognormal incomes around 45,000; a notch at 50,000
    # moves a share of the people in 50,000-58,000 to just below it.
    rng = random.Random(seed)
    out = []
    for _ in range(n):
        v = rng.lognormvariate(math.log(45000), 0.5)
        if 50000 <= v <= 58000 and rng.random() < shift_share:
            v = rng.uniform(48500, 49950)
        out.append(round(v))
    return out


def test_bunching_below_a_notch_is_stated():
    report = onceover.profile(pl.DataFrame({"reported_income": _incomes(0.6)}))
    (hit,) = _bunching(report.findings)
    m = _payload(hit)
    assert m["threshold"] == 50000
    # About 1,340 people moved: the excess and missing masses land near it.
    assert 900 < m["excess"] < 1800 and 900 < m["missing"] < 2000
    assert "bunches just below 50000" in hit["claim"]


def test_smooth_and_heaped_densities_have_no_bunching():
    rng = random.Random(3)
    columns = {
        "lognormal": [rng.lognormvariate(10.7, 0.5) for _ in range(20000)],
        "rounded_income": [round(rng.lognormvariate(10.7, 0.5) / 1000) * 1000 for _ in range(20000)],
        "mixture": [rng.gauss(30, 5) if rng.random() < 0.5 else rng.gauss(60, 8) for _ in range(20000)],
        "no_shift": _incomes(0.0),
    }
    for name, vals in columns.items():
        report = onceover.profile(pl.DataFrame({name: vals}))
        assert _bunching(report.findings) == [], name


def _capped_discount(seed: int = 42, n: int = 6000) -> list[float]:
    # Issue #487: a beta(2, 5) share clipped at 0.5, with extra mass
    # moved to the cap, rounded to 3 decimals: 26.4% of rows at 0.5.
    rng = random.Random(seed)
    vals = []
    for _ in range(n):
        v = min(rng.betavariate(2, 5), 0.5)
        if rng.random() < 0.18:
            v = 0.5
        vals.append(round(v, 3))
    return vals


def test_cap_pile_above_a_quarter_of_rows_fires():
    vals = _capped_discount()
    share = sum(1 for v in vals if v == 0.5) / len(vals)
    assert share > 0.25
    report = onceover.profile(pl.DataFrame({"discount_pct": vals}), detectors=["boundary_mass"])
    hits = _hits(report, "discount_pct")
    assert len(hits) == 1
    payload = _payload(hits[0])
    assert payload["boundary"] == "maximum"
    assert payload["value"] == 0.5
    assert payload["count"] == sum(1 for v in vals if v == 0.5)
    assert "at its maximum, 0.5" in hits[0]["claim"]


def test_cap_pile_holding_a_third_of_rows_fires():
    rng = random.Random(7)
    raw = [rng.gauss(100.0, 15.0) for _ in range(5000)]
    cap = sorted(raw)[int(5000 * 0.65)]
    vals = [round(min(v, cap), 2) for v in raw]
    report = onceover.profile(pl.DataFrame({"sensor": vals}))
    hits = _hits(report, "sensor")
    assert len(hits) == 1
    assert _payload(hits[0])["share"] > 0.33


def test_modal_maximum_of_a_smooth_count_stays_quiet():
    # A large share at the maximum that its neighbours share too is
    # the shape of the distribution, not a pile.
    rng = random.Random(9)
    vals = [min(int(rng.expovariate(1 / 40.0)), 25) for _ in range(4000)]
    vals = [25 - v for v in vals]  # mass rises toward the maximum
    report = onceover.profile(pl.DataFrame({"score": vals}))
    assert _hits(report, "score") == []


def test_large_zero_floor_in_a_zero_inflated_amount_stays_quiet():
    # 60% zeros next to small positive amounts: ordinary zero
    # inflation, now with no share ceiling to fall back on.
    rng = random.Random(13)
    vals = [0.0 if rng.random() < 0.6 else round(rng.expovariate(1 / 30.0), 2) for _ in range(5000)]
    report = onceover.profile(pl.DataFrame({"spend": vals}))
    assert _hits(report, "spend") == []


def test_first_value_of_a_declining_count_stays_quiet():
    # The bank-marketing campaign-contacts shape: 39% of rows at 1,
    # then 28%, 12%, ... down a long thin tail. The pile at the
    # minimum beats the median of its thin far neighbours but not the
    # count its own trend extrapolates to.
    rng = random.Random(17)
    vals = []
    for _ in range(20000):
        k = 1
        while rng.random() < 0.45 and k < 60:
            k += 1
        vals.append(k)
    # A long thin tail so the column has 20+ distinct values.
    vals += list(range(20, 64))
    assert sum(1 for v in vals if v == 1) / len(vals) > 0.25
    report = onceover.profile(pl.DataFrame({"contacts": vals}))
    assert _hits(report, "contacts") == []


def test_code_far_below_a_heavy_lower_edge_fires():
    # The gate's planted sentinel on cloud cover: -999 on 4% of rows,
    # below a 0..100 column whose lowest values are its most common.
    # The pile is set apart from them, so their trend does not apply.
    rng = random.Random(23)
    vals = []
    for _ in range(5000):
        u = rng.random()
        vals.append(0 if u < 0.3 else 1 if u < 0.45 else rng.randrange(2, 101))
    for i in rng.sample(range(5000), 200):
        vals[i] = -999
    hits = _hits(onceover.profile(pl.DataFrame({"clouds_all": vals})), "clouds_all")
    assert any(_payload(h)["value"] == -999 for h in hits)


def test_top_code_above_sparse_neighbours_fires():
    # Adult census hours_per_week: 99 on 137 rows, 98 on 14, 97 on 3.
    # The ratio of two small neighbour counts is noise, not a trend.
    rng = random.Random(29)
    vals = [min(max(int(rng.gauss(40, 12)), 1), 96) for _ in range(20000)]
    vals += [97] * 3 + [98] * 14 + [99] * 137
    hits = _hits(onceover.profile(pl.DataFrame({"hours_per_week": vals})), "hours_per_week")
    assert any(_payload(h)["value"] == 99 for h in hits)
