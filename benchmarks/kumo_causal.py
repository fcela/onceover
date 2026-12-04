"""Benchmark Kumo causal graph discovery on synthetic ground-truth SCMs and negative controls."""

import argparse
import json
import math
import platform
import random
import time

import polars as pl


def make_suite(n_rows: int, seed: int = 20261204):
    rng = random.Random(seed)
    suite = []

    def gauss(mu=0.0, sigma=1.0):
        return [rng.gauss(mu, sigma) for _ in range(n_rows)]

    def unif(lo=-1.0, hi=1.0):
        return [rng.uniform(lo, hi) for _ in range(n_rows)]

    # 1. Empty graph (negative control)
    suite.append((
        "empty_5",
        pl.DataFrame({
            "A": gauss(),
            "B": unif(-2, 2),
            "C": [rng.expovariate(1.0) for _ in range(n_rows)],
            "D": gauss(5.0, 2.0),
            "E": gauss(),
        }),
        set(),
        set(),
    ))

    # 2. Linear Gaussian chain (exact CPDAG: 2 undirected edges, 0 directed)
    a = gauss()
    b = [1.2 * x + rng.gauss(0, 0.5) for x in a]
    c = [-1.0 * x + rng.gauss(0, 0.5) for x in b]
    suite.append(("chain_lin_gauss", pl.DataFrame({"A": a, "B": b, "C": c}), set(), {frozenset(("A", "B")), frozenset(("B", "C"))}))

    # 3. Nonlinear chain: A -> B -> C
    a = gauss()
    b = [math.sin(1.5 * x) + rng.gauss(0, 0.25) for x in a]
    c = [0.8 * x * x + rng.gauss(0, 0.25) for x in b]
    suite.append(("chain_nonlin", pl.DataFrame({"A": a, "B": b, "C": c}), {("A", "B"), ("B", "C")}, set()))

    # 4. Nonlinear fork: A <- B -> C
    b = gauss()
    a = [2.0 * math.tanh(1.5 * x) + rng.gauss(0, 0.3) for x in b]
    c = [0.7 * x * x + rng.gauss(0, 0.3) for x in b]
    suite.append(("fork_nonlin", pl.DataFrame({"A": a, "B": b, "C": c}), {("B", "A"), ("B", "C")}, set()))

    # 5. Linear collider: A -> B <- C
    a, c = gauss(), gauss()
    b = [1.1 * xa - 1.1 * xc + rng.gauss(0, 0.4) for xa, xc in zip(a, c)]
    suite.append(("collider_lin", pl.DataFrame({"A": a, "B": b, "C": c}), {("A", "B"), ("C", "B")}, set()))

    # 6. Multiplicative interaction collider: B = 1.2 * A * C + eps
    a, c = gauss(), gauss()
    b = [1.2 * xa * xc + rng.gauss(0, 0.4) for xa, xc in zip(a, c)]
    suite.append(("collider_prod", pl.DataFrame({"A": a, "B": b, "C": c}), {("A", "B"), ("C", "B")}, set()))

    # 7. Diamond with 8% MCAR missingness
    a = gauss()
    b = [math.sin(1.5 * x) + rng.gauss(0, 0.3) for x in a]
    c = [0.6 * x * x + rng.gauss(0, 0.3) for x in a]
    d = [1.2 * xb - 1.0 * xc + rng.gauss(0, 0.3) for xb, xc in zip(b, c)]
    suite.append((
        "diamond_8pct_null",
        pl.DataFrame({
            "A": [None if rng.random() < 0.08 else v for v in a],
            "B": [None if rng.random() < 0.08 else v for v in b],
            "C": [None if rng.random() < 0.08 else v for v in c],
            "D": [None if rng.random() < 0.08 else v for v in d],
        }),
        {("A", "B"), ("A", "C"), ("B", "D"), ("C", "D")},
        set(),
    ))

    # 8. Nonlinear latent confounder: X <- U -> Y (U unobserved; should stay undirected)
    u = gauss()
    x = [math.sin(1.5 * v) + rng.gauss(0, 0.25) for v in u]
    y = [0.7 * v * v + rng.gauss(0, 0.25) for v in u]
    suite.append(("latent_confounder", pl.DataFrame({"X": x, "Y": y}), set(), {frozenset(("X", "Y"))}))

    # 9. 6-node mixed DAG + 2 pure noise distractors
    x1 = gauss()
    x2 = unif(-2, 2)
    x3 = [0.8 * a * a + 0.7 * b + rng.gauss(0, 0.3) for a, b in zip(x1, x2)]
    x4 = [math.tanh(1.5 * v) + rng.gauss(0, 0.25) for v in x3]
    x5 = [0.5 * a * b + rng.gauss(0, 0.3) for a, b in zip(x2, x3)]
    x6 = [1.0 * a - 0.8 * b + rng.gauss(0, 0.3) for a, b in zip(x4, x5)]
    n1, n2 = gauss(), unif(-1, 1)
    suite.append((
        "dag_6_plus_2noise",
        pl.DataFrame({"X1": x1, "X2": x2, "X3": x3, "X4": x4, "X5": x5, "X6": x6, "N1": n1, "N2": n2}),
        {("X1", "X3"), ("X2", "X3"), ("X3", "X4"), ("X2", "X5"), ("X3", "X5"), ("X4", "X6"), ("X5", "X6")},
        set(),
    ))

    return suite


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("checkpoint", nargs="?", help="local Paddock checkpoint override")
    parser.add_argument("--device", choices=("auto", "cpu", "metal", "cuda"), default="auto")
    parser.add_argument("--rows", type=int, default=768)
    parser.add_argument("--estimators", type=int, default=2)
    args = parser.parse_args()

    from onceover_kumo import KumoModel

    t_load = time.perf_counter()
    model = KumoModel(args.checkpoint, device=args.device)
    load_seconds = time.perf_counter() - t_load

    records = []
    for name, df, expected_dir, expected_undir in make_suite(args.rows):
        graph = model.discover_causal_graph(df, num_estimators=args.estimators, max_rows=args.rows, seed=0)
        got_dir = set(graph.directed_edges())
        got_undir = {frozenset(e) for e in graph.undirected_edges()}
        exp_skel = {frozenset(e) for e in expected_dir} | expected_undir
        got_skel = {frozenset(e) for e in got_dir} | got_undir

        skel_tp = len(exp_skel & got_skel)
        skel_fp = len(got_skel - exp_skel)
        skel_fn = len(exp_skel - got_skel)
        dir_correct = len(got_dir & expected_dir)
        dir_reversed = len({(v, u) for (u, v) in got_dir if (v, u) in expected_dir})
        dir_spurious = len(got_dir - expected_dir) - dir_reversed
        exact_match = (got_dir == expected_dir) and (got_undir == expected_undir)

        records.append({
            "case": name,
            "columns": df.width,
            "exact_match": exact_match,
            "skeleton_tp": skel_tp,
            "skeleton_expected": len(exp_skel),
            "skeleton_fp": skel_fp,
            "skeleton_fn": skel_fn,
            "directed_correct": dir_correct,
            "directed_reversed": dir_reversed,
            "directed_spurious": dir_spurious,
            "undirected_count": len(got_undir),
            "kumo_fits": graph.coverage["kumo_fits"],
            "elapsed_seconds": graph.coverage["elapsed_seconds"],
        })

    print(json.dumps({
        "system": platform.platform(),
        "device": model.device,
        "rows": args.rows,
        "estimators": args.estimators,
        "model_load_seconds": round(load_seconds, 4),
        "cases_exact_match": sum(1 for r in records if r["exact_match"]),
        "cases_total": len(records),
        "total_skeleton_fp": sum(r["skeleton_fp"] for r in records),
        "total_directed_reversed": sum(r["directed_reversed"] for r in records),
        "results": records,
    }, indent=2))


if __name__ == "__main__":
    main()
