"""Per-seed hinge statistics on kinked_threshold, recomputed in NumPy.

`target_shapes` reports only the hinges it confirms; this script recomputes
the statistics it decides on (validation gain over a line, as a share of
the line's squared error, and the paired z of the hinge over the line, the
line-plus-jump and the cubic) for x0 and x1 of mboostrs' kinked_threshold,
so a write-up can show why a hinge was not confirmed. It mirrors
`crates/onceover-mines/src/shape_questions.rs` (same row halves, same
support rule, same models) without calling onceover.

    python benchmarks/issue482/hinge_diagnostics.py
"""

from __future__ import annotations

import json

import numpy as np

M64 = (1 << 64) - 1


def fit_half(r: int) -> bool:
    z = (r + 0x9E3779B97F4A7C15) & M64
    z = ((z ^ (z >> 30)) * 0xBF58476D1CE4E5B9) & M64
    z = ((z ^ (z >> 27)) * 0x94D049BB133111EB) & M64
    z ^= z >> 31
    return z & 1 == 0


def paired_z(a, b):
    d = a - b
    return float(d.mean() / (d.std(ddof=1) / np.sqrt(d.size)))


def hinge_stats(x, y):
    f = np.array([fit_half(r) for r in range(x.size)])
    xf, yf, xv, yv = x[f], y[f], x[~f], y[~f]
    o = np.sort(xf)
    n = xf.size
    side = max(20, int(np.ceil(0.1 * n)))
    best_h = best_s = None
    for k in range(side - 1, n - side):
        if o[k] == o[k + 1]:
            continue
        c = 0.5 * (o[k] + o[k + 1])
        for kind, col in (("h", np.maximum(0, xf - c)), ("s", (xf > c) * 1.0)):
            X = np.c_[np.ones(n), xf, col]
            b = np.linalg.lstsq(X, yf, rcond=None)[0]
            rss = float(((yf - X @ b) ** 2).sum())
            if kind == "h" and (best_h is None or rss < best_h[1]):
                best_h = (c, rss, b)
            if kind == "s" and (best_s is None or rss < best_s[1]):
                best_s = (c, rss, b)
    ch, _, bh = best_h
    cs, _, bs = best_s
    bl = np.polyfit(xf, yf, 1)
    bc = np.polyfit(xf, yf, 3)
    one = np.ones(xv.size)
    e_line = (yv - np.polyval(bl, xv)) ** 2
    e_hinge = (yv - np.c_[one, xv, np.maximum(0, xv - ch)] @ bh) ** 2
    e_step = (yv - np.c_[one, xv, (xv > cs) * 1.0] @ bs) ** 2
    e_cubic = (yv - np.polyval(bc, xv)) ** 2
    return {
        "cut": round(float(ch), 3),
        "gain_over_line": round(float((e_line.sum() - e_hinge.sum()) / e_line.sum()), 4),
        "z_over_line": round(paired_z(e_line, e_hinge), 2),
        "z_over_step": round(paired_z(e_step, e_hinge), 2),
        "z_over_smooth": round(paired_z(e_cubic, e_hinge), 2),
    }


def main():
    import mboostrs as mb

    rows = []
    for seed in range(20):
        df = mb.datasets.kinked_threshold(seed=seed)
        y = df["y"].to_numpy()
        for col in ("x0", "x1"):
            rows.append({"seed": seed, "column": col, **hinge_stats(df[col].to_numpy(), y)})
    print(json.dumps(rows, indent=1))


if __name__ == "__main__":
    main()
