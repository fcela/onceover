//! Float32 matrix operations for the Kumo CPU forward pass.

use wide::{CmpLt, f32x8};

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
unsafe fn sgemm(left: Matrix<'_>, right: Matrix<'_>, output: &mut [f32]) {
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

pub(super) fn rms_norm(values: &mut [f32], scale: &[f32]) {
    for row in values.chunks_exact_mut(scale.len()) {
        let norm = inv_rms(row, f32::EPSILON);
        for (value, &weight) in row.iter_mut().zip(scale) {
            *value = *value * norm * weight;
        }
    }
}

pub(super) fn inv_rms(row: &[f32], epsilon: f32) -> f32 {
    let squared = row.iter().map(|&value| value * value).sum::<f32>();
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
    let max = row.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let (lanes, rest) = row.as_chunks_mut::<8>();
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

#[cfg(test)]
mod tests {
    use super::gelu;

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
}
