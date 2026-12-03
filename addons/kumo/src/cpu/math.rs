//! Float32 matrix operations for the Kumo CPU forward pass.

use wide::{CmpLe, CmpLt, f32x8};

#[derive(Clone, Copy)]
pub(super) struct Matrix<'a> {
    values: &'a [f32],
    rows: usize,
    columns: usize,
    row_stride: usize,
    column_stride: usize,
}

impl<'a> Matrix<'a> {
    pub(super) fn packed(values: &'a [f32], columns: usize) -> Self {
        assert!(values.len().is_multiple_of(columns));
        Self::strided(values, values.len() / columns, columns, columns)
    }

    pub(super) fn strided(
        values: &'a [f32],
        rows: usize,
        columns: usize,
        row_stride: usize,
    ) -> Self {
        assert!(rows > 0 && columns > 0 && row_stride >= columns);
        assert!((rows - 1) * row_stride + columns <= values.len());
        Self {
            values,
            rows,
            columns,
            row_stride,
            column_stride: 1,
        }
    }

    pub(super) fn transpose(self) -> Self {
        Self {
            rows: self.columns,
            columns: self.rows,
            row_stride: self.column_stride,
            column_stride: self.row_stride,
            ..self
        }
    }
}

pub(super) fn multiply(left: Matrix<'_>, right: Matrix<'_>) -> Vec<f32> {
    assert_eq!(left.columns, right.rows);
    let mut output = vec![0.0; left.rows * right.columns];
    // Both views have bounded, positive strides. The output is a separate,
    // packed buffer, and the dimensions are bounded by the prepared table.
    unsafe { sgemm(left, right, &mut output) };
    output
}

#[cfg(not(target_os = "macos"))]
thread_local! {
    static PARALLEL_GEMM: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(not(target_os = "macos"))]
pub(super) fn parallel_fit<T>(operation: impl FnOnce() -> T) -> T {
    with_parallel_gemm(true, operation)
}

#[cfg(not(target_os = "macos"))]
pub(super) fn parallel_gemm_enabled() -> bool {
    PARALLEL_GEMM.get()
}

#[cfg(not(target_os = "macos"))]
pub(super) fn with_parallel_gemm<T>(enabled: bool, operation: impl FnOnce() -> T) -> T {
    struct ResetParallelism(bool);

    impl Drop for ResetParallelism {
        fn drop(&mut self) {
            PARALLEL_GEMM.set(self.0);
        }
    }

    let _reset = ResetParallelism(PARALLEL_GEMM.replace(enabled));
    operation()
}

#[cfg(not(target_os = "macos"))]
unsafe fn sgemm(left: Matrix<'_>, right: Matrix<'_>, output: &mut [f32]) {
    #[cfg(target_arch = "x86_64")]
    {
        // Some x86 hosts expose FMA or AVX-512F without the full platform
        // feature level the GEMM kernels expect.
        static USE_GEMM: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        let use_gemm = USE_GEMM.get_or_init(|| {
            if std::is_x86_feature_detected!("avx512f") {
                gemm_common::simd::V4::try_new().is_some()
            } else if std::is_x86_feature_detected!("fma") {
                gemm_common::simd::V3::try_new().is_some()
            } else {
                false
            }
        });
        if !use_gemm {
            unsafe {
                matrixmultiply::sgemm(
                    left.rows,
                    left.columns,
                    right.columns,
                    1.0,
                    left.values.as_ptr(),
                    left.row_stride as isize,
                    left.column_stride as isize,
                    right.values.as_ptr(),
                    right.row_stride as isize,
                    right.column_stride as isize,
                    0.0,
                    output.as_mut_ptr(),
                    right.columns as isize,
                    1,
                );
            }
            return;
        }
    }

    let parallelism = if PARALLEL_GEMM.get() {
        // The caller installs the fit on the model's existing Rayon pool.
        gemm_common::Parallelism::Rayon(0)
    } else {
        gemm_common::Parallelism::None
    };
    // Write the product as (Bᵀ Aᵀ)ᵀ so GEMM sees a column-major output
    // without having to transpose either operand or copy the destination.
    unsafe {
        gemm_f32::gemm::f32::get_gemm_fn()(
            right.columns,
            left.rows,
            left.columns,
            output.as_mut_ptr(),
            right.columns as isize,
            1,
            false,
            right.values.as_ptr(),
            right.row_stride as isize,
            right.column_stride as isize,
            left.values.as_ptr(),
            left.row_stride as isize,
            left.column_stride as isize,
            0.0,
            1.0,
            false,
            false,
            false,
            parallelism,
        );
    }
}

#[cfg(target_os = "macos")]
#[link(name = "Accelerate", kind = "framework")]
unsafe extern "C" {
    fn cblas_sgemm(
        order: i32,
        trans_a: i32,
        trans_b: i32,
        m: i32,
        n: i32,
        k: i32,
        alpha: f32,
        a: *const f32,
        lda: i32,
        b: *const f32,
        ldb: i32,
        beta: f32,
        c: *mut f32,
        ldc: i32,
    );
}

#[cfg(target_os = "macos")]
unsafe fn sgemm(left: Matrix<'_>, right: Matrix<'_>, output: &mut [f32]) {
    const ROW_MAJOR: i32 = 101;
    const NO_TRANSPOSE: i32 = 111;
    const TRANSPOSE: i32 = 112;
    let layout = |matrix: Matrix<'_>| {
        if matrix.column_stride == 1 {
            (NO_TRANSPOSE, matrix.row_stride as i32)
        } else {
            (TRANSPOSE, matrix.column_stride as i32)
        }
    };
    let (left_op, lda) = layout(left);
    let (right_op, ldb) = layout(right);
    unsafe {
        cblas_sgemm(
            ROW_MAJOR,
            left_op,
            right_op,
            left.rows as i32,
            right.columns as i32,
            left.columns as i32,
            1.0,
            left.values.as_ptr(),
            lda,
            right.values.as_ptr(),
            ldb,
            0.0,
            output.as_mut_ptr(),
            right.columns as i32,
        );
    }
}

pub(super) fn fourier(value: f32, frequencies: &[f32], sines: &mut [f32], cosines: &mut [f32]) {
    let value = f32x8::splat(value);
    for ((&frequency, sines), cosines) in frequencies
        .as_chunks::<8>()
        .0
        .iter()
        .zip(sines.as_chunks_mut::<8>().0)
        .zip(cosines.as_chunks_mut::<8>().0)
    {
        let angles = value * f32x8::from(frequency);
        if angles.abs().cmp_le(f32x8::splat(256.0)).all() {
            let (sin, cos) = angles.sin_cos();
            *sines = sin.to_array();
            *cosines = cos.to_array();
        } else {
            for ((sine, cosine), angle) in sines.iter_mut().zip(cosines).zip(angles.to_array()) {
                (*sine, *cosine) = angle.sin_cos();
            }
        }
    }
}

pub(super) fn rms_norm(values: &mut [f32], scale: &[f32]) {
    for row in values.chunks_exact_mut(scale.len()) {
        let norm = inv_rms(row, f32::EPSILON);
        for (value, &weight) in row.iter_mut().zip(scale) {
            *value = *value * norm * weight;
        }
    }
}

pub(super) fn inv_rms(row: &[f32], epsilon: f32) -> f32 {
    let squared = dot(row, row);
    (squared / row.len() as f32 + epsilon).sqrt().recip()
}

pub(super) fn gelu(values: &mut [f32]) {
    let (lanes, rest) = values.as_chunks_mut::<8>();
    for lane in lanes {
        let x = f32x8::from(*lane);
        let z = x.abs() * std::f32::consts::FRAC_1_SQRT_2;
        // A&S 7.1.26 approximates erfc on the positive half-axis.
        let t = f32x8::ONE / (f32x8::ONE + 0.3275911 * z);
        let polynomial =
            ((((1.0614054 * t - 1.4531521) * t + 1.4214138) * t - 0.28449672) * t + 0.2548296) * t;
        let tail = 0.5 * (-(z * z)).exp() * polynomial;
        let cdf = x.cmp_lt(f32x8::ZERO).blend(tail, f32x8::ONE - tail);
        *lane = (x * cdf).to_array();
    }
    for value in rest {
        *value = 0.5 * *value * (1.0 + libm::erff(*value * std::f32::consts::FRAC_1_SQRT_2));
    }
}

pub(super) fn softmax(row: &mut [f32], scale: f32) {
    let (lanes, rest) = row.as_chunks_mut::<8>();
    let max = lanes
        .iter()
        .fold(f32x8::splat(f32::NEG_INFINITY), |max, &lane| {
            max.fast_max(f32x8::from(lane))
        })
        .to_array()
        .into_iter()
        .chain(rest.iter().copied())
        .fold(f32::NEG_INFINITY, f32::max);
    let mut sums = f32x8::ZERO;
    for lane in lanes {
        let exponentials = ((f32x8::from(*lane) - max) * scale).exp();
        sums += exponentials;
        *lane = exponentials.to_array();
    }
    let mut sum = sums.reduce_add();
    for score in rest {
        *score = ((*score - max) * scale).exp();
        sum += *score;
    }
    let inverse = sum.recip();
    for score in row {
        *score *= inverse;
    }
}

pub(super) fn dot(left: &[f32], right: &[f32]) -> f32 {
    let (left, left_tail) = left.as_chunks::<8>();
    let (right, right_tail) = right.as_chunks::<8>();
    let mut sum = f32x8::ZERO;
    for (&a, &b) in left.iter().zip(right) {
        sum += f32x8::from(a) * f32x8::from(b);
    }
    sum.reduce_add()
        + left_tail
            .iter()
            .zip(right_tail)
            .map(|(a, b)| a * b)
            .sum::<f32>()
}

/// Multiply a vector by `1 + tanh(gate)`, using the tanh identity in a form
/// that does not overflow for large finite inputs.
pub(super) fn apply_tanh_gate(values: &mut [f32], gate: &[f32]) {
    assert_eq!(values.len(), gate.len());
    let (value_lanes, value_tail) = values.as_chunks_mut::<8>();
    let (gate_lanes, gate_tail) = gate.as_chunks::<8>();
    let one = f32x8::ONE;
    let two = f32x8::splat(2.0);
    for (values, &gate) in value_lanes.iter_mut().zip(gate_lanes) {
        let gate = f32x8::from(gate);
        // tanh(x) = sign(x) * (1 - 2 / (exp(2|x|) + 1)). Clamp
        // the exponent argument before exp: wide's exp returns zero outside
        // its supported range, which would otherwise make negative gates
        // produce 1 + tanh(x) == 1 instead of the correct limiting zero.
        let magnitude = gate.abs();
        let exponent = (magnitude * two).min(f32x8::splat(80.0));
        let tanh_magnitude = one - two / (exponent.exp() + one);
        let tanh = gate
            .cmp_le(f32x8::ZERO)
            .blend(-tanh_magnitude, tanh_magnitude);
        let factor = gate.is_nan().blend(gate, one + tanh);
        *values = (f32x8::from(*values) * factor).to_array();
    }
    for (value, &gate) in value_tail.iter_mut().zip(gate_tail) {
        *value *= 1.0 + gate.tanh();
    }
}

#[cfg(test)]
mod tests {
    use super::{Matrix, apply_tanh_gate, fourier, gelu, multiply};

    #[test]
    fn multiply_respects_strided_and_transposed_views() {
        let left = [1.0, 2.0, 3.0, -99.0, 4.0, 5.0, 6.0, -99.0];
        let right = [7.0, 8.0, 9.0, -99.0, 10.0, 11.0, 12.0, -99.0];
        let result = multiply(
            Matrix::strided(&left, 2, 3, 4),
            Matrix::strided(&right, 2, 3, 4).transpose(),
        );
        assert_eq!(result, [50.0, 68.0, 122.0, 167.0]);
    }

    #[test]
    fn vector_fourier_matches_scalar_sine_and_cosine() {
        let frequencies = std::array::from_fn::<_, 32, _>(|i| (i as f32 - 16.0) / 8.0);
        for value in [-1e20, -128.0, -1.0, 0.0, 1.0, 128.0, 1e20] {
            let mut sines = [0.0; 32];
            let mut cosines = [0.0; 32];
            fourier(value, &frequencies, &mut sines, &mut cosines);
            for ((sine, cosine), frequency) in sines.into_iter().zip(cosines).zip(frequencies) {
                let (expected_sine, expected_cosine) = (value * frequency).sin_cos();
                assert!((sine - expected_sine).abs() <= 1e-6);
                assert!((cosine - expected_cosine).abs() <= 1e-6);
            }
        }
    }

    #[test]
    fn vector_gelu_matches_the_scalar_reference() {
        let original: Vec<_> = (0..4096).map(|value| value as f32 / 256.0 - 8.0).collect();
        let mut actual = original.clone();
        gelu(&mut actual);
        for (result, value) in actual.into_iter().zip(original) {
            let expected =
                0.5 * value * (1.0 + libm::erff(value * std::f32::consts::FRAC_1_SQRT_2));
            assert!(
                (result - expected).abs() <= 1e-6,
                "GELU at {value}: {result} versus {expected}"
            );
        }
    }

    #[test]
    fn vector_tanh_gate_matches_scalar_and_handles_extremes() {
        let gates = [
            -f32::MAX,
            -20.0,
            -3.0,
            -0.5,
            0.0,
            0.5,
            3.0,
            20.0,
            f32::MAX,
            -1.25,
            1.25,
        ];
        let original = [1.0, -2.0, 3.0, -4.0, 5.0, -6.0, 7.0, -8.0, 9.0, 10.0, -11.0];
        let mut actual = original;
        apply_tanh_gate(&mut actual, &gates);
        for ((actual, value), gate) in actual.into_iter().zip(original).zip(gates) {
            let expected = value * (1.0 + gate.tanh());
            assert!(actual.is_finite(), "nonfinite result for gate {gate}");
            assert!(
                (actual - expected).abs() <= 2e-6 * expected.abs().max(1.0),
                "gate {gate}: {actual} versus {expected}"
            );
        }
        assert_eq!(actual[0], 0.0);
        assert_eq!(actual[8], 18.0);
    }
}
