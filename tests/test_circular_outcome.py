"""A numeric outcome that wraps around midnight (#532)."""

import json

import polars as pl
import pytest

import onceover

np = pytest.importorskip("numpy", reason="the generated frames need numpy")


def _hours(rng, mu_h, kappa, n):
    ang = rng.vonmises(mu_h / 24 * 2 * np.pi, kappa, n)
    return (ang / (2 * np.pi) * 24) % 24


def _findings(rep):
    return json.loads(rep.to_json())["findings"]


def _account(rep):
    return next(
        f for f in _findings(rep) if f["evidence"][0]["method"]["detector"] == "outcome_account"
    )


def _sleep(seed=7, n=600):
    rng = np.random.default_rng(seed)
    return pl.DataFrame(
        {
            "group": ["control"] * n + ["app"] * n,
            "sleep_onset_hour": np.concatenate(
                [_hours(rng, 23.8, 18, n), _hours(rng, 0.47, 45, n)]
            ),
        }
    )


def _near_midnight(h, tol=1.0):
    return h <= tol or h >= 24 - tol


def test_hours_around_midnight_are_summarised_around_the_circle():
    rep = onceover.profile(_sleep(), target="sleep_onset_hour", hints={"contrast": ("group", "app")})
    m = _account(rep)["evidence"][0]["metrics"]
    assert m["wrap_period"] == 24
    assert _near_midnight(m["circular_mean"])
    assert _near_midnight(m["median"])
    assert _near_midnight(m["q1"]) and _near_midnight(m["q3"])
    assert m["linear_mean"] > 5
    brief = rep.to_brief(2500)
    assert "wraps at 24" in brief
    assert "mean 9.48" not in brief


def test_group_medians_are_read_around_the_circle():
    rep = onceover.profile(_sleep(), target="sleep_onset_hour", hints={"contrast": ("group", "app")})
    app = [
        f
        for f in _findings(rep)
        if f["evidence"][0]["method"]["detector"] == "outcome_contrasts"
        and f["evidence"][0]["metrics"].get("level") == "app"
    ]
    assert app
    m = app[0]["evidence"][0]["metrics"]
    # The app group sleeps around 00:28; read linearly its median was 0.745
    # against a pooled 1.09, both off by the wrap.
    assert 0.2 < m["level_median"] < 0.8
    assert _near_midnight(m["pooled_median"], 0.5)


def test_daytime_hours_are_summarised_linearly():
    rng = np.random.default_rng(3)
    df = pl.DataFrame({"hour": _hours(rng, 13.0, 8, 800)})
    m = _account(onceover.profile(df, target="hour"))["evidence"][0]["metrics"]
    assert "wrap_period" not in m
    assert 11 < m["mean"] < 15
