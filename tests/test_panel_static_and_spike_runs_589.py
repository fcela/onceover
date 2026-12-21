"""Regression tests for entity-constant suppression and panel spike merging (#589)."""

import datetime as dt

import polars as pl

import onceover


def _panel_with_static_and_unit_break():
    base = dt.date(2025, 1, 1)
    rows = []
    for i in range(24):
        feed = "b" if i < 7 else "a"
        vol = 1500 + i * 180
        tt = -28.0 if i % 5 == 0 else (-18.0 if i % 2 == 0 else 2.0)
        rk = round(vol * (0.04 if tt > 0 else 0.06), 1)
        for d in range(180):
            dd = base + dt.timedelta(days=d)
            y = 150.0 + ((i * 7 + d * 3) % 11) - 5.0
            if feed == "b" and 60 <= d <= 75:  # 16-day 3.6x unit break on feed='b'
                y *= 3.6
            rows.append({
                "entity": f"E{i:02d}",
                "date": dd,
                "feed": feed,
                "vol": vol,
                "target_temp": tt,
                "rated_kw": rk,
                "energy": y,
            })
    return pl.DataFrame(rows)


def test_entity_constant_columns_do_not_produce_temporal_regimes_or_breaks():
    df = _panel_with_static_and_unit_break()
    report = onceover.profile(df, target="energy", hints={"time": "date", "entity": "entity"})
    claims = [f["claim"] for f in report.data["findings"]]
    for static_col in ("vol", "target_temp", "rated_kw"):
        assert not any(
            c.startswith(f"{static_col} follows ") and "regimes along date" in c
            for c in claims
        ), f"spurious temporal regime finding for entity-constant column {static_col}"
        assert not any(
            c.startswith(f"{static_col} spikes between") or c.startswith(f"{static_col} level shifts")
            for c in claims
        ), f"spurious break finding for entity-constant column {static_col}"
    assert "entity-constant numeric column(s)" in report.coverage["ordered_partitions"]["detail"]


def test_panel_multi_day_subgroup_spike_merges_and_surfaces_in_brief():
    df = _panel_with_static_and_unit_break()
    report = onceover.profile(df, target="energy", hints={"time": "date", "entity": "entity"})
    spike_claims = [
        f["claim"]
        for f in report.data["findings"]
        if f["claim"].startswith("energy spikes between ")
    ]
    assert len(spike_claims) == 1, f"expected 1 merged spike, got {spike_claims}"
    assert "2025-03-02 and 2025-03-17" in spike_claims[0]
    brief = report.to_brief(2500)
    assert "2025-03-02" in brief and "2025-03-17" in brief
