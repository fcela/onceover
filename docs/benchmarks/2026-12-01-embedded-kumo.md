# Embedded Kumo anomaly scoring (2026-12-01)

The optional `onceover-kumo` wheel ran Paddock's Kumo Tabular engine in the
Python process on an Apple M4 with 24 GB of memory, macOS 27.2.1, CPython
3.13.7, and Polars 2.0.0. Paddock was pinned to `a10f501b` (0.1.22), with
its small F32 regression checkpoint. The safetensors SHA-256 was
`fd77cabc96866b6708231fa53e31da79a46a8902db219078fed2fcc75d5493aa`.
[Original NVIDIA weights](https://huggingface.co/nvidia/Kumo-Tabular/blob/3c3e10bbdb590ace29e7026847f92db3c603096d/small/regressor.pt)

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
python benchmarks/kumo_embedded.py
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

## Native CPU backend

The native backend uses the same Paddock recipe, context split, calibration,
and ranking as Metal. It caches the attention keys and values for the
context and reuses them across the held-out batches. On the same M4 machine,
using Accelerate for matrix multiplication, the native CPU implementation
matched the 2,997 NVIDIA reference quantiles with a maximum absolute
difference of `1.07e-5`. The first query also agreed when scored alone
using the same fitted context.
The portable matrix multiplication path used on Linux and Windows also
passed the fixture when exercised on the M4, with a maximum absolute
difference of `8.82e-6`.

The ignored Rust test `cpu::tests::agrees_with_nvidia_reference` uses
`ONCEOVER_KUMO_MODEL` for the prepared checkpoint and `ONCEOVER_KUMO_ORACLE`
for a text fixture with three whitespace-delimited lines. Generate the
lines from the original NVIDIA `small/regressor.pt` using
`structured-data-models` 0.2.1 and PyTorch 2.15.0.

```python
from pathlib import Path
import torch
from sdm.models.kumo.tabular.model import MODEL_KWARGS, _KumoTabular

torch.set_num_threads(2)
model = _KumoTabular(num_classes=0, num_quantiles=999, device="meta", **MODEL_KWARGS["small"])
model.load_state_dict(torch.load("regressor.pt", map_location="cpu", weights_only=True), assign=True)
model.eval()
generator = torch.Generator().manual_seed(20261201)
x = torch.randn((1, 35, 3), generator=generator)
x[0, :, 1] = torch.arange(35) % 3
x[0, 5, 0] = float("nan")
y = torch.randn((1, 32), generator=generator)
with torch.inference_mode():
    quantiles = model(x, y, torch.tensor([[False, True, False]]))
lines = [" ".join(map(str, tensor.flatten().tolist())) for tensor in (x, y, quantiles)]
Path("kumo-oracle.txt").write_text("\n".join(lines) + "\n")
```

```sh
python benchmarks/kumo_embedded.py --device cpu --runs 3
```

| Measurement | Apple M4 CPU |
| --- | ---: |
| Model construction with cached weights | 0.15 s |
| First scoring call | 5.07 s |
| Median of three warm scans | 5.03 s |
| Warm scoring range | 5.03–5.05 s |
| Held-out rows scored per second, including refit and calibration | 203 |

The CPU run scored 1,024 rows, flagged 9 of the 12 planted changes in the
scoring set, and flagged zero other rows on the planted table. The clean
control returned 5 flags in 1,024 scored rows. The CPU and Metal results
flagged the same nine planted invoices. For those rows, the largest
absolute difference in a predicted median or interval bound was $0.00006104.

## Matched CPU comparison with NVIDIA

The Mac ARM64 comparison used `structured-data-models` 0.3.0 and
PyTorch 2.15.0. Both implementations used the same small regression
checkpoint, 2,048 invoice rows, three features, and the same ordered
split of 512 context rows, 512 calibration rows, and 1,024 scoring rows.
They scored the calibration and scoring rows in batches of 1,024 and 512,
then applied the same 1% calibration threshold. Each scan timed fitting,
cached queries, calibration, and flag extraction. NVIDIA's conversion
to `TableTensor` ran before timing. The figures are medians of three
alternating runs per implementation after one warmup each.

| Estimators | NVIDIA CPU settings | Native CPU | NVIDIA SDM | Native speedup |
| ---: | --- | ---: | ---: | ---: |
| 1 | 4 threads, default batching | 0.554 s | 0.720 s | 1.30× |
| 4 | 4 threads, default batching | 1.875 s | 2.630 s | 1.40× |
| 4 | 4 threads, batched estimators | 1.618 s | 2.483 s | 1.53× |
| 4 | 8 threads, batched estimators | 1.625 s | 2.477 s | 1.52× |

Both implementations flagged nine planted invoices and zero other rows
in these runs. Before optimization, the matched four-estimator scan took
5.35 seconds natively and 2.55 seconds in NVIDIA SDM. The native backend
now vectorizes activation and softmax, reuses rotary positions, uses
direct attention for short sequences, and schedules independent ensemble
members or query blocks concurrently. This comparison measures one table
shape on the Mac CPU.

To reproduce the row order, run the following with Rust dependencies
`rand = "=0.10.4"` and `rand_chacha = "=0.10.0"` and redirect its output to
`row-order.txt`.

```rust
use rand::SeedableRng;
use rand::seq::{IteratorRandom, SliceRandom};
use rand_chacha::ChaCha8Rng;

fn main() {
    let mut rng = ChaCha8Rng::seed_from_u64(10);
    let mut rows = (0..2048).filter(|_| true).sample(&mut rng, 2048);
    rows.shuffle(&mut rng);
    for row in rows {
        println!("{row}");
    }
}
```

Run from the repository root with both packages and the checkpoint available.

```sh
python benchmarks/compare_kumo_cpu.py row-order.txt --estimators 1
python benchmarks/compare_kumo_cpu.py row-order.txt
python benchmarks/compare_kumo_cpu.py row-order.txt --nvidia-batch 0 --nvidia-threads 8
```

The Linux x86-64 CPU wheel also passed all four add-on tests in a local
Docker container on the M4. The container had networking disabled during
inference and used a copy of the original `regressor.pt`. A subsequent
`KumoModel()` call loaded the prepared cache and selected the CPU backend.
The timing table uses the direct macOS ARM64 runs.

## Released wheel on Windows and Linux

GitHub-hosted runners tested the published `onceover-kumo` 0.1.0 wheel
with the same 2,048-row fixture and held-out split. Each runner exposed
four logical processors. NVIDIA SDM 0.3.0 used CPU PyTorch 2.15.0 with
four threads. Times are medians of three warm scans, in seconds. Both
scanners found the same nine planted anomalies and no other flags.

| Runner CPU | Estimators | Native 0.1.0 | NVIDIA SDM |
| --- | ---: | ---: | ---: |
| Windows x86-64, AMD EPYC 7763 | 1 | 1.55 | 1.44 |
| Windows x86-64, AMD EPYC 7763 | 4, batched | 5.53 | 6.07 |
| Linux x86-64, AMD EPYC 9V45 | 1 | 0.75 | 0.99 |
| Linux x86-64, AMD EPYC 9V45 | 4, batched | 2.63 | 3.57 |
| Linux ARM64, Neoverse-N2 | 1 | 1.61 | 1.13 |
| Linux ARM64, Neoverse-N2 | 4, batched | 5.92 | 3.68 |

With `MATMUL_NUM_THREADS=1` as a diagnostic, native four-estimator times
fell to 4.51 seconds on Windows, 2.14 seconds on Linux x86-64, and 3.66
seconds on Linux ARM64. This setting turns off the matrix multiplication
library's internal threading while the Rust model's Rayon workers stay
active. The benchmark checks warm inference on this fixture. The first
model load includes downloading and preparing weights when the cache is
empty.

[Windows run](https://github.com/fcela/onceover/actions/runs/47027552138) ·
[Linux run](https://github.com/fcela/onceover/actions/runs/47027708179)

## CPU scheduling and kernel changes

The Windows and Linux 0.1.1 candidate uses one Rayon pool. Wide query batches run one
estimator at a time, with rows distributed across workers. A single
estimator uses the same workers during fitting. The CPU backend also
uses F32 SIMD GEMM on Windows and Linux, vectorizes Fourier projections
and attention reductions, and combines key and value projections.

The warm scan protocol above also ran with 40 independent Gaussian
features added to the three invoice features. Both implementations
used the same checkpoint bytes, held-out positions, query batch sizes,
and estimator counts. On the hosted runners, NVIDIA SDM used
four CPU threads. The 43-feature runs below used batched estimators.
Both implementations flagged nine planted invoices and no other rows.

| Host | Features | Estimators | Native candidate | NVIDIA SDM |
| --- | ---: | ---: | ---: | ---: |
| Windows x86-64, AMD | 3 | 1 | 1.20 s | 1.21 s |
| Windows x86-64, AMD | 3 | 4, batched | 3.71 s | 5.25 s |
| Windows x86-64, AMD | 43 | 4, batched | 11.61 s | 18.04 s |
| Linux x86-64, Intel Xeon 6975P-C | 3 | 1 | 0.82 s | 0.63 s |
| Linux x86-64, Intel Xeon 6975P-C | 3 | 4, batched | 2.54 s | 2.38 s |
| Linux x86-64, Intel Xeon 6975P-C | 43 | 4, batched | 9.16 s | 11.89 s |
| Linux ARM64, Neoverse-N2 | 3 | 1 | 1.08 s | 1.02 s |
| Linux ARM64, Neoverse-N2 | 3 | 4, batched | 3.73 s | 3.86 s |
| Linux ARM64, Neoverse-N2 | 43 | 4, batched | 10.52 s | 9.69 s |
| macOS ARM64, Apple M4 | 3 | 4, batched | 1.87 s | 2.70 s |
| macOS ARM64, Apple M4 | 43 | 4, batched | 7.61 s | 10.25 s |

On the same Intel runner, the released 0.1.0 wheel took 1.04 seconds with
one estimator and 3.72 seconds with four batched estimators. The same
ARM64 runner measured 1.63 and 5.96 seconds, respectively. Windows
measured 1.27 and 4.41 seconds. The candidate narrows the measured gap
on the remaining slower cases, and the results depend on the CPU and
input shape. [Hosted benchmarks](https://github.com/fcela/onceover/actions/runs/47033442626)

To run the 43-feature fixture, add `--extra-features 40` to the
comparison command with `--nvidia-batch 0 --nvidia-threads 4`.

## Fit parallelism and repeated query rows

The held-out invoice split has 1,536 query rows, including calibration,
and 180 distinct combinations of product, quantity, and discount. The
CPU scorer reuses predictions for bitwise identical feature rows in
the same fitted context. Each observation still contributes its own
target and calibration distance. Adding one seeded Gaussian feature
gives an all-distinct control. Adding 40 produces the wide fixture.

On the Xeon 6975P-C runner, the first candidate spent about 0.33 s in
the one-estimator fit on the all-distinct control. SDM spent about
0.19 s. Both spent about 0.50 s querying. Splitting independent
attention groups and context rows across the same worker pool reduced
the Rust fit to about 0.21 s. On the 43-feature ARM64 fixture,
assigning bounded query tiles to each estimator reduced query time
from about 7.50 s to 6.90 s.
[Phase measurements](https://github.com/fcela/onceover/actions/runs/47123513550) ·
[Parallel fit and query tiles](https://github.com/fcela/onceover/actions/runs/47188970934)

The revised CPU reducer selects the three order statistics used in the
report and applies the same inverse transform and trimmed ensemble
mean. It falls back to Paddock's full reduction if inverse scaling
could overflow an unselected quantile. On ARM64, using GEMM for
attention groups above 32 keys reduced the 43-feature median from
9.66 s to 9.34 s. SDM took about 9.52 s in both comparisons.
[Quantile and attention measurements](https://github.com/fcela/onceover/actions/runs/47190704422)

Median warm fit, query, and calibration times from the follow-up are
shown below in seconds. The hosts exposed four logical processors and
SDM used four threads. Each median uses three repetitions after one
warmup. The ARM64 row uses the lower attention cutoff. Both scorers
flagged all nine planted anomalies in the scoring split and zero
other rows. [Matched verification](https://github.com/fcela/onceover/actions/runs/47190704422)

| CPU | 3 features, 1 estimator (Rust / SDM) | 4 distinct features, 1 estimator | 3 features, 4 estimators | 43 distinct features, 4 estimators |
| --- | ---: | ---: | ---: | ---: |
| Windows x86-64 AMD | 0.523 / 1.216 | 1.070 / 1.282 | 1.296 / 5.292 | 11.546 / 17.918 |
| Linux x86-64 AMD EPYC 9V74 | 0.507 / 1.144 | 1.029 / 1.289 | 1.259 / 4.597 | 11.591 / 19.826 |
| Linux ARM64 Neoverse-N2 | 0.547 / 0.996 | 0.894 / 1.046 | 1.207 / 3.736 | 9.336 / 9.518 |

A five-repeat check of the production sources on the AMD EPYC 9V74
measured 0.504 s versus 1.126 s on the three-feature fixture and
1.016 s versus 1.259 s on the all-distinct four-feature fixture.
[Production-source AMD check](https://github.com/fcela/onceover/actions/runs/47192620781)

A separate five-repeat run on Intel Xeon Platinum 8370C verified the
production sources with one estimator. The three-feature median was
0.437 s versus 0.944 s. On the all-distinct four-feature control it was
0.971 s versus 0.991 s. Both scanners again flagged nine planted rows
and zero extra rows. The earlier 6975P-C measurements used a prior build.
[Production-source Intel check](https://github.com/fcela/onceover/actions/runs/47193826773)

## Reference scoring and prediction reuse

An Apple Silicon CPU run compared the published 0.1.1 wheel with the
reference-scoring and classification branch. Both used the pinned small
regression checkpoint, CPython 3.13, Polars 2.2.0, and one estimator.
The timed calls include Polars input handling and score construction.
Model loading and checkpoint preparation ran before timing. Each case
used one warmup and five measured calls.

The fixture has 2,048 synthetic invoices. Product is row index modulo
three, quantity is integer division by three modulo 20, and discount is
integer division by 60 modulo three. The target is 20 plus three times
quantity plus the product index minus discount. The first 512 rows are
context, the next 512 are calibration, and the last 1,024 are queries.
The distinct control adds `((row * 691) % 2048) / 2048` as a feature.

| CPU workload | Earlier path | Updated path |
| --- | ---: | ---: |
| Regression prediction with repeated features | 382 ms | 294 ms |
| Regression prediction with distinct features | 408 ms | 411 ms |
| Calibrated scoring of another batch | 372 ms | 78 ms |

The prediction rows and intervals agreed within the comparison tolerance
(0.002 absolute and 0.00001 relative). The distinct-control samples
overlapped across builds. The scoring comparison uses the same branch
and inputs for both columns. The first column fits and calibrates inside
each timed call. The second fits and calibrates once, then reuses that
reference across calls. Its scores agree with a fresh reference fit.
