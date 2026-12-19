"""Recording-process fingerprints (issue #59): heaping on round
units, terminal-digit preference, and Benford deviation with a
conservative eligibility rule."""

import random

import polars as pl

import onceover


def _of_type(report, type_: str) -> list:
    return [f for f in report.findings if f.get("type") == type_]


def _measured(seed: int, n: int = 4000, round_share: float = 0.0) -> list[int]:
    rng = random.Random(seed)
    vals = []
    for _ in range(n):
        v = round(rng.gauss(500, 80))
        if rng.random() < round_share:
            v = round(v / 10) * 10
        vals.append(v)
    return vals


def test_heaping_fires_on_rounded_column():
    report = onceover.profile(pl.DataFrame({"value": _measured(21, round_share=0.3)}))
    hits = _of_type(report, "heaping")
    assert len(hits) == 1
    payload = hits[0]["evidence"][0]["metrics"]
    assert payload["unit"] == 10
    assert payload["share_divisible"] > 0.25
    # One phenomenon, one finding: no separate digit finding.
    assert _of_type(report, "digit_preference") == []


def test_unrounded_column_is_quiet():
    report = onceover.profile(pl.DataFrame({"value": _measured(22)}))
    assert _of_type(report, "heaping") == []
    assert _of_type(report, "digit_preference") == []


def test_terminal_digit_preference_fires_without_heaping():
    rng = random.Random(23)
    vals = []
    for _ in range(4000):
        v = round(rng.gauss(500, 80))
        if rng.random() < 0.3:
            v = v - (v % 10) + 7
        vals.append(v)
    report = onceover.profile(pl.DataFrame({"value": vals}))
    hits = _of_type(report, "digit_preference")
    assert len(hits) == 1
    payload = hits[0]["evidence"][0]["metrics"]
    assert payload["top_digit"] == 7
    assert payload["top_digit_share"] > 0.25


def test_even_numbers_are_compared_with_even_digits():
    # Every value is even, so only even digits can end it; against
    # all ten digits this reads as a 20% preference for each.
    rng = random.Random(29)
    vals = [2 * round(rng.gauss(500, 80)) for _ in range(4000)]
    report = onceover.profile(pl.DataFrame({"value": vals}))
    assert _of_type(report, "digit_preference") == []


def test_narrow_range_counts_are_not_tested():
    # Poisson counts span 0..20: the value distribution, not the
    # recording, decides which digits are common.
    import math
    rng = random.Random(31)

    def poisson(lam):
        k, p, u = 0, math.exp(-lam), rng.random()
        s = p
        while u > s:
            k += 1
            p *= lam / k
            s += p
        return k

    vals = [poisson(5.0) for _ in range(5000)]
    report = onceover.profile(pl.DataFrame({"count": vals, "id": range(5000)}))
    assert _of_type(report, "digit_preference") == []


def test_preference_within_the_even_digits_is_found():
    rng = random.Random(37)
    vals = []
    for _ in range(4000):
        v = 2 * round(rng.gauss(500, 80))
        if rng.random() < 0.3:
            v = v - (v % 10) + 8
        vals.append(v)
    report = onceover.profile(pl.DataFrame({"value": vals}))
    hits = _of_type(report, "digit_preference")
    assert len(hits) == 1
    payload = hits[0]["evidence"][0]["metrics"]
    assert payload["top_digit"] == 8
    assert payload["grid_step"] == 2
    assert payload["degrees_of_freedom"] == 4
    assert "5 digits multiples of 2 can end in" in hits[0]["claim"]


def _benford_conforming(seed: int, n: int = 4000) -> list[float]:
    rng = random.Random(seed)
    vals = []
    for _ in range(n):
        v = 1.0
        for _ in range(4):
            v *= rng.uniform(1, 10)
        vals.append(v)
    return vals


def _uniform_first_digit(seed: int, n: int = 4000) -> list[float]:
    rng = random.Random(seed)
    return [rng.uniform(1, 10) * 10 ** rng.randrange(0, 4) for _ in range(n)]


def test_benford_conforming_column_is_quiet():
    report = onceover.profile(pl.DataFrame({"amount": _benford_conforming(24)}))
    assert _of_type(report, "benford_deviation") == []


def test_uniform_first_digit_column_fires():
    report = onceover.profile(pl.DataFrame({"amount": _uniform_first_digit(25)}))
    hits = _of_type(report, "benford_deviation")
    assert len(hits) == 1
    payload = hits[0]["evidence"][0]["metrics"]
    assert payload["mad"] > 0.012


def test_bounded_column_is_benford_ineligible():
    # Uniform first digits, but the span is two orders of
    # magnitude: eligibility, not conformity, keeps it quiet.
    rng = random.Random(26)
    vals = [rng.uniform(1, 100) for _ in range(4000)]
    report = onceover.profile(pl.DataFrame({"amount": vals}))
    assert _of_type(report, "benford_deviation") == []
    cov = report.coverage["digit_fingerprints"]["detail"]
    assert "0 Benford-eligible" in cov


def test_one_decade_bulk_with_extreme_values_is_benford_ineligible():
    # Issue #421: a bulk uniform on 100-999 with a handful of values
    # near 500,000 passes max/min >= 1000, but Benford's law cannot
    # apply to a one-decade bulk; the central 90% must span two orders
    # of magnitude.
    rng = random.Random(421)
    vals = [rng.uniform(100, 999) for _ in range(4000)] + [500_000.0 + i for i in range(10)]
    report = onceover.profile(pl.DataFrame({"amount": vals}))
    assert _of_type(report, "benford_deviation") == []
    assert "0 Benford-eligible" in report.coverage["digit_fingerprints"]["detail"]


def _poisson(rng, lam):
    import math

    k, p, u = 0, math.exp(-lam), rng.random()
    s = p
    while u > s:
        k += 1
        p *= lam / k
        s += p
    return k


def _cigarettes(seed: int = 7, n: int = 4000) -> list[int]:
    # Issue #503: self-reported cigarettes per day (true mean 14),
    # heaped at 10, 20 and 30 and rounded to 5 by a third of the rest.
    rng = random.Random(seed)
    out = []
    for _ in range(n):
        true = _poisson(rng, rng.gammavariate(3.5, 4.0))
        rep, u = true, rng.random()
        for lo, hi, heap, p in [(8, 12, 10, 0.70), (16, 24, 20, 0.75), (27, 33, 30, 0.60)]:
            if lo <= true <= hi and u < p:
                rep = heap
        if rep == true and rng.random() < 0.30:
            rep = round(true / 5) * 5
        out.append(rep)
    return out


def test_narrow_integer_heaping_on_fives_fires():
    vals = _cigarettes()
    assert max(vals) < 200
    report = onceover.profile(pl.DataFrame({"cigarettes_per_day": vals}))
    hits = _of_type(report, "heaping")
    assert len(hits) == 1
    payload = hits[0]["evidence"][0]["metrics"]
    assert payload["unit"] == 5
    assert payload["share_divisible"] > 0.5
    assert payload["share_divisible_10"] > 0.35
    assert 20 in [p["value"] for p in payload["heap_points"]]
    assert hits[0]["evidence"][0]["method"]["algorithm"] == "local_heaping_scan"
    # The heaps are not restated as two modes.
    modes = [
        f
        for f in _of_type(report, "content_anomaly")
        if f["evidence"][0]["metrics"].get("kind") == "two_modes"
    ]
    assert modes == []


def test_narrow_integer_heaping_on_tens_only_reports_tens():
    rng = random.Random(41)
    vals = []
    for _ in range(4000):
        v = _poisson(rng, 30.0)
        if rng.random() < 0.4:
            v = round(v / 10) * 10
        vals.append(v)
    hits = _of_type(onceover.profile(pl.DataFrame({"hours": vals})), "heaping")
    assert len(hits) == 1
    assert hits[0]["evidence"][0]["metrics"]["unit"] == 10


def test_smooth_narrow_counts_have_no_heaps():
    rng = random.Random(43)
    for vals in (
        [_poisson(rng, 14.0) for _ in range(4000)],
        [_poisson(rng, rng.gammavariate(3.5, 4.0)) for _ in range(4000)],
        [rng.randrange(1, 120) for _ in range(4000)],
    ):
        report = onceover.profile(pl.DataFrame({"count": vals}))
        assert _of_type(report, "heaping") == []


def test_modes_away_from_the_heaps_are_kept():
    # Cloud cover: clear and overcast skies (modes near 1 and 90) and
    # coded values heaped on fives. The heaps do not explain the mode
    # near 1, so the two-modes statement stays beside the heaping one.
    rng = random.Random(47)
    vals = []
    for _ in range(6000):
        u = rng.random()
        if u < 0.4:
            v = rng.randrange(0, 4)
        elif u < 0.8:
            v = rng.choice([90, 90, 90, 92, 88, 75])
        else:
            v = rng.randrange(4, 100)
        vals.append(v)
    report = onceover.profile(pl.DataFrame({"clouds_all": vals}))
    assert _of_type(report, "heaping")
    modes = [
        f
        for f in _of_type(report, "content_anomaly")
        if f["evidence"][0]["metrics"].get("kind") == "two_modes"
    ]
    assert len(modes) == 1
