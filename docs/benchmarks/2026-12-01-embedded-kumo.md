# Embedded Kumo anomaly scoring (2026-12-01)

The optional `onceover-kumo` wheel ran Paddock's Kumo Tabular engine in the
Python process on an Apple M4 with 24 GB of memory, macOS 27.2.1, CPython
3.13.7, and Polars 2.0.0. Paddock was pinned to `a10f501b` (0.1.22), with
its small F32 regression checkpoint. The safetensors SHA-256 was
`fd77cabc96866b6708231fa53e31da79a46a8902db219078fed2fcc75d5493aa`.
[Paddock model catalog](https://github.com/truespar/paddock/blob/a10f501b67a91f576a696deb96cdc02094f66438/crates/paddock-manager/models.toml)

## Protocol

The benchmark generates 2,048 invoice rows. The total depends on product,
quantity, discount, and independent noise. Twenty rows receive a $45
increase or decrease while staying within the clean table's overall range.
Each scan uses 512 context rows, 512 separate calibration rows, four
estimators, and a 1% per-row reporting threshold. The result scores 1,024
held-out rows. A fresh Python process times the add-on import, the model
constructor, the first scoring call, and five further scoring calls on the
same loaded model. A clean copy of the table provides the negative control.

```sh
python benchmarks/kumo_embedded.py /path/to/kumo-tabular-small-regression
```

## Results

| Measurement | Apple M4 |
| --- | ---: |
| Add-on import after Polars | 7.7 ms |
| Model construction on the first run | 218.6 s |
| Model construction in a subsequent process with cached shaders | 0.47 s |
| First scoring call after construction | 1.89 s |
| Median of five warm scoring calls | 1.64 s |
| Warm scoring range | 1.59–1.73 s |
| Held-out rows scored per second, including refit and calibration time | 623 |

Metal's compiler was active during the initial constructor call. Paddock's
Kumo loader compiles and specializes the shared Metal shader bundle,
so initial construction dominated the run. Each warm scoring call reused
the checkpoint in GPU memory and reused its fitted context across the
calibration and scoring batches for that call. The Linux cross-build ran
concurrently with this measurement.
[Paddock Metal loader](https://github.com/truespar/paddock/blob/a10f501b67a91f576a696deb96cdc02094f66438/crates/paddock-metal/src/device.rs#L332)

Kumo flagged 9 of the 12 planted rows in the scoring split and zero of the
other 1,012 scored rows. On the clean copy it flagged 5 of 1,024 rows
(0.49%). The second process returned the same counts and took a median
1.58 seconds per warm scan. These counts apply to this synthetic table
and split.

After adding support for narrow integer columns and projecting selected
columns before transfer, the rebuilt wheel returned the same flags. In
that run, after the cross-build completed, import took 4.3 ms, cached
construction took 0.24 s, the first scoring call took 1.28 s, and the
median of five warm scans was 1.32 s (778 scored rows per second).
The installed wheel also passed the live scoring tests on Polars 1.28.1
and 2.0.0.

## Numerical comparison with NVIDIA's CPU implementation

An offline run of `structured-data-models` 0.2.1 with PyTorch 2.15.0 used
the original small checkpoint and a prepared input with 32 context rows,
3 query rows, and 3 features. The input uses a seeded normal matrix with
one categorical column and a missing numeric cell. For both direct Metal
prediction and prediction through a fitted Metal context, the maximum
absolute difference across the 2,997 raw quantiles was `7.87e-6`.
