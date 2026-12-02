"""Measure in-process Kumo startup and warm scoring against planted departures."""

import argparse
import json
import platform
import random
import statistics
import time

import polars as pl


def make_frames(n_rows: int):
    rng = random.Random(20261201)
    product = [rng.choice(["basic", "standard", "premium"]) for _ in range(n_rows)]
    quantity = [rng.randint(1, 20) for _ in range(n_rows)]
    discount = [rng.choice([0.0, 0.1, 0.2]) for _ in range(n_rows)]
    unit_price = {"basic": 5, "standard": 8, "premium": 12}
    actual = [
        10 + unit_price[p] * q * (1 - d) + rng.gauss(0, 1)
        for p, q, d in zip(product, quantity, discount)
    ]
    planted = actual.copy()
    candidates = [i for i, y in enumerate(actual) if 65 < y < 185]
    truth = set(rng.sample(candidates, k=max(1, n_rows // 100)))
    for i in sorted(truth):
        planted[i] += 45 if i % 2 else -45
    clean_frame = pl.DataFrame(
        {"product": product, "quantity": quantity, "discount": discount, "total": actual}
    )
    return clean_frame, clean_frame.with_columns(pl.Series("total", planted)), truth


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("checkpoint", nargs="?", help="local Paddock checkpoint override")
    parser.add_argument("--kernel-pack")
    parser.add_argument("--gpu", type=int, default=0)
    parser.add_argument("--device", choices=("auto", "cpu", "metal", "cuda"), default="auto")
    parser.add_argument("--rows", type=int, default=2048)
    parser.add_argument("--runs", type=int, default=5)
    parser.add_argument("--estimators", type=int, default=4)
    args = parser.parse_args()
    if args.rows < 76 or args.runs < 1 or not 1 <= args.estimators <= 16:
        parser.error("use at least 76 rows, at least one warm run, and 1–16 estimators")

    clean, planted, truth = make_frames(args.rows)
    start = time.perf_counter()
    from onceover_kumo import KumoModel

    import_seconds = time.perf_counter() - start
    start = time.perf_counter()
    model = KumoModel(args.checkpoint, kernel_pack=args.kernel_pack, gpu=args.gpu, device=args.device)
    load_seconds = time.perf_counter() - start
    options = {
        "target": "total",
        "features": ["product", "quantity", "discount"],
        "num_estimators": args.estimators,
        "seed": 10,
        "alpha": 0.01 if args.rows >= 400 else 0.05,
    }

    start = time.perf_counter()
    scores = model.anomalies(planted, **options)
    first_scoring_seconds = time.perf_counter() - start
    warm_seconds = []
    for _ in range(args.runs):
        start = time.perf_counter()
        scores = model.anomalies(planted, **options)
        warm_seconds.append(time.perf_counter() - start)
    clean_scores = model.anomalies(clean, **options)
    scored_truth = truth.intersection(scores["__row"].to_list())
    flagged = set(scores.filter("is_anomaly")["__row"].to_list())

    warm_median = statistics.median(warm_seconds)
    print(json.dumps({
        "system": platform.platform(),
        "device": model.device,
        "rows": args.rows,
        "estimators": args.estimators,
        "alpha": options["alpha"],
        "addon_import_seconds": import_seconds,
        "model_load_seconds": load_seconds,
        "first_scoring_seconds": first_scoring_seconds,
        "warm_scoring_seconds": warm_seconds,
        "median_warm_scoring_seconds": warm_median,
        "median_warm_scored_rows_per_second": scores.height / warm_median,
        "rows_scored": scores.height,
        "planted_rows": len(truth),
        "planted_rows_scored": len(scored_truth),
        "planted_rows_flagged": len(scored_truth & flagged),
        "other_rows_flagged": len(flagged - scored_truth),
        "clean_rows_flagged": clean_scores.filter("is_anomaly").height,
    }, indent=2))


if __name__ == "__main__":
    main()
