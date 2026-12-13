"""Acceptance for issue #482: located jumps, hinges and unordered levels.

The fixtures are self-contained copies of the planted tables in mboostrs'
coverage script (numpy seed 0) and the clean hinge of the issue (seed 482).
"""

import polars as pl
import pytest

import onceover

np = pytest.importorskip("numpy", reason="planted frames need numpy (not a library dependency)")


def planted_tables():
    """planted_labels and planted_step, drawn in the coverage script's order."""
    rng = np.random.default_rng(0)
    n = 600
    rng.uniform(0, 1, n)
    rng.choice(["a", "b", "c"], n)
    rng.normal(0, 0.6, n)
    rng.choice([0.0, 1.0, 2.0], n)
    rng.choice([0.5, 1.5, 2.5], n)
    rng.lognormal(0, 1.5, n)
    level = rng.integers(1, 21, n)
    effect = rng.permutation(np.linspace(-3, 3, 21))
    labels = pl.DataFrame(
        {"y": effect[level] + rng.normal(0, 0.5, n), "labels": level, "x": rng.uniform(0, 1, n)}
    )
    s = rng.uniform(0, 1, n)
    step = pl.DataFrame(
        {"y": s + 3.0 * (s > 0.5) + rng.normal(0, 0.3, n), "x": s, "z": rng.uniform(0, 1, n)}
    )
    return labels, step


def clean_hinge(seed=482, n=1200):
    rng = np.random.default_rng(seed)
    x = rng.uniform(0, 1, n)
    return pl.DataFrame({"x": x, "y": x + 5 * np.maximum(0, x - 0.4) + rng.normal(0, 0.15, n)})


def forms(report, form, target="y"):
    return [
        f
        for f in report.select(target=target, type="predictive")
        if f["specification"].get("form") == form
    ]


def metrics(f):
    return f["evidence"][0]["metrics"]


def test_planted_step_is_located_and_confirmed_on_x_only():
    _, step = planted_tables()
    report = onceover.profile(step, target="y")
    shapes = forms(report, "step_shape")
    assert [f["subject"]["inputs"] for f in shapes] == [["x"]]
    assert abs(metrics(shapes[0])["step_at"] - 0.5) < 0.03
    jumps = report.select(target="y", type="step_discontinuity")
    assert [j["subject"]["inputs"] for j in jumps] == [["x"]]
    m = metrics(jumps[0])
    assert m["kind"] == "axis"
    assert abs(m["threshold"] - 0.5) < 0.03
    assert 2.7 < m["jump"] < 3.3
    # The noise input z takes part in no shape, jump, hinge or level statement.
    for f in report.select(target="y"):
        if f["type"] in ("step_discontinuity",) or f["specification"].get("form") in (
            "step_shape",
            "hinge_shape",
            "unordered_levels",
        ):
            assert "z" not in f["subject"]["inputs"], f["claim"]
    assert forms(report, "hinge_shape") == []
    assert forms(report, "unordered_levels") == []


def test_planted_labels_are_read_as_unordered_only_on_the_label_column():
    labels, step = planted_tables()
    report = onceover.profile(labels, target="y")
    hits = forms(report, "unordered_levels")
    assert [f["subject"]["inputs"] for f in hits] == [["labels"]]
    m = metrics(hits[0])
    assert m["n_levels"] == 20
    assert m["repeated_share"] == 1.0
    assert m["adjacency_ratio"] > 0.5
    assert m["validation_gain_over_mean"] > 0.5
    assert m["z_signal"] >= m["z_bar"]
    assert m["z_over_ordered"] >= 2.0
    # The inferred role is unchanged by the finding.
    plain = onceover.profile(labels)
    assert report.columns["labels"]["card_role"] == plain.columns["labels"]["card_role"]
    assert report.columns["labels"].get("semantic_role") == plain.columns["labels"].get("semantic_role")
    # No threshold advice on the labels: no step shape, no hinge, and the
    # target-only scan's jump along the label order is withheld and counted.
    assert not [f for f in forms(report, "step_shape") if f["subject"]["inputs"] == ["labels"]]
    assert report.select(target="y", type="step_discontinuity") == []
    assert "jumps withheld" in report.coverage["discontinuities"]["detail"]
    assert forms(report, "hinge_shape") == []
    # Not on the step fixture.
    assert forms(onceover.profile(step, target="y"), "unordered_levels") == []


def test_clean_hinge_cut_and_slopes():
    report = onceover.profile(clean_hinge(), target="y")
    hits = forms(report, "hinge_shape")
    assert [f["subject"]["inputs"] for f in hits] == [["x"]]
    m = metrics(hits[0])
    assert abs(m["cut"] - 0.4) < 0.05
    assert abs(m["slope_left"] - 1.0) < 0.3
    assert abs(m["slope_right"] - 6.0) < 0.3
    assert m["n_left"] + m["n_right"] == 1200
    assert m["n_validation_left"] >= 10 and m["n_validation_right"] >= 10
    assert m["z_over_line"] >= m["z_bar"]
    assert m["z_over_step"] >= 2.0 and m["z_over_smooth"] >= 2.0
    assert hits[0]["specification"]["form"] == "hinge_shape"


def _frame(x, y, **extra):
    return pl.DataFrame({"x": x, "y": y, **extra})


NEGATIVES = {
    "line": lambda rng, x: 2 * x + rng.normal(0, 0.15, x.size),
    "square": lambda rng, x: 3 * x**2 + rng.normal(0, 0.15, x.size),
    "sine": lambda rng, x: np.sin(6 * x) + rng.normal(0, 0.15, x.size),
    "steep_logistic": lambda rng, x: 2 / (1 + np.exp(-(x - 0.5) / 0.02)) + rng.normal(0, 0.15, x.size),
    "shuffled": lambda rng, x: rng.permutation(x + 5 * np.maximum(0, x - 0.4)),
}


@pytest.mark.parametrize("name", sorted(NEGATIVES))
@pytest.mark.parametrize("seed", [0, 1, 2])
def test_negative_controls_report_no_hinge(name, seed):
    rng = np.random.default_rng(seed)
    x = rng.uniform(0, 1, 1200)
    report = onceover.profile(_frame(x, NEGATIVES[name](rng, x)), target="y")
    assert forms(report, "hinge_shape") == [], name


@pytest.mark.parametrize("seed", [0, 1, 2])
def test_ordered_counts_and_sparse_ids_are_not_labels(seed):
    rng = np.random.default_rng(seed)
    n = 1000
    counts = rng.integers(0, 30, n)
    ids = rng.permutation(n) * 7
    y = np.sin(counts / 5) + rng.normal(0, 0.3, n)
    report = onceover.profile(pl.DataFrame({"counts": counts, "ids": ids, "y": y}), target="y")
    assert forms(report, "unordered_levels") == []
    entry = report.coverage["target_shapes"]["detail"]
    assert "level-order question" in entry and "1 eligible" in entry


def test_constant_response_reports_no_shape_questions():
    rng = np.random.default_rng(3)
    x = rng.uniform(0, 1, 600)
    report = onceover.profile(_frame(x, np.full(600, 2.0)), target="y")
    assert forms(report, "hinge_shape") == [] and forms(report, "unordered_levels") == []


def test_coverage_discloses_counts_and_the_calibrated_bar():
    report = onceover.profile(clean_hinge(), target="y")
    detail = report.coverage["target_shapes"]["detail"]
    assert "hinge question" in detail
    assert "1 predictors evaluated, bar z >= 2.33 (alpha 0.01 over 1), 1 confirmed" in detail
    assert "level-order question" in detail and "0 eligible" in detail


def test_wide_frame_false_positive_count_is_recorded():
    # Forty noise predictors: the calibrated bar holds the false
    # hinges and labels at zero on this seed.
    rng = np.random.default_rng(11)
    n = 1000
    cols = {f"n{i}": rng.uniform(0, 1, n) for i in range(20)}
    cols.update({f"k{i}": rng.integers(0, 40, n) for i in range(20)})
    cols["y"] = rng.normal(0, 1, n)
    report = onceover.profile(pl.DataFrame(cols), target="y")
    assert forms(report, "hinge_shape") == []
    assert forms(report, "unordered_levels") == []
    detail = report.coverage["target_shapes"]["detail"]
    assert "40 predictors evaluated" in detail


def test_explicit_selection_runs_the_questions_and_respects_exclusions():
    report = onceover.profile(clean_hinge(), target="y", detectors=["target_shapes"])
    assert len(forms(report, "hinge_shape")) == 1
    # A recoding of the target is not a predictor.
    df = clean_hinge().with_columns((pl.col("y") * 10).alias("y10"))
    report = onceover.profile(df, target="y")
    assert all("y10" not in f["subject"]["inputs"] for f in forms(report, "hinge_shape"))


def test_deadline_reads_as_capped_or_skipped():
    # An expired deadline never yields a silent negative: the pass is
    # skipped, or it stops between predictors and reads as capped.
    rng = np.random.default_rng(5)
    n = 5000
    cols = {f"c{i}": rng.uniform(0, 1, n) for i in range(60)}
    cols["y"] = rng.normal(0, 1, n)
    report = onceover.profile(pl.DataFrame(cols), target="y", deadline_seconds=0.001)
    entry = report.coverage["target_shapes"]
    assert entry["status"] in ("capped", "skipped")
    if entry["status"] == "capped":
        assert "not a negative result" in entry["detail"]
