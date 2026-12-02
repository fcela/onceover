import os

import polars as pl
import pytest
from polars.testing import assert_frame_equal

from onceover_kumo import KumoModel


def test_reports_missing_checkpoint(tmp_path):
    with pytest.raises(ValueError):
        KumoModel(tmp_path / "missing")


def test_scores_held_out_rows_and_preserves_source_positions():
    checkpoint = os.environ.get("ONCEOVER_KUMO_MODEL")
    if checkpoint is None:
        pytest.skip("set ONCEOVER_KUMO_MODEL to a local Kumo regression checkpoint")
    model = KumoModel(checkpoint, kernel_pack=os.environ.get("ONCEOVER_KUMO_KERNEL_PACK"))
    n_rows = 240
    x = [i % 31 for i in range(n_rows)]
    y = [5 * value + i % 3 for i, value in enumerate(x)]
    y[1] = None
    df = pl.DataFrame(
        {
            "x": x,
            "y": y,
            "cat": [None if i % 37 == 0 else str(i % 2) for i in range(n_rows)],
            "unselected": [{"row": i} for i in range(n_rows)],
        },
        schema_overrides={"x": pl.Int16, "y": pl.UInt8},
    ).with_columns(pl.col("cat").cast(pl.Categorical))
    options = {"target": "y", "features": ["x", "cat"], "num_estimators": 1}

    with pytest.raises(ValueError, match="repeats a feature or the target"):
        model.anomalies(df, **(options | {"features": ["x", "y"]}))
    with pytest.raises(ValueError, match="cannot resolve alpha"):
        model.anomalies(df, **options, alpha=0.001)

    first = model.anomalies(df, **options, max_score_rows=31)
    bad_query = df.with_columns(
        pl.when(pl.int_range(pl.len()) == first["__row"][0])
        .then(1e31)
        .otherwise(pl.col("x"))
        .alias("x")
    )
    with pytest.raises(RuntimeError, match="must be finite"):
        model.anomalies(bad_query, **options, max_score_rows=31)
    second = model.anomalies(df, **options, max_score_rows=31)
    assert_frame_equal(first, second)
    assert first.height == first["__row"].n_unique() == 31
    assert 1 not in first["__row"].to_list()
    assert first["observed"].to_list() == [y[i] for i in first["__row"]]
    assert first["score"].is_sorted(descending=True)
    assert (first["predicted_q05"] <= first["predicted_median"]).all()
    assert (first["predicted_median"] <= first["predicted_q95"]).all()
