"""Column cards carry the population moment skewness of their finite values."""

import math

import polars as pl
import pytest

import onceover

np = pytest.importorskip("numpy", reason="planted frames need numpy (not a library dependency)")


def numpy_skew(values):
    x = np.asarray(values, dtype=np.float64)
    x = x[np.isfinite(x)]
    z = (x - x.mean()) / x.std()
    return float(np.mean(z**3))


def stats(df, col, **kw):
    return onceover.profile(df, **kw).columns[col]["numeric_stats"]


def test_skewness_matches_numpy_on_signed_and_offset_data():
    rng = np.random.default_rng(482)
    lognormal = rng.lognormal(0, 1.2, 2_000)
    df = pl.DataFrame(
        {
            "lognormal": lognormal,
            "negated": -lognormal,
            "offset": 1e12 + lognormal,
            "counts": rng.poisson(1.5, 2_000),
            "zeros": np.where(rng.uniform(size=2_000) < 0.4, 0.0, lognormal),
        }
    )
    report = onceover.profile(df)
    for col in df.columns:
        got = report.columns[col]["numeric_stats"]["skewness"]
        x = df[col].cast(pl.Float64).to_numpy()
        # NumPy's direct formula loses digits on 1e12 + x; the
        # differences of the stored values are exact, so they are the
        # reference.
        ref = numpy_skew(x - x[0])
        assert got == pytest.approx(ref, rel=1e-9, abs=1e-12), col
    neg = report.columns["negated"]["numeric_stats"]["skewness"]
    assert neg == pytest.approx(-report.columns["lognormal"]["numeric_stats"]["skewness"])
    # The offset only costs the precision float64 storage of 1e12 + x has.
    off = report.columns["offset"]["numeric_stats"]["skewness"]
    assert off == pytest.approx(report.columns["lognormal"]["numeric_stats"]["skewness"], rel=1e-6)


def test_skewness_ignores_missing_and_nonfinite_values():
    values = [0.0, None, 0.0, float("nan"), 0.0, float("inf"), 1.0] * 10
    ns = stats(pl.DataFrame({"x": values}), "x")
    assert ns["skewness"] == pytest.approx(2 / math.sqrt(3))
    assert ns["zeros"] == 30


@pytest.mark.parametrize(
    "values",
    [
        [3.0] * 50,  # constant
        [1.0, 2.0, 3.0],  # fewer than four values
        [1.0, None, 2.0, float("nan"), 3.0],  # three finite values
        [None] * 10,  # empty after nulls
    ],
)
def test_skewness_is_null_when_undefined(values):
    df = pl.DataFrame({"x": pl.Series(values, dtype=pl.Float64)})
    ns = stats(df, "x")
    assert ns is None or ns["skewness"] is None


def test_skewness_on_sampled_lazy_input_describes_the_profiled_rows():
    rng = np.random.default_rng(7)
    x = rng.exponential(1.0, 200_000)
    report = onceover.profile(pl.LazyFrame({"x": x}), source_row_cap=20_000, sample_seed=3)
    assert report.data["source"]["basis"] == "sampled"
    card = report.columns["x"]
    assert card["n"] == report.data["source"]["rows_profiled"]
    got = card["numeric_stats"]["skewness"]
    assert got is not None and math.isfinite(got)
    # An exponential has skewness 2; a 20,000-row sample's estimate has a
    # standard error near 0.05.
    assert got == pytest.approx(2.0, abs=0.3)
    assert got != pytest.approx(numpy_skew(x), rel=1e-9)


def test_existing_card_statistics_are_unchanged():
    df = pl.DataFrame({"x": [0.0, 1.0, 2.0, 3.0, 10.0, -1.0]})
    ns = stats(df, "x")
    assert ns["min"] == -1.0 and ns["max"] == 10.0
    assert ns["zeros"] == 1 and ns["negatives"] == 1
    assert ns["mean"] == pytest.approx(np.mean(df["x"].to_numpy()))
    assert ns["std"] == pytest.approx(np.std(df["x"].to_numpy()))
