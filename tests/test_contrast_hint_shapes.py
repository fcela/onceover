"""The contrast hint accepts the shapes the guide names (#570)."""

import json

import polars as pl
import pytest

import onceover


def _frame():
    return pl.DataFrame(
        {"day": list(range(40)), "promo": [0, 1] * 20, "sales": [100.0, 140.0] * 20}
    )


@pytest.mark.parametrize(
    "hint", ["promo", ["promo", 1], {"column": "promo", "value": 1}]
)
def test_contrast_shapes_define_the_same_group(hint):
    rep = onceover.profile(_frame(), target="sales", hints={"contrast": hint})
    cov = json.loads(rep.to_json())["coverage"]["group_contrast"]
    assert cov["status"] != "skipped", cov
    assert "20 rows against 20 rest rows" in cov["detail"]


def test_a_bad_contrast_names_the_accepted_shapes():
    with pytest.raises(ValueError, match=r"\[column, value\] pair"):
        onceover.profile(_frame(), hints={"contrast": {"column": "promo", "valu": 1}})
