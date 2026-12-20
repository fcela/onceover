"""Calendar cycles, trend and persistence of a single daily series (#523)."""

import json

import polars as pl
import pytest

import onceover

np = pytest.importorskip("numpy", reason="the generated frames need numpy")


def _issue_series(seed=0):
    rng = np.random.default_rng(seed)
    T = 730
    t = np.arange(T, dtype=float)
    u = np.zeros(T)
    eps = rng.normal(scale=np.where(t < 500, 5.0, 11.0))
    for i in range(1, T):
        u[i] = 0.6 * u[i - 1] + eps[i]
    sales = (
        100
        + 0.02 * t
        + 8 * np.sin(2 * np.pi * t / 365.25)
        + 4 * np.sin(2 * np.pi * t / 7)
        + u
    )
    dates = pl.date_range(
        pl.date(2024, 1, 1), pl.date(2024, 1, 1) + pl.duration(days=T - 1), "1d", eager=True
    )
    return pl.DataFrame({"date": dates, "sales": sales})


def _series_statements(rep):
    return [
        f
        for f in json.loads(rep.to_json())["findings"]
        if f["evidence"][0]["method"]["detector"] == "series"
    ]


def _by_kind(rep):
    out = {}
    for f in _series_statements(rep):
        m = f["evidence"][0]["metrics"]
        out.setdefault(m["kind"], []).append(m)
    return out


def test_daily_series_states_cycles_trend_and_persistence():
    rep = onceover.profile(_issue_series(), target="sales", hints={"time": "date"})
    kinds = _by_kind(rep)
    periods = {m["cycle"]: m for m in kinds.get("cycle", [])}
    assert set(periods) == {"weekly", "yearly"}
    # The weekly term 4 sin(2 pi t / 7) from Monday 2024-01-01 peaks
    # on Tuesday or Wednesday and bottoms on Saturday or Sunday.
    assert periods["weekly"]["highest"] in {"Tuesday", "Wednesday"}
    assert periods["weekly"]["lowest"] in {"Saturday", "Sunday"}
    assert periods["yearly"]["highest"] in {"March", "April", "May"}
    assert periods["yearly"]["lowest"] in {"September", "October", "November"}
    (trend,) = kinds["trend"]
    assert 5.0 < trend["slope_per_year"] < 10.0
    (persist,) = kinds["persistence"]
    assert 0.45 < persist["autocorrelation"] < 0.75
    brief = rep.to_brief(4000).lower()
    assert "weekly" in brief and "yearly" in brief


def test_noise_without_cycles_states_none():
    for seed in range(4):
        rng = np.random.default_rng(seed)
        e = rng.normal(size=730)
        ar = np.zeros(730)
        for i in range(1, 730):
            ar[i] = 0.8 * ar[i - 1] + e[i]
        dates = pl.date_range(
            pl.date(2024, 1, 1), pl.date(2024, 1, 1) + pl.duration(days=729), "1d", eager=True
        )
        for v in (ar, np.cumsum(e)):
            df = pl.DataFrame({"date": dates, "sales": 100 + v})
            rep = onceover.profile(df, target="sales", hints={"time": "date"})
            assert "cycle" not in _by_kind(rep), seed


def test_hourly_series_states_its_daily_cycle():
    rng = np.random.default_rng(1)
    T = 24 * 60
    t = np.arange(T)
    v = 50 + 5 * np.sin(2 * np.pi * t / 24) + rng.normal(0, 3, T)
    ts = pl.datetime_range(
        pl.datetime(2024, 3, 1),
        pl.datetime(2024, 3, 1) + pl.duration(hours=T - 1),
        "1h",
        eager=True,
    )
    rep = onceover.profile(pl.DataFrame({"ts": ts, "load": v}), target="load", hints={"time": "ts"})
    cycles = _by_kind(rep).get("cycle", [])
    daily = [m for m in cycles if m.get("cycle") == "daily"]
    assert daily and daily[0]["highest"] in {"05:00", "06:00", "07:00"}
