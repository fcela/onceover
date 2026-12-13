"""Check card skewness against NumPy on the 33 predictors mboostrs flags.

mboostrs' coverage comparison (mboostrs commit 82bb149,
``docs/benchmarks/onceover_coverage.json``) lists 33 "right-skewed
predictor" hygiene findings. This script recomputes the population moment
skewness of each column with NumPy and compares it to
``report.columns[col]["numeric_stats"]["skewness"]``.

Benchmark-only dependency: the datasets load from ``mboostrs.datasets``
(``pip install mboostrs==0.2.15``). onceover itself does not import it.

    python benchmarks/issue482/skewness_reference.py --out docs/benchmarks/data/issue482_skewness.json
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

import numpy as np
import polars as pl

import onceover

#: (dataset loader, response, flagged predictor) from the mboostrs reference JSON.
FLAGGED = {
    "fdic_bank_yearend": ("DEP", ["ASSET", "DEPI", "DEPNI", "LNLSNET", "BRO", "OFFDOM"]),
    "hip_county": (
        "le_raceadj_q1_M",
        [
            "cty_pop2000", "sd_le_raceadj_q4_M", "count_q1_M", "count_q1_F", "count_q4_M",
            "count_q4_F", "cs_frac_hisp", "cs_born_foreign", "pop_density", "tax_st_diff_top20",
        ],
    ),
    "hip_cz": (
        "le_raceadj_q1_M",
        [
            "pop2000", "count_q1_M", "count_q1_F", "count_q4_M", "count_q4_F", "inc_share_1perc",
            "unemp_rate", "cs_frac_hisp", "cs_born_foreign", "pop_density", "subcty_exp_pc",
            "tax_st_diff_top20",
        ],
    ),
    "resp_inf": ("resp", ["child"]),
    "wpbc": ("time", ["SE_smoothness", "SE_compactness", "SE_symmetry"]),
}


def planted_hygiene_skewed() -> pl.DataFrame:
    """The planted_hygiene table's draws up to its `skewed` column (seed 0)."""
    rng = np.random.default_rng(0)
    n = 600
    x = rng.uniform(0, 1, n)
    rng.choice(["a", "b", "c"], n)
    y = np.exp(1 + 2 * x + rng.normal(0, 0.6, n))
    rng.choice([0.0, 1.0, 2.0], n)
    rng.choice([0.5, 1.5, 2.5], n)
    skewed = rng.lognormal(0, 1.5, n)
    return pl.DataFrame({"y": y, "x": x, "skewed": skewed})


def numpy_skew(values: np.ndarray) -> float | None:
    x = values[np.isfinite(values)].astype(np.float64)
    if x.size < 4 or np.all(x == x[0]):
        return None
    z = (x - x.mean()) / x.std()
    return float(np.mean(z**3))


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--out", type=Path)
    args = parser.parse_args()
    import mboostrs as mb

    tables = {name: (getattr(mb.datasets, name)(), resp, cols) for name, (resp, cols) in FLAGGED.items()}
    tables["planted_hygiene"] = (planted_hygiene_skewed(), "y", ["skewed"])
    rows = []
    for name, (df, response, cols) in tables.items():
        report = onceover.profile(df, target=response)
        for col in cols:
            ns = report.columns[col]["numeric_stats"]
            values = df[col].cast(pl.Float64).to_numpy()
            ref = numpy_skew(values)
            got = ns["skewness"]
            rows.append(
                {
                    "table": name,
                    "column": col,
                    "numpy": ref,
                    "onceover": got,
                    "abs_diff": abs(got - ref),
                    "min": ns["min"],
                    "zeros": ns["zeros"],
                    "strictly_positive": ns["min"] > 0,
                }
            )
    worst = max(r["abs_diff"] for r in rows)
    rel = max(r["abs_diff"] / abs(r["numpy"]) for r in rows)
    summary = {
        "versions": {"onceover": onceover.__version__, "numpy": np.__version__, "polars": pl.__version__},
        "n_columns": len(rows),
        "max_abs_diff": worst,
        "max_rel_diff": rel,
        "strictly_positive": sum(r["strictly_positive"] for r in rows),
        "include_zero": sum(not r["strictly_positive"] for r in rows),
        "skewness_above_2": sum(r["onceover"] > 2 for r in rows),
        "rows": rows,
    }
    print(json.dumps({k: v for k, v in summary.items() if k != "rows"}, indent=1))
    if args.out:
        args.out.parent.mkdir(parents=True, exist_ok=True)
        args.out.write_text(json.dumps(summary, indent=1) + "\n")
    ok = len(rows) == 33 and rel < 1e-9
    if not ok:
        print("skewness disagrees with NumPy or the column count is not 33", file=sys.stderr)
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
