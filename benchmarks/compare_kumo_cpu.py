"""Compare native Kumo with NVIDIA SDM on a matched held-out CPU scan."""

import argparse
from importlib.metadata import version
import json
from statistics import median
from time import perf_counter

import numpy as np
import pandas as pd
import polars as pl
import sdm
import torch
from onceover_kumo import KumoModel

from kumo_embedded import make_frames


_CONTEXT = 512
_CALIBRATION = 512
_ROWS = 2048
_BATCH = 1024
_SEED = 10
_FEATURES = ["product", "quantity", "discount"]
_ALPHA = 0.01


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("row_order", help="the native sampler's row order, one integer per line")
    parser.add_argument("--checkpoint", help="local Kumo checkpoint override")
    parser.add_argument("--estimators", type=int, default=4)
    parser.add_argument("--runs", type=int, default=3)
    parser.add_argument("--extra-features", type=int, default=0)
    parser.add_argument("--nvidia-threads", type=int)
    parser.add_argument("--nvidia-batch", type=int, default=1, help="0 batches as many estimators as possible")
    args = parser.parse_args()
    if not 1 <= args.estimators <= 16 or args.runs < 1 or args.nvidia_batch < 0:
        parser.error("use 1–16 estimators, a positive run count, and a nonnegative NVIDIA batch size")
    if args.nvidia_threads is not None:
        if args.nvidia_threads < 1:
            parser.error("NVIDIA thread count must be positive")
        torch.set_num_threads(args.nvidia_threads)

    _, invoices, planted = make_frames(_ROWS)
    features = _FEATURES.copy()
    if args.extra_features:
        rng = np.random.default_rng(_SEED)
        extra = [pl.Series(f"noise_{i}", rng.standard_normal(_ROWS)) for i in range(args.extra_features)]
        invoices = invoices.with_columns(extra)
        features.extend(column.name for column in extra)
    order = np.loadtxt(args.row_order, dtype=np.int64)
    if sorted(order) != list(range(_ROWS)):
        parser.error(f"row_order must contain each position from 0 through {_ROWS - 1}")

    start = perf_counter()
    native = KumoModel(model_path=args.checkpoint, device="cpu")
    native_load = perf_counter() - start
    start = perf_counter()
    nvidia = sdm.models.KumoTabular(task="regression", size="small", device="cpu")
    nvidia_load = perf_counter() - start
    print(json.dumps({
        "nvidia_package": version("structured-data-models"),
        "pytorch": torch.__version__,
        "nvidia_threads": torch.get_num_threads(),
        "nvidia_batch": args.nvidia_batch,
        "estimators": args.estimators,
        "native_load_seconds": native_load,
        "nvidia_load_seconds": nvidia_load,
    }), flush=True)

    # Give SDM the tensor input its API accepts before the timed scan.
    ordered = pd.DataFrame(invoices.to_dict(as_series=False)).iloc[order].reset_index(drop=True)
    table = sdm.TableTensor.from_pandas(ordered, stypes=sdm.infer_stypes(ordered), device="cpu")
    x = table.drop_columns("total")
    y = table["total"]
    actual = ordered["total"].to_numpy()[_CONTEXT:]
    scoring_ids = order[_CONTEXT + _CALIBRATION:]
    expected_ids = set(scoring_ids)

    def run_native():
        scores = native.anomalies(
            invoices, target="total", features=features, alpha=_ALPHA, seed=_SEED,
            num_estimators=args.estimators,
        )
        assert set(scores["__row"]) == expected_ids, "row split differs from the native sampler"
        return set(scores.filter("is_anomaly")["__row"])

    def run_nvidia():
        phase_start = perf_counter()
        nvidia.fit(
            x[:_CONTEXT], y[:_CONTEXT], num_estimators=args.estimators,
            estimator_batch_size=args.nvidia_batch or None,
            generator=torch.Generator(device="cpu").manual_seed(_SEED),
        )
        fit_seconds = perf_counter() - phase_start
        phase_start = perf_counter()
        bounds = []
        for start in range(_CONTEXT, _ROWS, _BATCH):
            quantiles = nvidia.predict(x[start:start + _BATCH]).numerical
            assert quantiles.shape[-1] == 999, quantiles.shape
            bounds.append(quantiles[..., [49, 949]].cpu().numpy())
        print(f"sdm fit {fit_seconds:.3f}s queries {perf_counter()-phase_start:.3f}s", flush=True)
        intervals = np.concatenate(bounds)
        scores = np.maximum(np.maximum(intervals[:, 0] - actual, actual - intervals[:, 1]), 0)
        null = np.sort(scores[:_CALIBRATION])
        larger = len(null) - np.searchsorted(null, scores[_CALIBRATION:], side="left")
        nvidia.clear()
        return set(scoring_ids[(larger + 1) / (len(null) + 1) <= _ALPHA])

    def time_run(name, operation, *, warmup=False):
        start = perf_counter()
        flagged = operation()
        seconds = perf_counter() - start
        print(json.dumps({
            "run": name, "warmup": warmup, "seconds": seconds,
            "planted_flagged": len(flagged & planted), "other_flags": len(flagged - planted),
        }), flush=True)
        return seconds

    operations = [("native", run_native), ("nvidia", run_nvidia)]
    times = {name: [] for name, _ in operations}
    for name, operation in operations:
        time_run(name, operation, warmup=True)
    for round_index in range(args.runs):
        for name, operation in operations[::(1 if round_index % 2 == 0 else -1)]:
            times[name].append(time_run(name, operation))
    medians = {name: median(samples) for name, samples in times.items()}
    print(json.dumps({"samples": times, "medians": medians, "native_speedup": medians["nvidia"] / medians["native"]}, indent=2))


if __name__ == "__main__":
    main()
