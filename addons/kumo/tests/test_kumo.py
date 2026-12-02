import hashlib
import os

import polars as pl
import pytest
from polars.testing import assert_frame_equal

from onceover_kumo import KumoModel
from onceover_kumo import _checkpoint


def test_checkpoint_uses_configured_mirror_and_reuses_prepared_weights(monkeypatch, tmp_path):
    import huggingface_hub
    import huggingface_hub.constants

    requests = []
    source = tmp_path / "regressor.pt"
    source.write_bytes(b"checkpoint")

    def download(**options):
        requests.append(options)
        return source

    def convert(checkpoint, output):
        assert checkpoint.read() == b"checkpoint"
        output.write_bytes(b"weights")

    monkeypatch.setattr(huggingface_hub, "hf_hub_download", download)
    monkeypatch.setattr(huggingface_hub.constants, "HF_HOME", str(tmp_path / "hub"))
    monkeypatch.setattr(_checkpoint, "_SHA256", hashlib.sha256(b"checkpoint").hexdigest())
    monkeypatch.setattr(_checkpoint, "_write_safetensors", convert)
    monkeypatch.setenv("HF_ENDPOINT", "https://mirror.example")
    monkeypatch.delenv("HF_TOKEN", raising=False)

    cache = _checkpoint.checkpoint_path()
    assert (cache / "model.safetensors").read_bytes() == b"weights"
    assert (cache / "config.json").is_file()
    assert _checkpoint.checkpoint_path() == cache
    assert requests == [{
        "repo_id": _checkpoint._REPO,
        "filename": _checkpoint._WEIGHTS,
        "revision": _checkpoint._REVISION,
        "endpoint": "https://mirror.example",
        "token": False,
    }]


def test_local_checkpoint_avoids_hub_and_validates_the_file_with_a_warm_cache(monkeypatch, tmp_path):
    import huggingface_hub
    import huggingface_hub.constants

    source = tmp_path / "regressor.pt"
    source.write_bytes(b"offline checkpoint")

    def download(**_options):
        pytest.fail("Local checkpoint preparation tried to download weights")

    def convert(checkpoint, output):
        output.write_bytes(checkpoint.read())

    monkeypatch.setattr(huggingface_hub, "hf_hub_download", download)
    monkeypatch.setattr(huggingface_hub.constants, "HF_HOME", str(tmp_path / "hub"))
    monkeypatch.setattr(_checkpoint, "_SHA256", hashlib.sha256(b"offline checkpoint").hexdigest())
    monkeypatch.setattr(_checkpoint, "_write_safetensors", convert)

    cache = _checkpoint.checkpoint_path(local_file=source)
    assert (cache / "model.safetensors").read_bytes() == b"offline checkpoint"
    assert _checkpoint.checkpoint_path() == cache
    source.write_bytes(b"incomplete download")
    with pytest.raises(ValueError, match="Checkpoint does not match"):
        KumoModel(model_path=source, device="cpu")


def test_reports_missing_checkpoint(tmp_path):
    with pytest.raises(ValueError):
        KumoModel(tmp_path / "missing")


def test_scores_held_out_rows_and_preserves_source_positions():
    checkpoint = os.environ.get("ONCEOVER_KUMO_MODEL")
    if checkpoint is None and os.environ.get("ONCEOVER_KUMO_TEST_LIVE") != "1":
        pytest.skip("set ONCEOVER_KUMO_TEST_LIVE=1 on a supported GPU host")
    device = os.environ.get("ONCEOVER_KUMO_TEST_DEVICE", "auto")
    model = KumoModel(checkpoint, device=device, kernel_pack=os.environ.get("ONCEOVER_KUMO_KERNEL_PACK"))
    if device != "auto":
        assert model.device == device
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
