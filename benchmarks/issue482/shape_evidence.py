"""Planted signals, negative controls, sensitivity and cost for issue #482.

Measures, with the installed onceover:

- the acceptance fixtures (planted_step, planted_labels, the seed-482
  clean hinge): what `profile(df, target="y")` reports for each;
- sensitivity of `hinge_shape` on mboostrs' `kinked_threshold` generator
  (true hinges on x0 and x1, a smooth sine on x2, noise on x3..x6), seeds
  0..19, with the noiseless `y_signal` column dropped;
- false positives of `hinge_shape`, `unordered_levels` and target-only
  `step_discontinuity` on negative controls over seeds 0..19 and on wide
  noise frames;
- whether each confirmed statement is in the 4,000-character digest;
- the elapsed time of the `target_shapes` and `discontinuities` passes.

`kinked_threshold` comes from `mboostrs.datasets` (benchmark-only
dependency, `pip install mboostrs==0.2.15`); the section is skipped when
mboostrs is absent. Run it against a base build too: absent forms count
as zero.

    python benchmarks/issue482/shape_evidence.py --out head.json
"""

from __future__ import annotations

import argparse
import json
import sys
import time
from pathlib import Path

import numpy as np
import polars as pl

import onceover

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tests"))
from test_target_shape_questions import clean_hinge, planted_tables  # noqa: E402

SEEDS = range(20)


def statements(report, target="y"):
    """(kind, inputs) for every hinge, level, step-shape and jump statement."""
    out = []
    for f in report.select(target=target):
        form = f["specification"].get("form")
        if f["type"] == "step_discontinuity":
            out.append(("jump", tuple(f["subject"]["inputs"]), f))
        elif form in ("hinge_shape", "unordered_levels", "step_shape"):
            out.append((form, tuple(f["subject"]["inputs"]), f))
    return out


def profile(df, **kw):
    report = onceover.profile(df, target="y", timing=True, **kw)
    cov = report.coverage
    ms = {k: cov.get(k, {}).get("elapsed_ms") for k in ("target_shapes", "discontinuities")}
    return report, ms


def in_digest(report, f, chars=4_000):
    return f["id"] in report.to_digest(chars)


def fixtures():
    labels, step = planted_tables()
    rows = {}
    for name, df in {"planted_step": step, "planted_labels": labels, "clean_hinge": clean_hinge()}.items():
        report, ms = profile(df)
        found = []
        for kind, inputs, f in statements(report):
            m = f["evidence"][0]["metrics"]
            keep = {
                k: m[k]
                for k in (
                    "step_at", "threshold", "jump", "z", "cut", "slope_left", "slope_right",
                    "validation_gain_over_line", "z_over_line", "z_over_step", "z_over_smooth",
                    "n_levels", "adjacency_ratio", "validation_gain_over_mean", "z_signal",
                    "z_over_ordered", "z_bar",
                )
                if k in m
            }
            found.append({"kind": kind, "inputs": list(inputs), "in_4k_digest": in_digest(report, f), **keep})
        rows[name] = {
            "statements": found,
            "target_shapes_coverage": report.coverage["target_shapes"]["detail"],
            "discontinuities_coverage": report.coverage["discontinuities"]["detail"],
            "elapsed_ms": ms,
        }
    return rows


def kinked():
    try:
        import mboostrs as mb
    except ImportError:
        return {"skipped": "mboostrs not installed"}
    hits = {f"x{i}": 0 for i in range(7)}
    ambiguous = {f"x{i}": 0 for i in range(7)}
    cuts = {"x0": [], "x1": []}
    for seed in SEEDS:
        df = mb.datasets.kinked_threshold(seed=seed).drop("y_signal")
        report, _ = profile(df)
        for kind, inputs, f in statements(report):
            if kind == "hinge_shape":
                hits[inputs[0]] += 1
                if inputs[0] in cuts:
                    m = f["evidence"][0]["metrics"]
                    cuts[inputs[0]].append([m["cut"], m["slope_left"], m["slope_right"]])
        detail = report.coverage["target_shapes"]["detail"]
        if "ambiguous and not reported" in detail and ": " in detail.split("ambiguous and not reported")[1]:
            tail = detail.split("ambiguous and not reported (a jump or a smooth curve fits as well): ")
            if len(tail) > 1:
                for name in tail[1].split(";")[0].split(", "):
                    if name in ambiguous:
                        ambiguous[name] += 1
    # The same generator at larger sizes: how sensitivity grows with n.
    by_n = {}
    for n in (600, 2400, 6000):
        reported = {"x0": 0, "x1": 0, "other": 0}
        for seed in SEEDS:
            df = mb.datasets.kinked_threshold(n=n, seed=seed).drop("y_signal")
            report, _ = profile(df)
            for kind, inputs, _ in statements(report):
                if kind == "hinge_shape":
                    key = inputs[0] if inputs[0] in ("x0", "x1") else "other"
                    reported[key] += 1
        by_n[n] = reported
    return {
        "seeds": len(SEEDS),
        "hinge_reported": hits,
        "hinge_ambiguous": ambiguous,
        "x0_x1_cut_slopes": cuts,
        "hinge_reported_by_n": by_n,
    }


def negatives():
    gens = {
        "line": lambda rng, x: 2 * x + rng.normal(0, 0.15, x.size),
        "square": lambda rng, x: 3 * x**2 + rng.normal(0, 0.15, x.size),
        "sine": lambda rng, x: np.sin(6 * x) + rng.normal(0, 0.15, x.size),
        "steep_logistic": lambda rng, x: 2 / (1 + np.exp(-(x - 0.5) / 0.02)) + rng.normal(0, 0.15, x.size),
        "shuffled_hinge": lambda rng, x: rng.permutation(x + 5 * np.maximum(0, x - 0.4) + rng.normal(0, 0.15, x.size)),
    }
    counts = {}
    for name, gen in gens.items():
        c = {"hinge_shape": 0, "unordered_levels": 0, "jump": 0, "step_shape": 0}
        for seed in SEEDS:
            rng = np.random.default_rng(seed)
            x = rng.uniform(0, 1, 1200)
            report, _ = profile(pl.DataFrame({"x": x, "y": gen(rng, x)}))
            for kind, _, _ in statements(report):
                c[kind] += 1
        counts[name] = c
    # Integer predictors: ordered counts, a smooth count effect, sparse ids.
    for name in ("ordered_counts", "sparse_ids", "constant_response"):
        c = {"hinge_shape": 0, "unordered_levels": 0, "jump": 0, "step_shape": 0}
        for seed in SEEDS:
            rng = np.random.default_rng(seed)
            n = 1000
            if name == "ordered_counts":
                k = rng.integers(0, 30, n)
                df = pl.DataFrame({"k": k, "y": np.sin(k / 5) + rng.normal(0, 0.3, n)})
            elif name == "sparse_ids":
                ids = rng.permutation(n) * 7
                df = pl.DataFrame({"id": ids, "y": rng.normal(0, 1, n)})
            else:
                df = pl.DataFrame({"x": rng.uniform(0, 1, n), "y": np.full(n, 2.0)})
            report, _ = profile(df)
            for kind, _, _ in statements(report):
                c[kind] += 1
        counts[name] = c
    return counts


def wide():
    out = {"frames": 0, "predictors_per_frame": 50, "hinge_shape": 0, "unordered_levels": 0, "jump": 0, "elapsed_ms": []}
    for seed in range(10):
        rng = np.random.default_rng(1000 + seed)
        n = 2000
        cols = {f"u{i}": rng.uniform(0, 1, n) for i in range(25)}
        cols.update({f"k{i}": rng.integers(0, 40, n) for i in range(25)})
        cols["y"] = rng.normal(0, 1, n)
        report, ms = profile(pl.DataFrame(cols))
        out["frames"] += 1
        out["elapsed_ms"].append(ms)
        for kind, _, _ in statements(report):
            if kind in out:
                out[kind] += 1
    return out


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    t0 = time.perf_counter()
    payload = {
        "versions": {"onceover": onceover.__version__, "numpy": np.__version__, "polars": pl.__version__},
        "fixtures": fixtures(),
        "kinked_threshold": kinked(),
        "negative_controls": negatives(),
        "wide_noise": wide(),
    }
    payload["seconds"] = time.perf_counter() - t0
    args.out.write_text(json.dumps(payload, indent=1, default=float) + "\n")
    print(json.dumps({k: payload[k] for k in ("kinked_threshold", "negative_controls", "wide_noise")}, indent=1, default=float))
    return 0


if __name__ == "__main__":
    sys.exit(main())
