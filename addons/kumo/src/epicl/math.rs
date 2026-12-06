//! Pure-Rust f64 linear algebra, quadrature, and special functions for EpICL.

use std::f64::consts::{FRAC_1_SQRT_2, PI};

/// Numerically stable `log(1 + exp(x))`.
#[inline]
pub(crate) fn softplus(x: f64) -> f64 {
    if x > 30.0 {
        x
    } else if x < -30.0 {
        x.exp()
    } else {
        x.exp().ln_1p()
    }
}

/// Numerically stable `log(sum_i exp(x_i))`.
pub(crate) fn logsumexp(xs: &[f64]) -> f64 {
    if xs.is_empty() {
        return f64::NEG_INFINITY;
    }
    let m = xs.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    if !m.is_finite() {
        return m;
    }
    m + xs.iter().map(|&x| (x - m).exp()).sum::<f64>().ln()
}

/// Standard normal CDF `Phi(x)`.
#[inline]
pub(crate) fn norm_cdf(x: f64) -> f64 {
    0.5 * libm::erfc(-x * FRAC_1_SQRT_2)
}

/// Lower-triangular Cholesky factor `L` such that `L L^T = A` (row-major `n x n`).
/// Returns `None` if `A` is not positive definite.
pub(crate) fn cholesky_raw(a: &[f64], n: usize) -> Option<Vec<f64>> {
    let mut l = vec![0.0f64; n * n];
    for i in 0..n {
        for j in 0..=i {
            let mut sum = a[i * n + j];
            let row_i = &l[i * n..i * n + j];
            let row_j = &l[j * n..j * n + j];
            for (&lik, &ljk) in row_i.iter().zip(row_j.iter()) {
                sum -= lik * ljk;
            }
            if i == j {
                if !(sum > 0.0) || !sum.is_finite() {
                    return None;
                }
                l[i * n + j] = sum.sqrt();
            } else {
                l[i * n + j] = sum / l[j * n + j];
            }
        }
    }
    Some(l)
}

/// Cholesky matching `epicl.gp.chol(a, jit)`: adds `jit * max(mean(diag(a)), 1.0) * I`,
/// retrying once with `1e-6 * scale * I` on failure.
pub(crate) fn chol_with_jitter(a: &[f64], n: usize, jit: f64) -> Result<Vec<f64>, String> {
    if n == 0 {
        return Ok(Vec::new());
    }
    let mean_diag = (0..n).map(|i| a[i * n + i]).sum::<f64>() / n as f64;
    let scale = mean_diag.max(1.0);
    let mut mat = a.to_vec();
    if jit > 0.0 {
        let add = jit * scale;
        for i in 0..n {
            mat[i * n + i] += add;
        }
    }
    if let Some(l) = cholesky_raw(&mat, n) {
        return Ok(l);
    }
    let retry_add = 1e-6 * scale;
    for i in 0..n {
        mat[i * n + i] += retry_add;
    }
    cholesky_raw(&mat, n)
        .ok_or_else(|| "EpICL covariance matrix is not positive definite even with jitter".into())
}

/// Cholesky matching `epicl.gp.chol_psd(a)`: escalating relative jitter `1e-10, 1e-8, 1e-6, 1e-4`.
pub(crate) fn chol_psd(a: &[f64], n: usize) -> Result<Vec<f64>, String> {
    if n == 0 {
        return Ok(Vec::new());
    }
    let mean_diag = (0..n).map(|i| a[i * n + i]).sum::<f64>() / n as f64;
    let scale = mean_diag.max(1e-12);
    for &j in &[1e-10, 1e-8, 1e-6, 1e-4, 1e-2] {
        let mut mat = a.to_vec();
        let add = j * scale;
        for i in 0..n {
            mat[i * n + i] += add;
        }
        if let Some(l) = cholesky_raw(&mat, n) {
            return Ok(l);
        }
    }
    Err("EpICL function covariance is not positive definite even with jitter".into())
}

/// Solve `L X = B` where `L` is lower-triangular `n x n` and `B` is `n x ncols` (both row-major).
pub(crate) fn solve_lower(l: &[f64], n: usize, b: &[f64], ncols: usize) -> Vec<f64> {
    let mut x = b.to_vec();
    if ncols == 0 {
        return x;
    }
    for i in 0..n {
        let (prev, curr) = x.split_at_mut(i * ncols);
        let xi = &mut curr[..ncols];
        let l_row = &l[i * n..i * n + i];
        for (k, &lik) in l_row.iter().enumerate() {
            let xk = &prev[k * ncols..(k + 1) * ncols];
            for (dst, &src) in xi.iter_mut().zip(xk.iter()) {
                *dst -= lik * src;
            }
        }
        let inv_diag = 1.0 / l[i * n + i];
        for dst in xi.iter_mut() {
            *dst *= inv_diag;
        }
    }
    x
}

/// Solve `L^T X = B` where `L` is lower-triangular `n x n` and `B` is `n x ncols` (both row-major).
pub(crate) fn solve_upper_transpose(l: &[f64], n: usize, b: &[f64], ncols: usize) -> Vec<f64> {
    let mut x = b.to_vec();
    if ncols == 0 {
        return x;
    }
    for i in (0..n).rev() {
        let (curr_and_before, after) = x.split_at_mut((i + 1) * ncols);
        let xi = &mut curr_and_before[i * ncols..];
        for k in (i + 1)..n {
            let lki = l[k * n + i];
            let xk = &after[(k - i - 1) * ncols..(k - i) * ncols];
            for (dst, &src) in xi.iter_mut().zip(xk.iter()) {
                *dst -= lki * src;
            }
        }
        let inv_diag = 1.0 / l[i * n + i];
        for dst in xi.iter_mut() {
            *dst *= inv_diag;
        }
    }
    x
}

/// Solve `(L L^T) X = B` for lower-triangular `L` (`n x n`) and `B` (`n x ncols`).
pub(crate) fn cholesky_solve(l: &[f64], n: usize, b: &[f64], ncols: usize) -> Vec<f64> {
    let y = solve_lower(l, n, b, ncols);
    solve_upper_transpose(l, n, &y, ncols)
}

/// Probabilists' Gauss-Hermite nodes and weights summing to 1 (matching
/// `np.polynomial.hermite_e.hermegauss(n)` normalized by weight sum).
///
/// Computed via Golub-Welsch symmetric Jacobi eigendecomposition of the
/// tridiagonal matrix with zero diagonal and off-diagonals `sqrt(1), ..., sqrt(n-1)`.
pub(crate) fn hermegauss(n: usize) -> (Vec<f64>, Vec<f64>) {
    assert!(n >= 1);
    if n == 1 {
        return (vec![0.0], vec![1.0]);
    }
    let mut a = vec![0.0f64; n * n];
    for i in 0..n - 1 {
        let s = ((i + 1) as f64).sqrt();
        a[i * n + (i + 1)] = s;
        a[(i + 1) * n + i] = s;
    }
    let mut v = vec![0.0f64; n * n];
    for i in 0..n {
        v[i * n + i] = 1.0;
    }
    // Cyclic Jacobi eigendecomposition (n <= 64, converges to ~1e-15 in < 10 sweeps)
    for _sweep in 0..40 {
        let mut max_off = 0.0f64;
        for p in 0..n {
            for q in (p + 1)..n {
                let apq = a[p * n + q];
                let abs_apq = apq.abs();
                if abs_apq > max_off {
                    max_off = abs_apq;
                }
                if abs_apq < 1e-15 {
                    continue;
                }
                let app = a[p * n + p];
                let aqq = a[q * n + q];
                let tau = (aqq - app) / (2.0 * apq);
                let t = if tau >= 0.0 {
                    1.0 / (tau + (1.0 + tau * tau).sqrt())
                } else {
                    -1.0 / (-tau + (1.0 + tau * tau).sqrt())
                };
                let c = 1.0 / (1.0 + t * t).sqrt();
                let s = t * c;
                a[p * n + p] = app - t * apq;
                a[q * n + q] = aqq + t * apq;
                a[p * n + q] = 0.0;
                a[q * n + p] = 0.0;
                for r in 0..n {
                    if r != p && r != q {
                        let arp = a[r * n + p];
                        let arq = a[r * n + q];
                        let nrp = c * arp - s * arq;
                        let nrq = s * arp + c * arq;
                        a[r * n + p] = nrp;
                        a[p * n + r] = nrp;
                        a[r * n + q] = nrq;
                        a[q * n + r] = nrq;
                    }
                    let vrp = v[r * n + p];
                    let vrq = v[r * n + q];
                    v[r * n + p] = c * vrp - s * vrq;
                    v[r * n + q] = s * vrp + c * vrq;
                }
            }
        }
        if max_off < 1e-14 {
            break;
        }
    }
    let mut pairs: Vec<(f64, f64)> = (0..n).map(|i| (a[i * n + i], v[i] * v[i])).collect();
    pairs.sort_by(|x, y| x.0.total_cmp(&y.0));
    let w_sum: f64 = pairs.iter().map(|(_, w)| *w).sum();
    let nodes = pairs.iter().map(|(x, _)| *x).collect();
    let weights = pairs.iter().map(|(_, w)| w / w_sum).collect();
    (nodes, weights)
}

/// Regularized incomplete beta function `I_x(a, b)` via Lentz's continued fraction.
fn betainc(x: f64, a: f64, b: f64) -> f64 {
    if x <= 0.0 {
        return 0.0;
    }
    if x >= 1.0 {
        return 1.0;
    }
    let ln_bt =
        libm::lgamma(a + b) - libm::lgamma(a) - libm::lgamma(b) + a * x.ln() + b * (-x).ln_1p();
    let bt = ln_bt.exp();
    if x < (a + 1.0) / (a + b + 2.0) {
        bt * betacf(a, b, x) / a
    } else {
        1.0 - bt * betacf(b, a, 1.0 - x) / b
    }
}

fn betacf(a: f64, b: f64, x: f64) -> f64 {
    const MAX_ITER: usize = 200;
    const EPS: f64 = 3e-15;
    const FPMIN: f64 = 1e-300;
    let qab = a + b;
    let qap = a + 1.0;
    let qam = a - 1.0;
    let mut c = 1.0;
    let mut d = 1.0 - qab * x / qap;
    if d.abs() < FPMIN {
        d = FPMIN;
    }
    d = 1.0 / d;
    let mut h = d;
    for m in 1..=MAX_ITER {
        let mf = m as f64;
        let m2 = 2.0 * mf;
        let aa = mf * (b - mf) * x / ((qam + m2) * (a + m2));
        d = 1.0 + aa * d;
        if d.abs() < FPMIN {
            d = FPMIN;
        }
        c = 1.0 + aa / c;
        if c.abs() < FPMIN {
            c = FPMIN;
        }
        d = 1.0 / d;
        h *= d * c;
        let aa = -(a + mf) * (qab + mf) * x / ((a + m2) * (qap + m2));
        d = 1.0 + aa * d;
        if d.abs() < FPMIN {
            d = FPMIN;
        }
        c = 1.0 + aa / c;
        if c.abs() < FPMIN {
            c = FPMIN;
        }
        d = 1.0 / d;
        let del = d * c;
        h *= del;
        if (del - 1.0).abs() < EPS {
            break;
        }
    }
    h
}

/// Student-t CDF `T_nu(t)` matching `scipy.special.stdtr(nu, t)`.
pub(crate) fn student_t_cdf(nu: f64, t: f64) -> f64 {
    if !t.is_finite() {
        return if t.is_sign_positive() { 1.0 } else { 0.0 };
    }
    if nu > 1e7 {
        return norm_cdf(t);
    }
    let x = nu / (nu + t * t);
    let ib = betainc(x, 0.5 * nu, 0.5);
    if t >= 0.0 { 1.0 - 0.5 * ib } else { 0.5 * ib }
}

/// Student-t PDF `t_nu(t)`.
#[inline]
fn student_t_pdf(nu: f64, t: f64) -> f64 {
    let ln_c = libm::lgamma(0.5 * (nu + 1.0)) - libm::lgamma(0.5 * nu) - 0.5 * (nu * PI).ln();
    (ln_c - 0.5 * (nu + 1.0) * (t * t / nu).ln_1p()).exp()
}

/// Standard normal inverse CDF (Acklam's rational approximation + 2 Halley steps to ~1e-15).
pub(crate) fn norm_ppf(p: f64) -> f64 {
    let p = p.clamp(1e-15, 1.0 - 1e-15);
    const A: [f64; 6] = [
        -3.969683028665376e+01,
        2.209460984245205e+02,
        -2.759285104469687e+02,
        1.383577518672690e+02,
        -3.066479806614716e+01,
        2.506628277459239e+00,
    ];
    const B: [f64; 5] = [
        -5.447609879822406e+01,
        1.615858368580409e+02,
        -1.556989798598866e+02,
        6.680131188771972e+01,
        -1.328068155288572e+01,
    ];
    const C: [f64; 6] = [
        -7.784894002430293e-03,
        -3.223964580411365e-01,
        -2.400758277161838e+00,
        -2.549732539343734e+00,
        4.374664141464968e+00,
        2.938163982698783e+00,
    ];
    const D: [f64; 4] = [
        7.784695709041462e-03,
        3.224671290700398e-01,
        2.445134137142996e+00,
        3.754408661907416e+00,
    ];
    let p_low = 0.02425;
    let p_high = 1.0 - p_low;
    let mut x = if p < p_low {
        let q = (-2.0 * p.ln()).sqrt();
        (((((C[0] * q + C[1]) * q + C[2]) * q + C[3]) * q + C[4]) * q + C[5])
            / ((((D[0] * q + D[1]) * q + D[2]) * q + D[3]) * q + 1.0)
    } else if p <= p_high {
        let q = p - 0.5;
        let r = q * q;
        (((((A[0] * r + A[1]) * r + A[2]) * r + A[3]) * r + A[4]) * r + A[5]) * q
            / (((((B[0] * r + B[1]) * r + B[2]) * r + B[3]) * r + B[4]) * r + 1.0)
    } else {
        let q = (-2.0 * (1.0 - p).ln()).sqrt();
        -(((((C[0] * q + C[1]) * q + C[2]) * q + C[3]) * q + C[4]) * q + C[5])
            / ((((D[0] * q + D[1]) * q + D[2]) * q + D[3]) * q + 1.0)
    };
    let inv_sqrt_2pi = (2.0 * PI).sqrt().recip();
    for _ in 0..2 {
        let err = norm_cdf(x) - p;
        let pdf = inv_sqrt_2pi * (-0.5 * x * x).exp();
        if pdf > 0.0 {
            x -= err / pdf;
        }
    }
    x
}

/// Student-t inverse CDF matching `scipy.special.stdtrit(nu, p)`.
pub(crate) fn student_t_ppf(nu: f64, p: f64) -> f64 {
    let p = p.clamp(1e-14, 1.0 - 1e-14);
    if (p - 0.5).abs() < 1e-15 {
        return 0.0;
    }
    if nu > 1e7 {
        return norm_ppf(p);
    }
    let sign = if p < 0.5 { -1.0 } else { 1.0 };
    let target = if p < 0.5 { 1.0 - p } else { p };
    // Start from normal quantile scaled by Cornish-Fisher approximation
    let z = norm_ppf(target);
    let mut x = (z + (z.powi(3) + z) / (4.0 * nu)).max(1e-6);
    // Bracket the root on [lo, hi]
    let mut lo = 0.0;
    let mut hi = x.max(1.0);
    while student_t_cdf(nu, hi) < target && hi < 1e8 {
        hi *= 2.0;
    }
    x = x.clamp(lo, hi);
    for _ in 0..60 {
        let f = student_t_cdf(nu, x) - target;
        if f.abs() < 1e-13 {
            break;
        }
        if f < 0.0 {
            lo = x;
        } else {
            hi = x;
        }
        let pdf = student_t_pdf(nu, x);
        let cand = if pdf > 1e-300 {
            x - f / pdf
        } else {
            0.5 * (lo + hi)
        };
        x = if cand > lo && cand < hi {
            cand
        } else {
            0.5 * (lo + hi)
        };
        if (hi - lo) <= 1e-13 * (1.0 + x.abs()) {
            break;
        }
    }
    sign * x
}

/// Regularized lower incomplete gamma `P(a, x)`.
fn gamma_p(a: f64, x: f64) -> f64 {
    if x <= 0.0 {
        return 0.0;
    }
    if x < a + 1.0 {
        // Series representation
        let mut ap = a;
        let mut sum = 1.0 / a;
        let mut del = sum;
        for _ in 0..300 {
            ap += 1.0;
            del *= x / ap;
            sum += del;
            if del.abs() < sum.abs() * 1e-15 {
                break;
            }
        }
        (sum * (-x + a * x.ln() - libm::lgamma(a)).exp()).clamp(0.0, 1.0)
    } else {
        // Continued fraction for Q(a, x) = 1 - P(a, x)
        const FPMIN: f64 = 1e-300;
        let mut b = x + 1.0 - a;
        let mut c = 1.0 / FPMIN;
        let mut d = 1.0 / b;
        let mut h = d;
        for i in 1..=300 {
            let an = -(i as f64) * (i as f64 - a);
            b += 2.0;
            d = an * d + b;
            if d.abs() < FPMIN {
                d = FPMIN;
            }
            c = b + an / c;
            if c.abs() < FPMIN {
                c = FPMIN;
            }
            d = 1.0 / d;
            let del = d * c;
            h *= del;
            if (del - 1.0).abs() < 1e-15 {
                break;
            }
        }
        let q = ((-x + a * x.ln() - libm::lgamma(a)).exp() * h).clamp(0.0, 1.0);
        1.0 - q
    }
}

/// Chi-squared CDF `P(chi2_df <= x)`.
#[inline]
pub(crate) fn chi2_cdf(x: f64, df: f64) -> f64 {
    if x <= 0.0 {
        0.0
    } else {
        gamma_p(0.5 * df, 0.5 * x)
    }
}

/// Chi-squared PDF.
#[inline]
fn chi2_pdf(x: f64, df: f64) -> f64 {
    if x <= 0.0 {
        return 0.0;
    }
    let a = 0.5 * df;
    (a * (0.5f64).ln() + (a - 1.0) * x.ln() - 0.5 * x - libm::lgamma(a)).exp()
}

/// Chi-squared inverse CDF matching `scipy.stats.chi2.ppf(p, df)`.
pub(crate) fn chi2_ppf(p: f64, df: f64) -> f64 {
    let p = p.clamp(1e-14, 1.0 - 1e-14);
    let z = norm_ppf(p);
    // Wilson-Hilferty initial estimate
    let h = 2.0 / (9.0 * df);
    let wh = df * (1.0 - h + z * h.sqrt()).max(1e-4).powi(3);
    let mut lo = 0.0;
    let mut hi = wh.max(df).max(1.0);
    while chi2_cdf(hi, df) < p && hi < 1e12 {
        hi *= 2.0;
    }
    let mut x = wh.clamp(1e-12, hi);
    for _ in 0..80 {
        let f = chi2_cdf(x, df) - p;
        if f.abs() < 1e-13 {
            break;
        }
        if f < 0.0 {
            lo = x;
        } else {
            hi = x;
        }
        let pdf = chi2_pdf(x, df);
        let cand = if pdf > 1e-300 {
            x - f / pdf
        } else {
            0.5 * (lo + hi)
        };
        x = if cand > lo && cand < hi {
            cand
        } else {
            0.5 * (lo + hi)
        };
        if (hi - lo) <= 1e-13 * (1.0 + x) {
            break;
        }
    }
    x
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hermegauss_integrates_gaussian_moments_exactly() {
        let (nodes, weights) = hermegauss(32);
        let m0: f64 = weights.iter().sum();
        let m1: f64 = nodes.iter().zip(&weights).map(|(&x, &w)| x * w).sum();
        let m2: f64 = nodes.iter().zip(&weights).map(|(&x, &w)| x * x * w).sum();
        let m4: f64 = nodes
            .iter()
            .zip(&weights)
            .map(|(&x, &w)| x.powi(4) * w)
            .sum();
        assert!((m0 - 1.0).abs() < 1e-13);
        assert!(m1.abs() < 1e-13);
        assert!((m2 - 1.0).abs() < 1e-12);
        assert!((m4 - 3.0).abs() < 1e-11);
    }

    #[test]
    fn student_t_cdf_and_ppf_roundtrip() {
        for &nu in &[3.0, 5.5, 15.0, 120.0] {
            for &p in &[0.001, 0.05, 0.25, 0.5, 0.75, 0.95, 0.999] {
                let t = student_t_ppf(nu, p);
                let p2 = student_t_cdf(nu, t);
                assert!((p2 - p).abs() < 1e-11, "nu={nu}, p={p}, t={t}, p2={p2}");
            }
        }
        // Known exact value for nu=3, p=0.975 -> 3.182446305284263
        let t975 = student_t_ppf(3.0, 0.975);
        assert!((t975 - 3.182446305284263).abs() < 1e-9, "got {t975}");
    }

    #[test]
    fn chi2_ppf_roundtrip_and_reference_values() {
        for &df in &[3.0, 10.0, 53.0, 500.0] {
            for &p in &[0.01, 0.1, 0.5, 0.9, 0.99] {
                let x = chi2_ppf(p, df);
                let p2 = chi2_cdf(x, df);
                assert!((p2 - p).abs() < 1e-11, "df={df}, p={p}, x={x}, p2={p2}");
            }
        }
        // Known exact value for df=2: chi2(2) = Exp(1/2), ppf(p) = -2 ln(1 - p)
        for &p in &[0.1f64, 0.5, 0.9] {
            let expected = -2.0 * (1.0 - p).ln();
            assert!((chi2_ppf(p, 2.0) - expected).abs() < 1e-10);
        }
    }

    #[test]
    fn cholesky_solve_recovers_exact_solution() {
        let a = vec![4.0, 2.0, 1.0, 2.0, 5.0, 3.0, 1.0, 3.0, 6.0];
        let l = chol_with_jitter(&a, 3, 0.0).unwrap();
        let b = vec![1.0, 2.0, 3.0];
        let x = cholesky_solve(&l, 3, &b, 1);
        for i in 0..3 {
            let ax: f64 = (0..3).map(|j| a[i * 3 + j] * x[j]).sum();
            assert!((ax - b[i]).abs() < 1e-12);
        }
    }
}
