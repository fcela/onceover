# onceover-kumo

Score numeric values that are unusual given the other fields in their row.
The optional Python wheel embeds Paddock's Kumo Tabular engine and uses
a local regression checkpoint. It runs inference in the Python process.

## Build and use

Build an architecture-specific wheel from this directory and install it
into your environment.

```sh
python -m pip install 'maturin>=1.15,<2'
maturin build --release --locked --out dist
python -m pip install dist/onceover_kumo-*.whl
```

On Apple Silicon, the wheel targets macOS 26 for Paddock's Metal kernels.

Use a directory containing `config.json` and `model.safetensors` from
Paddock's [Kumo model catalog](https://github.com/truespar/paddock/blob/a10f501b67a91f576a696deb96cdc02094f66438/crates/paddock-manager/models.toml).
On Apple Silicon the constructor uses Metal. On supported NVIDIA hardware,
including Linux x86-64, Linux ARM64 (DGX Spark), and Windows x86-64, pass
`kernel_pack=...` with the path to a CUDA kernel library for your hardware.
Build that library from the [pinned Paddock revision](https://github.com/truespar/paddock/tree/a10f501b67a91f576a696deb96cdc02094f66438/packs/cuda).
You can select its device with `gpu=0` (the default). The add-on requires
one of these GPU backends. The base onceover installation supports its usual
five wheel targets, including Intel macOS and CPU-only machines.

```python
from onceover_kumo import KumoModel

model = KumoModel("/models/kumo-tabular-small-regression")
scores = model.anomalies(
    df,
    target="invoice_total",
    features=["product", "quantity", "discount"],
)
flagged = scores.filter("is_anomaly")
```

Keep the `KumoModel` instance to reuse the loaded checkpoint between calls.
The first Metal load compiles Paddock's shaders. The
[Apple M4 benchmark](../../docs/benchmarks/2026-12-01-embedded-kumo.md)
measured 219 seconds for that initial load and 0.24–0.47 seconds in later
processes with cached shaders.
The feature list specifies exactly what may be used to predict the target.
Exclude columns derived from the target or recorded after it. String,
categorical, enum, and boolean features are treated as labels. Cast numeric
codes to strings if their distances have no meaning. Null and non-finite
feature cells are treated as missing. Targets use finite integer or
floating-point values. Cast decimal inputs to floating point to score them.

## What the result measures

The seed determines a uniform sample and split of eligible row positions.
Of those rows, up to half are used as model context and up to a quarter as calibration.
The respective defaults cap those sets at 512 each. The scoring set uses
the remaining rows up to `max_score_rows=4096`. The context and batch sizes
also respect Paddock's cell limit. Use the same input row order and seed to
reproduce the split. At the default `alpha=0.05`, the scan needs at least
19 calibration rows, which requires at least 76 eligible rows.

The result contains one row per scored observation. `__row` is its
zero-based position in the supplied frame. `predicted_q05` and
`predicted_q95` give the model's interval. `score` is the distance outside
that interval in target units, or zero inside it. `calibration_tail` is
the fraction of calibration scores at least that large, with a +1
correction in the numerator and denominator. It sets `is_anomaly`
using `alpha`. The threshold applies per scored row, and the calibration
assumes comparable rows.

From the repository root, run `python benchmarks/kumo_embedded.py
/path/to/checkpoint` to measure startup, warm scoring, and flagged rows
on a synthetic table with planted departures.
