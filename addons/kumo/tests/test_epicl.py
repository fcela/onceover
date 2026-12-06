"""Unit and live tests for pure-Rust EpICL / KumoEpi epistemic-aleatoric inference."""

from __future__ import annotations

import math
import os
import random

import polars as pl
import pytest

from onceover_kumo import EpICLFitted, EpICLModel, KumoModel


# ---------------------------------------------------------------------------
# Offline unit / API contract tests (no checkpoint download required; core
# GP, spline warp, quadrature, and Student-t math tests live in Rust under
# `addons/kumo/src/epicl/` via `cargo test`)
# ---------------------------------------------------------------------------


def test_epicl_public_symbols_come_from_native_rust():
    for obj in (EpICLModel, EpICLFitted):
        assert "onceover_kumo" in obj.__module__


def test_epicl_rejects_missing_local_head_path(tmp_path):
    with pytest.raises((OSError, RuntimeError, ValueError)):
        EpICLModel(
            model_path=str(tmp_path / "missing_kumo"),
            head_path=str(tmp_path / "missing_epicl"),
        )


# ---------------------------------------------------------------------------
# Live end-to-end tests (require Kumo Small + EpICL Small checkpoints)
# ---------------------------------------------------------------------------


def _live_enabled() -> bool:
    return os.environ.get("ONCEOVER_KUMO_TEST_LIVE", "") == "1"


def _synthetic_frames(seed: int = 42, n_ctx: int = 160, n_id: int = 40, n_ood: int = 15):
    rng = random.Random(seed)

    def make_row(ood: bool = False) -> tuple[list[float], float, str | None]:
        mu = 4.0 if ood else 0.0
        sd = 0.5 if ood else 1.0
        xs = [rng.gauss(mu, sd) for _ in range(4)]
        cat = rng.choice(["alpha", "beta", "gamma"]) if rng.random() > 0.05 else None
        cat_shift = {"alpha": -0.3, "beta": 0.0, "gamma": 0.4}.get(cat, 0.0)
        f = math.sin(2.0 * xs[0]) + 0.5 * xs[1] * xs[1] - 0.7 * xs[2] * xs[3] + cat_shift
        y = f + rng.gauss(0.0, 0.25)
        return xs, y, cat

    ctx_rows = [make_row(False) for _ in range(n_ctx)]
    id_rows = [make_row(False) for _ in range(n_id)]
    ood_rows = [make_row(True) for _ in range(n_ood)]

    def to_df(rows, include_y: bool = True) -> pl.DataFrame:
        data: dict[str, list] = {
            f"x{j}": [r[0][j] for r in rows] for j in range(4)
        }
        data["group"] = [r[2] for r in rows]
        if include_y:
            data["y"] = [r[1] for r in rows]
        return pl.DataFrame(data)

    ctx = to_df(ctx_rows, include_y=True)
    # Sprinkle a few missing numeric values to verify NaN handling
    ctx = ctx.with_columns(
        pl.when(pl.int_range(pl.len()) % 37 == 0)
        .then(None)
        .otherwise(pl.col("x2"))
        .alias("x2")
    )
    qry_all = to_df(id_rows + ood_rows, include_y=True)
    return ctx, qry_all, n_id


@pytest.mark.skipif(
    not _live_enabled(),
    reason="Set ONCEOVER_KUMO_TEST_LIVE=1 to run live EpICL checkpoint tests",
)
@pytest.mark.parametrize("copula", [False, True])
def test_epicl_live_decomposition_ood_and_joint_law(copula: bool):
    ctx, qry_y, n_id = _synthetic_frames()
    features = ["x0", "x1", "x2", "x3", "group"]
    qry = qry_y.select(features)

    model = EpICLModel(copula=copula)
    with model.fit(ctx, target="y", features=features, num_estimators=1, seed=0) as fitted:
        pred = fitted.predict(
            qry,
            quantiles=[0.05, 0.5, 0.95],
            mean_quantiles=[0.05, 0.95],
        )
        assert pred.height == qry.height
        for col in ("mean", "std", "epistemic", "aleatoric", "q0.05", "q0.5", "q0.95", "mean_q0.05", "mean_q0.95"):
            assert col in pred.columns

        # Exact law of total variance: std^2 == epistemic^2 + aleatoric^2
        std = pred["std"].to_list()
        epi = pred["epistemic"].to_list()
        alea = pred["aleatoric"].to_list()
        for s, e, a in zip(std, epi, alea, strict=True):
            assert math.isfinite(s) and s > 0.0
            assert e >= 0.0 and a >= 0.0
            assert abs(s * s - (e * e + a * a)) < 1e-9

        # Monotone quantiles and narrower conditional-mean CI than predictive PI
        q05, q50, q95 = pred["q0.05"].to_list(), pred["q0.5"].to_list(), pred["q0.95"].to_list()
        mq05, mq95 = pred["mean_q0.05"].to_list(), pred["mean_q0.95"].to_list()
        for lo, mid, hi, mlo, mhi in zip(q05, q50, q95, mq05, mq95, strict=True):
            assert lo < mid < hi
            assert mlo < mhi
            assert (mhi - mlo) < (hi - lo)

        # Strong OOD epistemic growth
        mean_epi_id = sum(epi[:n_id]) / n_id
        mean_epi_ood = sum(epi[n_id:]) / (len(epi) - n_id)
        assert mean_epi_ood > 3.0 * mean_epi_id

        # Marginal logpdf & PIT CDF
        lp_df = fitted.logpdf(qry_y)
        assert lp_df.height == qry_y.height
        assert all(math.isfinite(v) for v in lp_df["logpdf"].to_list())
        assert all(0.0 < v < 1.0 for v in lp_df["cdf"].to_list())

        # Joint covariance (symmetric, diagonal matches std^2 / epistemic^2 on the same block)
        sub = qry.head(12)
        sub_y = qry_y.head(12)
        pred_sub = fitted.predict(sub)
        sub_std = pred_sub["std"].to_list()
        sub_epi = pred_sub["epistemic"].to_list()
        cov_noisy = fitted.predict_cov(sub, noise=True)
        cov_epi = fitted.predict_cov(sub, noise=False)
        assert len(cov_noisy) == 12 and len(cov_noisy[0]) == 12
        for i in range(12):
            assert cov_noisy[i][i] == pytest.approx(sub_std[i] ** 2, rel=1e-9, abs=1e-12)
            assert cov_epi[i][i] == pytest.approx(sub_epi[i] ** 2, rel=1e-9, abs=1e-12)
            for j in range(12):
                assert cov_noisy[i][j] == pytest.approx(cov_noisy[j][i], rel=1e-9, abs=1e-9)
                assert cov_epi[i][j] == pytest.approx(cov_epi[j][i], rel=1e-9, abs=1e-9)

        # Joint posterior samples & joint logpdf
        samples = fitted.sample_joint(sub, n_samples=32, noise=False, seed=7)
        assert len(samples) == 32 and len(samples[0]) == 12
        assert all(math.isfinite(v) for row in samples for v in row)
        jlp = fitted.joint_logpdf(sub_y)
        assert math.isfinite(jlp)

    # Context manager closes fitted state cleanly
    with pytest.raises(RuntimeError):
        fitted.predict(qry.head(2))


@pytest.mark.skipif(
    not _live_enabled(),
    reason="Set ONCEOVER_KUMO_TEST_LIVE=1 to run live EpICL checkpoint tests",
)
def test_epicl_live_from_kumo_model_rff_and_ensemble():
    ctx, qry_y, _ = _synthetic_frames(seed=99, n_ctx=120, n_id=20, n_ood=5)
    features = ["x0", "x1", "x2", "x3"]
    qry = qry_y.select(features)

    kumo = KumoModel(device="cpu")
    epicl = kumo.epicl(copula=True)
    with epicl.fit(ctx, target="y", features=features, num_estimators=4, rff_dim=128, seed=3) as fitted:
        pred = fitted.predict(qry, quantiles=[0.1, 0.5, 0.9])
        assert pred.height == qry.height
        assert all(math.isfinite(v) for v in pred["mean"].to_list())
        assert all(v > 0.0 for v in pred["std"].to_list())
