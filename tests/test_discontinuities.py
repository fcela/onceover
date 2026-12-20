"""Cross-sectional discontinuity screen (issue #40).

Planted structures: an axis-aligned step, a diagonal step no single
column can express, and a steep but smooth transition that must not
be typed as a jump. Since issue #317 phase 3 the screen runs by
default only along an axis declared with the `ordered_axis` hint;
on these frames the tests name the detector explicitly, and the
first test also pins the default-run gate.
"""

import math
import random

import polars as pl
import pytest

import onceover


def _steps(report):
    return [
        f
        for f in report.findings
        if f["category"] == "changes" and f["type"] == "step_discontinuity"
    ]


def test_axis_step_found():
    rng = random.Random(0)
    n = 900
    x = [rng.random() for _ in range(n)]
    y = [
        (2.0 if xi > 0.6 else 0.0) + 1.5 * xi + 0.3 * rng.gauss(0, 1) for xi in x
    ]
    df = pl.DataFrame({"x": x, "y": y, "w": [rng.gauss(0, 1) for _ in range(n)]})
    default = onceover.profile(df, budget="standard")
    assert _steps(default) == []
    entry = default.coverage["discontinuities"]
    assert entry["status"] == "skipped" and "ordered_axis" in entry["detail"]
    report = onceover.profile(df, budget="standard", detectors=["discontinuities"])
    steps = _steps(report)
    assert steps, "no step finding reported"
    top = steps[0]
    # The jump is directed: y's level changes where x crosses the cut.
    assert top["subject"]["target"] == "y"
    assert top["subject"]["inputs"] == ["x"]
    assert top["category"] == "changes"
    cols = set(top["subject"]["columns"])
    assert cols == {"x", "y"}
    ev = top["evidence"][0]["metrics"]
    assert ev["kind"] == "axis"
    assert abs(ev["jump"] - 2.0) < 0.35, ev["jump"]
    assert abs(ev["threshold"] - 0.6) < 0.06, ev["threshold"]
    assert ev["type_ratio"] < 1.5
    assert ev["type_gap_t"] > 4.0


def test_diagonal_step_found():
    # The mboostrs doctest geometry: a jump across s1 = 0.45 + 0.35*s0.
    # Seed 2 is a verified draw: at this size the screen recovers the
    # planted jump in roughly 70% of samples, so the seed is part of
    # the fixture. The y-rotation finding is selected by its claim;
    # the two mirror rotations (s0 and s1 as targets) are also
    # reported and are not this test's subject.
    rng = random.Random(2)
    n = 1200
    s0 = [rng.random() for _ in range(n)]
    s1 = [rng.random() for _ in range(n)]
    y = [
        (2.0 if b > 0.45 + 0.35 * a else 0.0) + 1.5 * a + 0.5 * rng.gauss(0, 1)
        for a, b in zip(s0, s1)
    ]
    df = pl.DataFrame({"s0": s0, "s1": s1, "y": y})
    # Diagonal scans run at the deep budget.
    report = onceover.profile(df, budget="deep", detectors=["discontinuities"])
    steps = [
        f
        for f in _steps(report)
        if f["evidence"][0]["metrics"]["kind"] == "diagonal"
        and f["claim"].startswith("y jumps")
    ]
    assert steps, "no diagonal step finding reported for y"
    ev = steps[0]["evidence"][0]["metrics"]
    assert abs(ev["jump"] - 2.0) < 0.5, ev["jump"]
    assert set(steps[0]["subject"]["columns"]) == {"s0", "s1", "y"}


def test_diagonal_claim_states_the_boundary_in_original_units():
    rng = random.Random(2)
    n = 1200
    s0 = [rng.random() for _ in range(n)]
    s1 = [rng.random() for _ in range(n)]
    y = [
        (2.0 if b > 0.45 + 0.35 * a else 0.0) + 1.5 * a + 0.5 * rng.gauss(0, 1)
        for a, b in zip(s0, s1)
    ]
    report = onceover.profile(
        pl.DataFrame({"s0": s0, "s1": s1, "y": y}),
        budget="deep",
        detectors=["discontinuities"],
    )
    step = next(
        f for f in _steps(report)
        if f["evidence"][0]["metrics"]["kind"] == "diagonal"
        and f["claim"].startswith("y jumps")
    )
    assert "across the line" in step["claim"] and "degrees" not in step["claim"]
    b = step["evidence"][0]["metrics"]["boundary"]
    # Rows on either side of the stated line should differ by the jump.
    above = [v for a, c, v in zip(s0, s1, y) if b["c1"] * a + b["c2"] * c > b["k"]]
    below = [v for a, c, v in zip(s0, s1, y) if b["c1"] * a + b["c2"] * c <= b["k"]]
    assert abs(sum(above) / len(above) - sum(below) / len(below)) > 1.0


def test_standard_budget_scans_axes_only():
    rng = random.Random(2)
    n = 1200
    s0 = [rng.random() for _ in range(n)]
    s1 = [rng.random() for _ in range(n)]
    y = [
        (2.0 if b > 0.45 + 0.35 * a else 0.0) + 1.5 * a + 0.5 * rng.gauss(0, 1)
        for a, b in zip(s0, s1)
    ]
    report = onceover.profile(
        pl.DataFrame({"s0": s0, "s1": s1, "y": y}), detectors=["discontinuities"]
    )
    assert all(f["evidence"][0]["metrics"]["kind"] == "axis" for f in _steps(report))


def test_flags_and_labels_are_not_targets():
    # A flag that follows a threshold exactly is a rule, not a jump in a level.
    n = 900
    rng = random.Random(3)
    x = [rng.random() for _ in range(n)]
    frame = pl.DataFrame({
        "x": x,
        "flag": [1 if v > 0.6 else 0 for v in x],
        "w": [rng.gauss(0, 1) for _ in range(n)],
    })
    report = onceover.profile(frame, detectors=["discontinuities"])
    assert not [f for f in _steps(report) if f["claim"].startswith("flag jumps")]


def test_smooth_transition_not_reported():
    rng = random.Random(1)
    n = 900
    x = [rng.random() for _ in range(n)]
    y = [
        2.0 / (1.0 + math.exp(-(xi - 0.5) / 0.08)) + 0.3 * rng.gauss(0, 1)
        for xi in x
    ]
    df = pl.DataFrame({"x": x, "y": y})
    report = onceover.profile(df, budget="standard", detectors=["discontinuities"])
    assert _steps(report) == []


def test_noise_not_reported():
    rng = random.Random(2)
    n = 700
    df = pl.DataFrame(
        {
            "a": [rng.gauss(0, 1) for _ in range(n)],
            "b": [rng.gauss(0, 1) for _ in range(n)],
            "c": [rng.gauss(0, 1) for _ in range(n)],
        }
    )
    report = onceover.profile(df, budget="standard", detectors=["discontinuities"])
    assert _steps(report) == []


def test_quick_budget_skips_screen():
    rng = random.Random(0)
    n = 900
    x = [rng.random() for _ in range(n)]
    y = [(2.0 if xi > 0.6 else 0.0) + 0.3 * rng.gauss(0, 1) for xi in x]
    df = pl.DataFrame({"x": x, "y": y})
    report = onceover.profile(df, budget="quick", detectors=["discontinuities"])
    assert _steps(report) == []


def _axis_step_frame(seed=0, n=900):
    rng = random.Random(seed)
    x = [rng.random() for _ in range(n)]
    y = [(2.0 if xi > 0.6 else 0.0) + 1.5 * xi + 0.3 * rng.gauss(0, 1) for xi in x]
    return pl.DataFrame({"x": x, "y": y, "w": [rng.gauss(0, 1) for _ in range(n)]})


def test_select_finds_a_jump_by_its_target():
    report = onceover.profile(_axis_step_frame(), detectors=["discontinuities"])
    hits = report.select(target="y", type="step_discontinuity")
    assert [h["subject"]["inputs"] for h in hits] == [["x"]]
    assert report.select(target="x", type="step_discontinuity") == []
    assert report.select(target="w", type="step_discontinuity") == []


def test_reversed_roles_are_distinct_statements():
    # The same pair with the roles swapped: x jumps where y crosses 0.6.
    df = _axis_step_frame().rename({"x": "y", "y": "x"})
    report = onceover.profile(df, detectors=["discontinuities"])
    hits = report.select(type="step_discontinuity")
    assert hits and all(h["subject"]["target"] == "x" for h in hits)
    assert all(h["subject"]["inputs"] == ["y"] for h in hits)
    original = onceover.profile(_axis_step_frame(), detectors=["discontinuities"])
    ids = {h["id"] for h in original.select(type="step_discontinuity")}
    assert ids.isdisjoint({h["id"] for h in hits})


def test_jump_ids_are_stable_and_diff_is_empty():
    a = onceover.profile(_axis_step_frame(), detectors=["discontinuities"])
    b = onceover.profile(_axis_step_frame(), detectors=["discontinuities"])
    ids_a = [h["id"] for h in a.select(type="step_discontinuity")]
    assert ids_a and ids_a == [h["id"] for h in b.select(type="step_discontinuity")]
    d = a.diff(b)
    assert not d["added"] and not d["removed"]


def test_diagonal_coefficients_map_to_named_columns_after_sorting():
    # Name the axes so the scan order (column order: zeta, alpha) is
    # the reverse of the sorted subject inputs (alpha, zeta).
    rng = random.Random(2)
    n = 1200
    s0 = [rng.random() for _ in range(n)]
    s1 = [rng.random() for _ in range(n)]
    y = [
        (2.0 if b > 0.45 + 0.35 * a else 0.0) + 1.5 * a + 0.5 * rng.gauss(0, 1)
        for a, b in zip(s0, s1)
    ]
    df = pl.DataFrame({"zeta": s0, "alpha": s1, "y": y})
    report = onceover.profile(df, budget="deep", detectors=["discontinuities"])
    step = next(
        h
        for h in report.select(target="y", type="step_discontinuity")
        if h["evidence"][0]["metrics"]["kind"] == "diagonal"
    )
    assert step["subject"]["inputs"] == ["alpha", "zeta"]
    m = step["evidence"][0]["metrics"]
    assert m["axes"] == ["zeta", "alpha"]
    b = m["boundary"]
    assert b["coefficients"] == {"zeta": b["c1"], "alpha": b["c2"]}
    assert step["specification"]["definition"]["axes"] == ["zeta", "alpha"]
    coef = b["coefficients"]
    side = [coef["zeta"] * a + coef["alpha"] * c > b["k"] for a, c in zip(s0, s1)]
    above = [v for v, s in zip(y, side) if s]
    below = [v for v, s in zip(y, side) if not s]
    assert abs(sum(above) / len(above) - sum(below) / len(below)) > 1.0


def _planted_step(n=600, seed=0):
    rng = random.Random(seed)
    s = [rng.random() for _ in range(n)]
    return pl.DataFrame(
        {
            "y": [v + (3.0 if v > 0.5 else 0.0) + 0.3 * rng.gauss(0, 1) for v in s],
            "x": s,
            "z": [rng.random() for _ in range(n)],
        }
    )


def test_designated_target_runs_a_target_only_scan_without_an_axis():
    report = onceover.profile(_planted_step(), target="y")
    entry = report.coverage["discontinuities"]
    assert entry["status"] == "ran_exact"
    assert entry["detail"].startswith("target-only scan")
    assert "1 numeric targets screened over 2 axis units and 0 diagonal units" in entry["detail"]
    hits = report.select(target="y", type="step_discontinuity")
    assert len(hits) == 1
    h = hits[0]
    assert h["subject"]["inputs"] == ["x"]
    m = h["evidence"][0]["metrics"]
    assert m["kind"] == "axis" and m["axes"] == ["x"]
    assert abs(m["threshold"] - 0.5) < 0.03
    # Over seeds 0-19 the estimate ranges from 2.45 to 3.08; it falls
    # short when the located cut misses 0.5 by a cell.
    assert 2.2 < m["jump"] < 3.5
    # Only the designated target is screened.
    assert all(f["subject"]["target"] == "y" for f in report.select(type="step_discontinuity"))


def test_target_scan_keeps_the_default_gate_without_a_target():
    entry = onceover.profile(_planted_step()).coverage["discontinuities"]
    assert entry["status"] == "skipped" and "ordered_axis" in entry["detail"]


def test_target_scan_does_not_run_at_the_quick_budget():
    report = onceover.profile(_planted_step(), target="y", budget="quick")
    assert report.coverage["discontinuities"]["status"] == "skipped"
    assert report.select(type="step_discontinuity") == []


def test_target_scan_at_deep_scans_axes_only():
    report = onceover.profile(_planted_step(), target="y", budget="deep")
    entry = report.coverage["discontinuities"]
    assert entry["detail"].startswith("target-only scan")
    assert "0 diagonal units" in entry["detail"]


def test_explicit_selection_and_declared_axis_keep_their_scans():
    df = _planted_step()
    explicit = onceover.profile(df, target="y", detectors=["discontinuities"])
    detail = explicit.coverage["discontinuities"]["detail"]
    assert not detail.startswith("target-only scan")
    assert "3 numeric targets screened" in detail
    axis = onceover.profile(df, target="y", hints={"ordered_axis": "x"})
    detail = axis.coverage["discontinuities"]["detail"]
    assert not detail.startswith("target-only scan")


@pytest.mark.parametrize(
    "target_values",
    [
        lambda n, rng: [2.5] * n,  # constant
        lambda n, rng: [1 if rng.random() > 0.5 else 0 for _ in range(n)],  # flag
    ],
)
def test_target_scan_skips_targets_that_are_not_varying_measures(target_values):
    rng = random.Random(4)
    n = 600
    x = [rng.random() for _ in range(n)]
    df = pl.DataFrame({"x": x, "w": [rng.random() for _ in range(n)], "y": target_values(n, rng)})
    entry = onceover.profile(df, target="y").coverage["discontinuities"]
    assert entry["status"] == "skipped"


def _declared_axis_frame(jump: bool, seed: int = 42, n: int = 6000) -> pl.DataFrame:
    # Issue #488: a quadratic background in score, a treatment that
    # switches on at score 50, and (with jump=True) a +4 urban / +1
    # rural jump there, residual sd 3.
    rng = random.Random(seed)
    rows = []
    for _ in range(n):
        score = rng.uniform(20, 80)
        urban = rng.random() < 0.6
        conf = rng.gauss(0, 1)
        treated = int(score >= 50)
        y = 20 + 0.3 * (score - 50) - 0.004 * (score - 50) ** 2 + 2 * conf
        if jump:
            y += treated * (4.0 if urban else 1.0)
        y += rng.gauss(0, 3)
        rows.append((y, score, treated, "urban" if urban else "rural", conf))
    return pl.DataFrame(
        rows, schema=["outcome", "score", "treated", "segment", "confounder"], orient="row"
    )


def test_declared_target_and_axis_keep_an_ambiguous_jump():
    report = onceover.profile(
        _declared_axis_frame(jump=True), target="outcome", hints={"ordered_axis": "score"}
    )
    hits = [f for f in _steps(report) if f["subject"].get("target") == "outcome"]
    assert len(hits) == 1
    m = hits[0]["evidence"][0]["metrics"]
    assert m["axes"] == ["score"]
    assert 48.0 < m["threshold"] < 52.0
    assert 2.0 < m["jump"] < 3.6 and m["z"] > 4.0
    # The typing test cannot separate it from a steep smooth curve, so
    # the finding says so instead of being dropped.
    assert m["ambiguous"] is True
    assert "steep smooth transition" in hits[0]["claim"]
    assert "ambiguous" in report.coverage["discontinuities"]["detail"]
    assert "jumps by" in report.to_digest(4000)


def test_declared_axis_without_a_jump_stays_quiet():
    report = onceover.profile(
        _declared_axis_frame(jump=False), target="outcome", hints={"ordered_axis": "score"}
    )
    assert [f for f in _steps(report) if f["subject"].get("target") == "outcome"] == []


def test_undeclared_pairs_still_drop_untyped_candidates():
    # The same steep logistic the typing test rejects stays unreported
    # when the caller declared no target.
    rng = random.Random(5)
    rows = []
    for _ in range(6000):
        x = rng.uniform(20, 80)
        y = 20 + 0.3 * (x - 50) + 4 / (1 + math.exp(-(x - 50) / 1.5)) + rng.gauss(0, 3)
        rows.append((y, x))
    df = pl.DataFrame(rows, schema=["y", "x"], orient="row")
    report = onceover.profile(df, hints={"ordered_axis": "x"})
    assert all(not f["evidence"][0]["metrics"].get("ambiguous") for f in _steps(report))
