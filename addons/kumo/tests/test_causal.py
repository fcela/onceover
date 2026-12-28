"""Unit and live tests for native Rust Kumo causal discovery and experimental-design inspection."""

from __future__ import annotations

import datetime
import json
import math
import os
import random

import polars as pl
import pytest
from polars.testing import assert_frame_equal

from onceover_kumo import (
    CausalGraph,
    DgpSpec,
    KumoModel,
    SensitivityReport,
    discover_causal_graph,
    discover_dgp_spec,
    inspect_fitted,
    intervene_fitted,
)
from onceover_kumo._native import (
    _crps_quantiles,
    _hsic_rbf_gamma,
    _paired_t_sf,
    _spearman_corr,
)


# ---------------------------------------------------------------------------
# Offline unit tests (no checkpoint required; core algorithm & graph unit
# tests also live in Rust under `addons/kumo/src/causal/` via `cargo test`)
# ---------------------------------------------------------------------------


def test_public_symbols_come_directly_from_native_rust():
    for obj in (
        CausalGraph,
        DgpSpec,
        KumoModel,
        SensitivityReport,
        discover_causal_graph,
        discover_dgp_spec,
        inspect_fitted,
        intervene_fitted,
    ):
        assert "onceover_kumo" in obj.__module__


def test_native_statistical_primitives():
    rng = random.Random(2026)
    n = 240
    x = [rng.gauss(0.0, 1.0) for _ in range(n)]
    y_ind = [rng.gauss(0.0, 1.0) for _ in range(n)]
    y_quad = [v * v + 0.2 * rng.gauss(0.0, 1.0) for v in x]

    _, p_ind = _hsic_rbf_gamma(x, y_ind)
    s_quad, p_quad = _hsic_rbf_gamma(x, y_quad)
    assert p_ind > 0.05
    assert s_quad > 0.05 and p_quad < 1e-6

    # Handles NaNs and short/constant inputs gracefully
    assert _hsic_rbf_gamma([1.0] * 20, list(range(20))) == (0.0, 1.0)
    assert _hsic_rbf_gamma([float("nan")] * 20, list(range(20))) == (0.0, 1.0)

    # CRPS on exact point prediction == 0
    crps = _crps_quantiles([2.0, 5.0], [[2.0, 5.0], [2.0, 5.0]], [0.25, 0.75])
    assert crps == pytest.approx([0.0, 0.0])

    # Paired t-test: positive shift is significant, non-positive shift returns p=1
    mean, sd, p_pos = _paired_t_sf([0.5, 0.6, 0.4, 0.55, 0.45, 0.52, 0.48, 0.51])
    assert mean > 0.45 and sd > 0.0 and p_pos < 1e-5
    _, _, p_neg = _paired_t_sf([-0.2, -0.1, -0.3, -0.25])
    assert p_neg == 1.0

    assert _spearman_corr([1.0, 2.0, 3.0, 4.0], [2.0, 4.0, 6.0, 8.0]) == pytest.approx(1.0)
    assert _spearman_corr([1.0, 2.0, 3.0, 4.0], [8.0, 6.0, 4.0, 2.0]) == pytest.approx(-1.0)


# ---------------------------------------------------------------------------
# Live Kumo tests (require cached checkpoint / ONCEOVER_KUMO_TEST_LIVE=1)
# ---------------------------------------------------------------------------


def _live_model() -> KumoModel:
    checkpoint = os.environ.get("ONCEOVER_KUMO_MODEL")
    if checkpoint is None and os.environ.get("ONCEOVER_KUMO_TEST_LIVE") != "1":
        pytest.skip("set ONCEOVER_KUMO_TEST_LIVE=1 to exercise the live Kumo checkpoint")
    device = os.environ.get("ONCEOVER_KUMO_TEST_DEVICE", "auto")
    return KumoModel(checkpoint, device=device, kernel_pack=os.environ.get("ONCEOVER_KUMO_KERNEL_PACK"))


def test_live_validation_errors():
    model = _live_model()
    df = pl.DataFrame({"a": [float(i) for i in range(64)], "b": [float(i * 2) for i in range(64)]})

    with pytest.raises(TypeError, match="polars.DataFrame"):
        discover_causal_graph(model, {"a": [1, 2]})
    with pytest.raises(ValueError, match="at least 32 rows"):
        model.discover_causal_graph(df.head(10))
    with pytest.raises(ValueError, match="not found"):
        model.discover_causal_graph(df, columns=["a", "missing"])
    with pytest.raises(ValueError, match="constant"):
        model.discover_causal_graph(
            df.with_columns(pl.lit(1.0).alias("c")),
            columns=["a", "c"],
        )
    with pytest.raises(ValueError, match="conflicts with forbidden"):
        model.discover_causal_graph(
            df,
            temporal_order=[["a"], ["b"]],
            required_edges=[("b", "a")],
        )
    with pytest.raises(ValueError, match="classification"):
        model.discover_causal_graph(df, classifier=model)


def _require_gpu_or_full_causal(model: KumoModel) -> None:
    if model.device == "cpu" and os.environ.get("ONCEOVER_KUMO_TEST_CAUSAL_CPU") != "1":
        pytest.skip("multi-fit causal suite skipped on CI CPU (set ONCEOVER_KUMO_TEST_CAUSAL_CPU=1 to force)")


def test_live_empty_graph_reports_no_edges():
    model = _live_model()
    rng = random.Random(101)
    n = 160 if model.device == "cpu" else 480
    cols = (
        {
            "A": [rng.gauss(0.0, 1.0) for _ in range(n)],
            "B": [rng.uniform(-2.0, 2.0) for _ in range(n)],
        }
        if model.device == "cpu"
        else {
            "A": [rng.gauss(0.0, 1.0) for _ in range(n)],
            "B": [rng.uniform(-2.0, 2.0) for _ in range(n)],
            "C": [rng.expovariate(1.0) for _ in range(n)],
            "D": [rng.gauss(5.0, 2.0) for _ in range(n)],
        }
    )
    df = pl.DataFrame(cols)
    graph = model.discover_causal_graph(df, num_estimators=1, max_rows=n, seed=0)
    assert isinstance(graph, CausalGraph)
    assert graph.edges.height == 0
    assert graph.coverage["rows_used"] == n


def test_live_collider_and_multiplicative_interaction_v_structure():
    model = _live_model()
    _require_gpu_or_full_causal(model)
    rng = random.Random(202)
    n = 600
    a = [rng.gauss(0.0, 1.0) for _ in range(n)]
    c = [rng.gauss(0.0, 1.0) for _ in range(n)]
    b = [1.2 * x * z + rng.gauss(0.0, 0.35) for x, z in zip(a, c)]
    df = pl.DataFrame({"A": a, "B": b, "C": c})

    graph = model.discover_causal_graph(df, num_estimators=2, max_rows=600, seed=0)
    assert set(graph.directed_edges()) == {("A", "B"), ("C", "B")}
    assert graph.undirected_edges() == []
    assert graph.parents("B") == ["A", "C"]
    assert graph.markov_blanket("A") == {"B", "C"}

    # Collider spouse A-C should be recorded as pruned with empty separating set
    pruned = graph.pruned_edges.filter((pl.col("u") == "A") & (pl.col("v") == "C"))
    assert pruned.height == 1
    assert pruned["reason"][0] == "collider_spouse"
    # Interaction strength on B's parents should reflect the multiplicative mechanism
    assert (graph.edges["interaction_strength"] > 0.3).all()

    # Check serialization and diagram exports from native Rust
    dot = graph.to_dot()
    assert '"A" -> "B"' in dot
    assert "flowchart LR" in graph.to_mermaid()
    parsed = json.loads(graph.to_json())
    assert len(parsed["edges"]) == 2
    assert graph.to_dict()["coverage"]["rows_used"] == 600
    assert "```text" in graph._repr_markdown_()


def test_live_diamond_with_missing_values_and_determinism():
    model = _live_model()
    _require_gpu_or_full_causal(model)
    rng = random.Random(303)
    n = 640
    a = [rng.gauss(0.0, 1.0) for _ in range(n)]
    b = [math.sin(1.5 * x) + rng.gauss(0.0, 0.25) for x in a]
    c = [0.6 * x * x + rng.gauss(0.0, 0.25) for x in a]
    d = [1.2 * xb - 1.0 * xc + rng.gauss(0.0, 0.3) for xb, xc in zip(b, c)]
    df = pl.DataFrame(
        {
            "A": [None if rng.random() < 0.08 else v for v in a],
            "B": [None if rng.random() < 0.08 else v for v in b],
            "C": [None if rng.random() < 0.08 else v for v in c],
            "D": [None if rng.random() < 0.08 else v for v in d],
        }
    )

    first = model.discover_causal_graph(df, num_estimators=2, max_rows=640, seed=42)
    assert set(first.directed_edges()) == {("A", "B"), ("A", "C"), ("B", "D"), ("C", "D")}
    assert first.undirected_edges() == []
    assert first.ancestors("D") == {"A", "B", "C"}
    assert first.descendants("A") == {"B", "C", "D"}
    assert first.response_curves.height > 0
    adj = first.adjacency_matrix()
    assert adj.height == 4
    assert adj.filter(pl.col("node") == "A")["B"][0] == 1
    assert adj.filter(pl.col("node") == "B")["A"][0] == 0

    second = model.discover_causal_graph(df, num_estimators=2, max_rows=640, seed=42)
    assert_frame_equal(first.edges, second.edges)
    assert_frame_equal(first.pruned_edges, second.pruned_edges)


def test_live_linear_gaussian_is_honestly_undirected_until_prior_given():
    model = _live_model()
    _require_gpu_or_full_causal(model)
    rng = random.Random(404)
    n = 600
    x = [rng.gauss(0.0, 1.0) for _ in range(n)]
    y = [1.5 * v + rng.gauss(0.0, 0.7) for v in x]
    df = pl.DataFrame({"X": x, "Y": y})

    no_prior = model.discover_causal_graph(df, num_estimators=2, max_rows=600, seed=0)
    assert no_prior.directed_edges() == []
    assert no_prior.undirected_edges() == [("X", "Y")]

    with_prior = model.discover_causal_graph(
        df,
        temporal_order=[["X"], ["Y"]],
        num_estimators=2,
        max_rows=600,
        seed=0,
    )
    assert with_prior.directed_edges() == [("X", "Y")]
    assert with_prior.edges["orientation_method"][0] == "temporal_prior"


def test_live_fitted_sensitivity_and_intervene():
    model = _live_model()
    rng = random.Random(505)
    n = 300
    x1 = [rng.uniform(-2.0, 2.0) for _ in range(n)]
    x2 = [rng.gauss(0.0, 1.0) for _ in range(n)]
    y = [3.0 * a + rng.gauss(0.0, 0.2) for a in x1]
    df = pl.DataFrame({"x1": x1, "x2": x2, "y": y})

    with model.fit(df.head(240), target="y", features=["x1", "x2"], num_estimators=1) as fitted:
        assert fitted.target == "y"
        assert fitted.features == ["x1", "x2"]
        sens = fitted.sensitivity(df.tail(20), context=df.head(240), grid_size=5)
        assert isinstance(sens, SensitivityReport)
        assert sens.target == "y"
        assert sens.baseline_rows == 20
        rows = {r["feature"]: r for r in sens.summary.iter_rows(named=True)}
        assert rows["x1"]["oat_sensitivity"] > 0.7
        assert rows["x1"]["sign"] == "positive"
        assert rows["x2"]["oat_sensitivity"] < 0.1
        assert "Kumo OAT sensitivity" in sens.to_digest()

        # Also verify standalone function wrappers
        sens2 = inspect_fitted(fitted, df.tail(20), context=df.head(240), grid_size=5)
        assert_frame_equal(sens.summary, sens2.summary)

        doe = fitted.intervene(df.tail(20), {"x1": [-1.5, 0.0, 1.5]})
        assert doe.height == 3
        assert doe["mean"][0] < doe["mean"][1] < doe["mean"][2]
        doe2 = intervene_fitted(fitted, df.tail(20), {"x1": [-1.5, 0.0, 1.5]})
        assert_frame_equal(doe, doe2)

        with pytest.raises(ValueError, match="not in fitted features"):
            fitted.intervene(df.tail(5), {"unknown": [1.0]})


def test_live_target_focused_acceleration_on_wide_table():
    model = _live_model()
    _require_gpu_or_full_causal(model)
    rng = random.Random(606)
    n = 640
    x1 = [rng.gauss(0.0, 1.0) for _ in range(n)]
    x2 = [rng.uniform(-2.0, 2.0) for _ in range(n)]
    x3 = [0.8 * a * a + 0.7 * b + rng.gauss(0.0, 0.3) for a, b in zip(x1, x2)]
    x4 = [math.tanh(1.5 * v) + rng.gauss(0.0, 0.25) for v in x3]
    x5 = [0.5 * a * b + rng.gauss(0.0, 0.3) for a, b in zip(x2, x3)]
    x6 = [1.0 * a - 0.8 * b + rng.gauss(0.0, 0.3) for a, b in zip(x4, x5)]
    cols = {"X1": x1, "X2": x2, "X3": x3, "X4": x4, "X5": x5, "X6": x6}
    for k in range(1, 15):
        cols[f"N{k}"] = [rng.gauss(0.0, 1.0) for _ in range(n)]
    df = pl.DataFrame(cols)

    graph = model.discover_causal_graph(df, target="X6", num_estimators=2, max_rows=640, seed=0)
    assert set(graph.parents("X6")) == {"X4", "X5"}
    assert len(graph.coverage["target_pruned_columns"]) >= 14
    assert graph.coverage["kumo_fits"] < 120


def test_live_discover_dgp_spec_glass_box_and_noise_pruning():
    model = _live_model()
    rng = random.Random(707)
    n = 480
    x_lin = [rng.uniform(-2.0, 2.0) for _ in range(n)]
    x_mono = [rng.uniform(-1.5, 1.5) for _ in range(n)]
    cat = [rng.choice(["low", "high"]) for _ in range(n)]
    n1 = [rng.gauss(0.0, 1.0) for _ in range(n)]
    n2 = [rng.gauss(0.0, 1.0) for _ in range(n)]
    n3 = [rng.gauss(0.0, 1.0) for _ in range(n)]
    y = [
        2.0 * a + 1.4 * math.exp(0.7 * b) + (3.5 * b if c == "high" else 0.0) + rng.gauss(0.0, 0.25)
        for a, b, c in zip(x_lin, x_mono, cat)
    ]
    df = pl.DataFrame(
        {"x_lin": x_lin, "x_mono": x_mono, "cat": cat, "n1": n1, "n2": n2, "n3": n3, "y": y}
    )

    spec = model.discover_dgp_spec(df, "y", num_estimators=2, max_rows=480, seed=0)
    assert isinstance(spec, DgpSpec)
    assert spec.target == "y"
    assert set(spec.selected_features) == {"x_lin", "x_mono", "cat"}
    assert set(spec.dropped_features) == {"n1", "n2", "n3"}

    # Varying-coefficient interaction x_mono x cat must be detected
    inter_pairs = {(r["var1"], r["var2"]) for r in spec.interactions.iter_rows(named=True)}
    assert ("x_mono", "cat") in inter_pairs
    assert spec.fidelity["r2_ga2m"] > 0.90
    assert spec.fidelity["r2_ga2m"] > spec.fidelity["r2_additive"]

    # Formula & transforms & serialization
    formula = spec.to_mboostrs_formula(include_interactions=True)
    assert formula.startswith("y ~ ")
    assert "by=cat" in formula
    assert set(spec.ard_weights.keys()) == {"x_lin", "x_mono", "cat"}
    assert "Kumo DGP Specification" in spec.to_digest()
    assert spec.to_dict()["target"] == "y"
    assert len(spec.to_json()) > 100

    # Standalone function wrapper
    spec2 = discover_dgp_spec(model, df, "y", num_estimators=2, max_rows=480, seed=0)
    assert spec2.selected_features == spec.selected_features


def test_live_discover_dgp_spec_higher_order_active_subspace():
    model = _live_model()
    rng = random.Random(808)
    n = 500
    x1 = [rng.uniform(-2.0, 2.0) for _ in range(n)]
    x2 = [rng.uniform(-2.0, 2.0) for _ in range(n)]
    x3 = [rng.uniform(-2.0, 2.0) for _ in range(n)]
    noise = [rng.gauss(0.0, 1.0) for _ in range(n)]
    y = [
        math.sin(1.8 * (0.7 * a + 0.7 * b - 0.5 * c)) + rng.gauss(0.0, 0.1)
        for a, b, c in zip(x1, x2, x3)
    ]
    df = pl.DataFrame({"x1": x1, "x2": x2, "x3": x3, "noise": noise, "y": y})

    spec = model.discover_dgp_spec(df, "y", num_estimators=2, max_rows=500, seed=0)
    assert set(spec.selected_features) == {"x1", "x2", "x3"}
    assert "noise" in spec.dropped_features
    assert spec.fidelity["r2_ga2m"] < 0.96
    assert spec.indices.height >= 1
    assert spec.indices["index_name"][0] == "as_z1"

    transformed = spec.apply_transforms(df, include_indices=True)
    assert "as_z1" in transformed.columns
    f_idx = spec.to_mboostrs_formula(include_interactions=True, include_indices=True)
    assert "bbs(as_z1" in f_idx


def _pairs_without_main_effects():
    rng = random.Random(909)
    n = 2500
    a = [rng.gauss(0.0, 1.0) for _ in range(n)]
    b = [rng.gauss(0.0, 1.0) for _ in range(n)]
    size = [rng.uniform(0.0, 1.0) for _ in range(n)]
    day = [rng.choice(["mon", "tue", "sat"]) for _ in range(n)]
    place = [rng.choice(["mall", "street"]) for _ in range(n)]
    y = [
        2.0 * s + 0.15 * u * v + (0.4 if d == "sat" and p == "mall" else 0.0) + rng.gauss(0.0, 0.2)
        for u, v, s, d, p in zip(a, b, size, day, place)
    ]
    start = datetime.date(2024, 1, 1)
    return pl.DataFrame({
        "a": a, "b": b, "size": size, "day": day, "place": place, "y": y,
        "date": [start + datetime.timedelta(days=i // 10) for i in range(n)],
    })


def test_live_dgp_spec_adds_pairs_found_in_the_data():
    model = _live_model()
    df = _pairs_without_main_effects()
    features = ["a", "b", "size", "day", "place"]
    spec = model.discover_dgp_spec(df, "y", features, num_estimators=2, max_rows=600, seed=0)

    pairs = {frozenset((r["var1"], r["var2"])) for r in spec.interactions.iter_rows(named=True)}
    assert {frozenset(("a", "b")), frozenset(("day", "place"))} <= pairs
    assert {"a", "b", "day", "place"} <= set(spec.selected_features)
    assert set(spec.interactions["source"]) <= {"kumo", "data"}
    assert spec.fidelity["unexplained_pairs"] == []
    assert 0.8 < spec.fidelity["r2_data"] < 1.0

    # The label pair is one column of joint levels, and the date passes through.
    out = spec.apply_transforms(df)
    joint = next(c for c in out.columns if c in ("day_x_place", "place_x_day"))
    assert out[joint].n_unique() == 6
    assert out["date"].equals(df["date"])
    assert f"bols({joint})" in spec.to_mboostrs_formula()

    # Without pairs the specification says what it leaves out.
    main = model.discover_dgp_spec(
        df, "y", features, num_estimators=2, max_rows=600, seed=0, include_interactions=False)
    assert len(main.fidelity["unexplained_pairs"]) >= 2
    assert not main.fidelity["glass_box_sufficient"]
    assert "pairs still left" in main.to_digest()


def test_live_unreadable_columns_are_named():
    model = _live_model()
    df = _pairs_without_main_effects()
    with pytest.raises(TypeError, match='"date" \\(Date\\)'):
        model.discover_dgp_spec(df, "y")
    with pytest.raises(TypeError, match="must be a polars.DataFrame"):
        model.discover_dgp_spec({"a": [1.0]}, "y")
