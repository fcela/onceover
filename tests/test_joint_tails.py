"""Extremes that coincide more often than the correlation implies (#538)."""

import json

import polars as pl
import pytest

import onceover

np = pytest.importorskip("numpy", reason="the generated frames need numpy")


def _tails(rep):
    return [
        f
        for f in json.loads(rep.to_json())["findings"]
        if f["evidence"][0]["method"]["detector"] == "joint_tails"
    ]


def _pair(rng, n, rho):
    chol = np.linalg.cholesky([[1, rho], [rho, 1]])
    return rng.standard_normal((n, 2)) @ chol.T


def test_t_copula_tails_are_stated_against_the_gaussian_benchmark():
    rng = np.random.default_rng(7)
    n = 30000
    z = _pair(rng, n, 0.3)
    t = z / np.sqrt(rng.chisquare(3, n) / 3)[:, None]
    df = pl.DataFrame({"loss_a": t[:, 0], "loss_b": t[:, 1]})
    rep = onceover.profile(df, target="loss_b")
    (f,) = _tails(rep)
    m = f["evidence"][0]["metrics"]
    assert m["level"] == 0.01
    assert m["joint_rows"] == 78
    assert 0.2 < m["conditional_share"] < 0.3
    assert 0.04 < m["gaussian_conditional_share"] < 0.07
    assert "reach their extremes together" in rep.to_digest()


def test_gaussian_dependence_and_unrelated_persistent_series_are_not_stated():
    rng = np.random.default_rng(3)
    n = 30000
    z = _pair(rng, n, 0.3)
    rep = onceover.profile(
        pl.DataFrame({"a": np.exp(z[:, 0]), "b": z[:, 1]}), target="b"
    )
    assert _tails(rep) == []
    e = rng.standard_normal((3000, 2))
    x = np.zeros((3000, 2))
    for i in range(1, 3000):
        x[i] = 0.97 * x[i - 1] + e[i]
    rep = onceover.profile(pl.DataFrame({"a": x[:, 0], "b": x[:, 1]}))
    assert _tails(rep) == []


def test_dependence_measures_book_cell_executes(capsys):
    """The book page reads coefficient evidence from statistical findings.

    Type ``statistical`` also covers ``joint_extremes`` statements,
    whose evidence is corner counts with no ``variables`` key; the
    page's own frame states three of them (each column against
    ``parabola``). Selecting by type alone raised ``KeyError`` and
    broke the Docs workflow on main, so execute the page's code cell
    here, where pull-request CI runs it.
    """
    import json as _json
    from pathlib import Path

    notebook = (
        Path(__file__).resolve().parents[1]
        / "docs" / "book" / "methodology" / "dependence_measures.ipynb"
    )
    cells = _json.loads(notebook.read_text(encoding="utf-8"))["cells"]
    (cell,) = [
        c for c in cells
        if c["cell_type"] == "code" and 'm["variables"]' in "".join(c["source"])
    ]
    namespace = {}
    exec("".join(cell["source"]), namespace)
    lines = capsys.readouterr().out.strip().splitlines()
    assert len(lines) == 6
    assert all("pearson=" in line and "spearman=" in line for line in lines)
    # The frame really does state the wider statistical form, so the
    # cell above is exercising the selection, not avoiding it.
    forms = {
        f.get("specification", {}).get("form")
        for f in namespace["report"].findings
        if f["type"] == "statistical"
    }
    assert "joint_extremes" in forms
