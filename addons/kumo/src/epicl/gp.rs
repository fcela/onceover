//! EpICL deep-GP algebra: KVV kernel, Durkan rational-quadratic spline warp,
//! pre-factorized context Student-t process conditioning (exact and RFF).

use rand::SeedableRng;
use rand_chacha::ChaCha8Rng;
use std::f64::consts::PI;

use super::math::{chol_with_jitter, cholesky_solve, softplus, solve_lower};

pub(crate) const MIN_SIGMA: f64 = 1e-3;
pub(crate) const SPLINE_RANGE: f64 = 4.0;
pub(crate) const MIN_BIN: f64 = 1e-3;
pub(crate) const MIN_DERIV: f64 = 1e-3;

#[inline]
fn d_shift() -> f64 {
    ((1.0 - MIN_DERIV).exp() - 1.0).ln()
}

/// Head channel widths per row: `(gp_channels = 3 + rank, warp_channels = 3 * n_bins - 1)`.
#[inline]
pub(crate) fn widths(rank: usize, n_bins: usize) -> (usize, usize) {
    (3 + rank, 3 * n_bins - 1)
}

/// Rational-quadratic spline knots `(xk, yk, d)` of length `n_bins + 1` each.
pub(crate) struct SplineKnots {
    pub(crate) xk: Vec<f64>,
    pub(crate) yk: Vec<f64>,
    pub(crate) d: Vec<f64>,
}

impl SplineKnots {
    pub(crate) fn from_params(p: &[f64], n_bins: usize) -> Self {
        let span = 2.0 * SPLINE_RANGE;
        let w = softmax_scaled(&p[..n_bins], n_bins, span);
        let h = softmax_scaled(&p[n_bins..2 * n_bins], n_bins, span);
        let shift = d_shift();
        let mut d = Vec::with_capacity(n_bins + 1);
        d.push(1.0);
        for &raw in &p[2 * n_bins..3 * n_bins - 1] {
            d.push(MIN_DERIV + softplus(raw + shift));
        }
        d.push(1.0);

        let mut xk = Vec::with_capacity(n_bins + 1);
        let mut yk = Vec::with_capacity(n_bins + 1);
        let mut cx = 0.0;
        let mut cy = 0.0;
        xk.push(-SPLINE_RANGE);
        yk.push(-SPLINE_RANGE);
        for i in 0..n_bins {
            cx += w[i];
            cy += h[i];
            xk.push(cx - SPLINE_RANGE);
            yk.push(cy - SPLINE_RANGE);
        }
        Self { xk, yk, d }
    }

    /// Forward warp `z = w(y)` and `log |w'(y)|` for a single scalar `y`.
    #[inline]
    pub(crate) fn warp_scalar(&self, y: f64) -> (f64, f64) {
        let n_bins = self.xk.len() - 1;
        if y <= self.xk[0] || y >= self.xk[n_bins] {
            return (y, 0.0);
        }
        let idx = search_bin(&self.xk, y, n_bins);
        let x0 = self.xk[idx];
        let x1 = self.xk[idx + 1];
        let y0 = self.yk[idx];
        let y1 = self.yk[idx + 1];
        let d0 = self.d[idx];
        let d1 = self.d[idx + 1];
        let s = (y1 - y0) / (x1 - x0);
        let xi = ((y - x0) / (x1 - x0)).clamp(0.0, 1.0);
        let den = s + (d1 + d0 - 2.0 * s) * xi * (1.0 - xi);
        let out = y0 + (y1 - y0) * (s * xi * xi + d0 * xi * (1.0 - xi)) / den;
        let num_deriv =
            s * s * (d1 * xi * xi + 2.0 * s * xi * (1.0 - xi) + d0 * (1.0 - xi).powi(2));
        let logdet = num_deriv.ln() - 2.0 * den.ln();
        (out, logdet)
    }

    /// Inverse warp `y = w^{-1}(z)` for a single scalar `z`.
    #[inline]
    pub(crate) fn unwarp_scalar(&self, z: f64) -> f64 {
        let n_bins = self.yk.len() - 1;
        if z <= self.yk[0] || z >= self.yk[n_bins] {
            return z;
        }
        let idx = search_bin(&self.yk, z, n_bins);
        let x0 = self.xk[idx];
        let x1 = self.xk[idx + 1];
        let y0 = self.yk[idx];
        let y1 = self.yk[idx + 1];
        let d0 = self.d[idx];
        let d1 = self.d[idx + 1];
        let s = (y1 - y0) / (x1 - x0);
        let dy = z - y0;
        let a = (y1 - y0) * (s - d0) + dy * (d1 + d0 - 2.0 * s);
        let b = (y1 - y0) * d0 - dy * (d1 + d0 - 2.0 * s);
        let c = -s * dy;
        let disc = (b * b - 4.0 * a * c).max(0.0).sqrt();
        let xi = (2.0 * c / (-b - disc)).clamp(0.0, 1.0);
        x0 + xi * (x1 - x0)
    }
}

fn softmax_scaled(raw: &[f64], n_bins: usize, span: f64) -> Vec<f64> {
    let m = raw.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let mut exps: Vec<f64> = raw.iter().map(|&v| (v - m).exp()).collect();
    let sum: f64 = exps.iter().sum();
    let scale = 1.0 - MIN_BIN * n_bins as f64;
    for v in &mut exps {
        *v = (MIN_BIN + scale * (*v / sum)) * span;
    }
    exps
}

#[inline]
fn search_bin(knots: &[f64], val: f64, n_bins: usize) -> usize {
    // Equivalent to `(searchsorted(knots, val) - 1).clamp(0, n_bins - 1)`
    let pos = knots.partition_point(|&k| k < val);
    pos.saturating_sub(1).min(n_bins - 1)
}

/// Reflect warp parameters for a sign-flipped target: `y -> -w(-y)`.
pub(crate) fn reflect_warp(p: &[f64], n_bins: usize) -> Vec<f64> {
    let mut out = Vec::with_capacity(p.len());
    out.extend(p[..n_bins].iter().rev().copied());
    out.extend(p[n_bins..2 * n_bins].iter().rev().copied());
    out.extend(p[2 * n_bins..3 * n_bins - 1].iter().rev().copied());
    out
}

/// Deterministic RFF parameters `(w: dim x rank, b: dim)` seeded with 0.
pub(crate) struct RffBasis {
    pub(crate) dim: usize,
    pub(crate) rank: usize,
    pub(crate) w: Vec<f64>,
    pub(crate) b: Vec<f64>,
}

impl RffBasis {
    pub(crate) fn new(rank: usize, dim: usize) -> Self {
        use rand::RngExt;
        let mut rng = ChaCha8Rng::seed_from_u64(0);
        // Box-Muller standard normal draws for W (dim x rank)
        let mut w = Vec::with_capacity(dim * rank);
        let total = dim * rank;
        while w.len() < total {
            let u1: f64 = rng.random::<f64>().max(1e-15);
            let u2: f64 = rng.random::<f64>();
            let r = (-2.0_f64 * u1.ln()).sqrt();
            let theta = 2.0 * PI * u2;
            w.push(r * theta.cos());
            if w.len() < total {
                w.push(r * theta.sin());
            }
        }
        let b: Vec<f64> = (0..dim).map(|_| 2.0 * PI * rng.random::<f64>()).collect();
        Self { dim, rank, w, b }
    }

    /// Project rows `(rows x rank)` with amplitudes `v (rows)` -> `(rows x dim)`.
    pub(crate) fn project(&self, phi: &[f64], v: &[f64], rows: usize) -> Vec<f64> {
        let scale = (2.0 / self.dim as f64).sqrt();
        let mut out = vec![0.0f64; rows * self.dim];
        for r in 0..rows {
            let p_row = &phi[r * self.rank..(r + 1) * self.rank];
            let vr = v[r] * scale;
            for d in 0..self.dim {
                let w_row = &self.w[d * self.rank..(d + 1) * self.rank];
                let dot: f64 = p_row.iter().zip(w_row).map(|(&a, &b)| a * b).sum();
                out[r * self.dim + d] = vr * (dot + self.b[d]).cos();
            }
        }
        out
    }
}

/// Extract `(m, sigma, phi_scaled, v)` from head output rows `(rows x channels)`.
fn extract_kvv(
    out: &[f32],
    rows: usize,
    channels: usize,
    rank: usize,
) -> (Vec<f64>, Vec<f64>, Vec<f64>, Vec<f64>) {
    let inv_sqrt_r = (rank as f64).sqrt().recip();
    let mut m = Vec::with_capacity(rows);
    let mut s = Vec::with_capacity(rows);
    let mut phi = Vec::with_capacity(rows * rank);
    let mut v = Vec::with_capacity(rows);
    for r in 0..rows {
        let row = &out[r * channels..(r + 1) * channels];
        m.push(f64::from(row[0]));
        s.push(MIN_SIGMA + softplus(f64::from(row[1])));
        v.push(f64::from(row[2]));
        for k in 0..rank {
            phi.push(f64::from(row[3 + k]) * inv_sqrt_r);
        }
    }
    (m, s, phi, v)
}

/// Evaluate `k(x_i, x'_j) = v_i v'_j exp(-0.5 ||phi_i - phi'_j||^2)`.
#[inline]
fn kvv_entry(phi1: &[f64], v1: f64, phi2: &[f64], v2: f64) -> f64 {
    let mut d2 = 0.0;
    for (&a, &b) in phi1.iter().zip(phi2.iter()) {
        let diff = a - b;
        d2 += diff * diff;
    }
    v1 * v2 * (-0.5 * d2).exp()
}

/// Pre-factorized context GP state for one view (and one latent draw),
/// computed once at fit time so repeated queries avoid re-factorizing `K_cc`.
pub(crate) enum ContextFactor {
    Exact {
        phi_c: Vec<f64>,
        v_c: Vec<f64>,
        l_c: Vec<f64>,
        alpha: Vec<f64>,
    },
    Rff {
        basis: RffBasis,
        lm: Vec<f64>,
        a_c_t_k_inv_r: Vec<f64>,
    },
}

pub(crate) struct CachedContextGp {
    pub(crate) n: usize,
    pub(crate) rank: usize,
    pub(crate) n_bins: usize,
    pub(crate) nu_post: f64,
    pub(crate) f_scale: f64,
    pub(crate) log_evidence: f64,
    pub(crate) factor: ContextFactor,
}

impl CachedContextGp {
    /// Precompute context GP factorisation, `alpha`, `beta`, Student-t scale `f_scale`,
    /// and log marginal evidence `ev` from the context-copy head outputs `out_c` (`n x channels`)
    /// and standardized context labels `y_c` (`n`).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn build(
        out_c: &[f32],
        y_c: &[f64],
        nu_prior: f64,
        rank: usize,
        n_bins: usize,
        jit: f64,
        rff_dim: Option<usize>,
    ) -> Result<Self, String> {
        let n = y_c.len();
        let (hw, ww) = widths(rank, n_bins);
        let channels = hw + ww;
        if out_c.len() != n * channels {
            return Err(format!(
                "EpICL context head output size mismatch: got {}, expected {}",
                out_c.len(),
                n * channels
            ));
        }
        let (m_c, s_c, phi_c, v_c) = extract_kvv(out_c, n, channels, rank);

        // Warp each context label through its own learned rational-quadratic spline
        let mut z_c = Vec::with_capacity(n);
        let mut jac_c_sum = 0.0;
        let mut wp_buf = vec![0.0f64; ww];
        for i in 0..n {
            let row = &out_c[i * channels..(i + 1) * channels];
            for j in 0..ww {
                wp_buf[j] = f64::from(row[hw + j]);
            }
            let knots = SplineKnots::from_params(&wp_buf, n_bins);
            let (z, logdet) = knots.warp_scalar(y_c[i]);
            z_c.push(z);
            jac_c_sum += logdet;
        }
        let resid: Vec<f64> = (0..n).map(|i| z_c[i] - m_c[i]).collect();

        let (factor, beta, half_logdet) = if let Some(dim) = rff_dim {
            let basis = RffBasis::new(rank, dim);
            let a_c = basis.project(&phi_c, &v_c, n);
            let d_inv: Vec<f64> = s_c.iter().map(|&s| 1.0 / (s * s)).collect();
            // M = I + A_c^T D^{-1} A_c (dim x dim)
            let mut m_mat = vec![0.0f64; dim * dim];
            for d in 0..dim {
                m_mat[d * dim + d] = 1.0;
            }
            for i in 0..n {
                let row = &a_c[i * dim..(i + 1) * dim];
                let di = d_inv[i];
                for p in 0..dim {
                    let a_di = row[p] * di;
                    for q in 0..=p {
                        m_mat[p * dim + q] += a_di * row[q];
                    }
                }
            }
            for p in 0..dim {
                for q in (p + 1)..dim {
                    m_mat[p * dim + q] = m_mat[q * dim + p];
                }
            }
            let lm = chol_with_jitter(&m_mat, dim, jit)?;
            // rhs = A_c^T D^{-1} resid (dim)
            let mut rhs = vec![0.0f64; dim];
            for i in 0..n {
                let row = &a_c[i * dim..(i + 1) * dim];
                let w = d_inv[i] * resid[i];
                for d in 0..dim {
                    rhs[d] += row[d] * w;
                }
            }
            let au = cholesky_solve(&lm, dim, &rhs, 1);
            let quad_r: f64 = (0..n).map(|i| resid[i] * resid[i] * d_inv[i]).sum();
            let quad_u: f64 = rhs.iter().zip(&au).map(|(&a, &b)| a * b).sum();
            let beta = (quad_r - quad_u).max(0.0);
            let half_logdet = (0..dim).map(|d| lm[d * dim + d].ln()).sum::<f64>()
                + s_c.iter().map(|&s| s.ln()).sum::<f64>();
            (
                ContextFactor::Rff {
                    basis,
                    lm,
                    a_c_t_k_inv_r: au,
                },
                beta,
                half_logdet,
            )
        } else {
            let mut k_cc = vec![0.0f64; n * n];
            for i in 0..n {
                let pi = &phi_c[i * rank..(i + 1) * rank];
                let vi = v_c[i];
                k_cc[i * n + i] = vi * vi + s_c[i] * s_c[i];
                for j in (i + 1)..n {
                    let pj = &phi_c[j * rank..(j + 1) * rank];
                    let val = kvv_entry(pi, vi, pj, v_c[j]);
                    k_cc[i * n + j] = val;
                    k_cc[j * n + i] = val;
                }
            }
            let l_c = chol_with_jitter(&k_cc, n, jit)?;
            let alpha = cholesky_solve(&l_c, n, &resid, 1);
            let beta: f64 = resid.iter().zip(&alpha).map(|(&r, &a)| r * a).sum();
            let half_logdet: f64 = (0..n).map(|i| l_c[i * n + i].ln()).sum();
            (
                ContextFactor::Exact {
                    phi_c,
                    v_c,
                    l_c,
                    alpha,
                },
                beta,
                half_logdet,
            )
        };

        let nf = n as f64;
        let f_scale = ((nu_prior + beta - 2.0) / (nu_prior + nf - 2.0)).max(1e-3);
        let log_evidence = jac_c_sum + libm::lgamma(0.5 * (nu_prior + nf))
            - libm::lgamma(0.5 * nu_prior)
            - 0.5 * nf * ((nu_prior - 2.0) * PI).ln()
            - half_logdet
            - 0.5 * (nu_prior + nf) * (beta / (nu_prior - 2.0)).ln_1p();

        Ok(Self {
            n,
            rank,
            n_bins,
            nu_post: nu_prior + nf,
            f_scale,
            log_evidence,
            factor,
        })
    }

    /// Condition on `T` target rows given their EpICL head outputs `out_t` (`T x channels`).
    /// Returns one `ProcessDraw` in standardized (possibly sign-reflected) target space.
    pub(crate) fn condition_targets(
        &self,
        out_t: &[f32],
        t_rows: usize,
        jit: f64,
        joint: bool,
        target_sign: f64,
    ) -> Result<ProcessDraw, String> {
        let (hw, ww) = widths(self.rank, self.n_bins);
        let channels = hw + ww;
        if out_t.len() != t_rows * channels {
            return Err("EpICL target head output size mismatch".into());
        }
        let (m_t, s_t, phi_t, v_t) = extract_kvv(out_t, t_rows, channels, self.rank);

        let mut mu = vec![0.0f64; t_rows];
        let mut var_f = vec![0.0f64; t_rows];
        let mut cov_opt: Option<Vec<f64>> = None;

        match &self.factor {
            ContextFactor::Exact {
                phi_c,
                v_c,
                l_c,
                alpha,
            } => {
                let n = self.n;
                // K_tc^T has shape (n x t_rows) so we can run one solve_lower(L_c, K_tc^T)
                let mut k_ct = vec![0.0f64; n * t_rows];
                for t in 0..t_rows {
                    let pt = &phi_t[t * self.rank..(t + 1) * self.rank];
                    let vt = v_t[t];
                    let mut mean_shift = 0.0;
                    for c in 0..n {
                        let pc = &phi_c[c * self.rank..(c + 1) * self.rank];
                        let kval = kvv_entry(pt, vt, pc, v_c[c]);
                        k_ct[c * t_rows + t] = kval;
                        mean_shift += kval * alpha[c];
                    }
                    mu[t] = m_t[t] + mean_shift;
                }
                // V = L_c^{-1} K_ct  (n x t_rows);  K_tc (K_cc + S_c)^{-1} K_ct = V^T V
                let v_mat = solve_lower(l_c, n, &k_ct, t_rows);
                if joint {
                    let mut cov = vec![0.0f64; t_rows * t_rows];
                    for i in 0..t_rows {
                        let pi = &phi_t[i * self.rank..(i + 1) * self.rank];
                        let vi = v_t[i];
                        for j in i..t_rows {
                            let pj = &phi_t[j * self.rank..(j + 1) * self.rank];
                            let k_ij = if i == j {
                                vi * vi
                            } else {
                                kvv_entry(pi, vi, pj, v_t[j])
                            };
                            let mut dot = 0.0;
                            for c in 0..n {
                                dot += v_mat[c * t_rows + i] * v_mat[c * t_rows + j];
                            }
                            let val = (k_ij - dot) * self.f_scale;
                            cov[i * t_rows + j] = val;
                            cov[j * t_rows + i] = val;
                        }
                        let diag = cov[i * t_rows + i].max(0.0);
                        cov[i * t_rows + i] = diag;
                        var_f[i] = diag;
                    }
                    cov_opt = Some(cov);
                } else {
                    for i in 0..t_rows {
                        let mut dot = 0.0;
                        for c in 0..n {
                            let v_ci = v_mat[c * t_rows + i];
                            dot += v_ci * v_ci;
                        }
                        var_f[i] = ((v_t[i] * v_t[i] - dot) * self.f_scale).max(0.0);
                    }
                }
            }
            ContextFactor::Rff {
                basis,
                lm,
                a_c_t_k_inv_r,
            } => {
                let dim = basis.dim;
                let a_t = basis.project(&phi_t, &v_t, t_rows);
                for i in 0..t_rows {
                    let row = &a_t[i * dim..(i + 1) * dim];
                    let shift: f64 = row.iter().zip(a_c_t_k_inv_r).map(|(&a, &b)| a * b).sum();
                    mu[i] = m_t[i] + shift;
                }
                // Solve L_m W = A_t^T (dim x t_rows)
                let mut a_t_trans = vec![0.0f64; dim * t_rows];
                for i in 0..t_rows {
                    for d in 0..dim {
                        a_t_trans[d * t_rows + i] = a_t[i * dim + d];
                    }
                }
                let w_mat = solve_lower(lm, dim, &a_t_trans, t_rows);
                if joint {
                    let mut cov = vec![0.0f64; t_rows * t_rows];
                    for i in 0..t_rows {
                        for j in i..t_rows {
                            let mut dot = 0.0;
                            for d in 0..dim {
                                dot += w_mat[d * t_rows + i] * w_mat[d * t_rows + j];
                            }
                            let val = dot * self.f_scale;
                            cov[i * t_rows + j] = val;
                            cov[j * t_rows + i] = val;
                        }
                        let diag = cov[i * t_rows + i].max(0.0);
                        cov[i * t_rows + i] = diag;
                        var_f[i] = diag;
                    }
                    cov_opt = Some(cov);
                } else {
                    for i in 0..t_rows {
                        let mut dot = 0.0;
                        for d in 0..dim {
                            let w_di = w_mat[d * t_rows + i];
                            dot += w_di * w_di;
                        }
                        var_f[i] = (dot * self.f_scale).max(0.0);
                    }
                }
            }
        }

        // Student-t scaled noise variance + training jitter (matching model.py line 205)
        let mut noise: Vec<f64> = s_t.iter().map(|&s| s * s * self.f_scale).collect();
        if jit > 0.0 && t_rows > 0 {
            let mean_tot = var_f
                .iter()
                .zip(&noise)
                .map(|(&vf, &sn)| vf + sn)
                .sum::<f64>()
                / t_rows as f64;
            let add = jit * mean_tot.max(1.0);
            for sn in &mut noise {
                *sn += add;
            }
        }

        // Target warp parameters (reflected if target_sign < 0)
        let mut wp = Vec::with_capacity(t_rows);
        for i in 0..t_rows {
            let row = &out_t[i * channels..(i + 1) * channels];
            let p: Vec<f64> = row[hw..hw + ww].iter().map(|&x| f64::from(x)).collect();
            if target_sign < 0.0 {
                wp.push(reflect_warp(&p, self.n_bins));
                mu[i] = -mu[i];
            } else {
                wp.push(p);
            }
        }

        Ok(ProcessDraw {
            weight: 1.0,
            nu: self.nu_post,
            mu,
            var_f,
            noise,
            wp,
            cov: cov_opt,
        })
    }
}

/// One weighted Student-t process component in warped space over `T` targets.
#[derive(Clone)]
pub(crate) struct ProcessDraw {
    pub(crate) weight: f64,
    pub(crate) nu: f64,
    pub(crate) mu: Vec<f64>,
    pub(crate) var_f: Vec<f64>,
    pub(crate) noise: Vec<f64>,
    pub(crate) wp: Vec<Vec<f64>>,
    pub(crate) cov: Option<Vec<f64>>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spline_warp_identity_at_zeros_and_exact_roundtrip() {
        let n_bins = 32;
        let zeros = vec![0.0f64; 3 * n_bins - 1];
        let id = SplineKnots::from_params(&zeros, n_bins);
        for &y in &[-5.0, -3.5, -1.2, 0.0, 0.7, 3.9, 5.5] {
            let (z, ld) = id.warp_scalar(y);
            assert!((z - y).abs() < 1e-12, "y={y}, z={z}");
            assert!(ld.abs() < 1e-12, "y={y}, ld={ld}");
            let y2 = id.unwarp_scalar(z);
            assert!((y2 - y).abs() < 1e-12);
        }

        // Non-trivial skewed/curved warp parameters
        let p: Vec<f64> = (0..(3 * n_bins - 1))
            .map(|i| 0.4 * ((i as f64 * 0.73).sin()))
            .collect();
        let knots = SplineKnots::from_params(&p, n_bins);
        for &y in &[-4.5, -3.2, -1.7, -0.3, 0.0, 0.85, 2.4, 3.8, 4.5] {
            let (z, ld) = knots.warp_scalar(y);
            let y2 = knots.unwarp_scalar(z);
            assert!(
                (y2 - y).abs() < 1e-10,
                "roundtrip failed: y={y}, z={z}, y2={y2}"
            );
            // Finite-difference check on log-derivative inside (-4, 4)
            if y.abs() < 3.95 {
                let eps = 1e-6;
                let (zp, _) = knots.warp_scalar(y + eps);
                let (zm, _) = knots.warp_scalar(y - eps);
                let fd = ((zp - zm) / (2.0 * eps)).ln();
                assert!((fd - ld).abs() < 1e-6, "y={y}, fd={fd}, ld={ld}");
            }
        }

        // Reflection property: w_refl(y) == -w(-y)
        let refl = SplineKnots::from_params(&reflect_warp(&p, n_bins), n_bins);
        for &y in &[-3.1, -0.9, 0.4, 2.7] {
            let (z_refl, _) = refl.warp_scalar(y);
            let (z_neg, _) = knots.warp_scalar(-y);
            assert!((z_refl + z_neg).abs() < 1e-12);
        }
    }

    #[test]
    fn exact_gp_posterior_recovers_linear_noiseless_signal() {
        let rank = 4;
        let n_bins = 8;
        let (hw, ww) = widths(rank, n_bins);
        let channels = hw + ww;
        let n = 12;
        let mut out_c = vec![0.0f32; n * channels];
        let mut y_c = Vec::with_capacity(n);
        for i in 0..n {
            let x = -2.0 + 4.0 * (i as f64) / ((n - 1) as f64);
            y_c.push(0.5 * x);
            let row = &mut out_c[i * channels..(i + 1) * channels];
            row[0] = 0.0; // prior mean
            row[1] = -8.0; // small noise
            row[2] = 2.0; // amplitude
            row[3] = x as f32;
        }
        let cached = CachedContextGp::build(&out_c, &y_c, 5.0, rank, n_bins, 1e-5, None).unwrap();
        // Query at x = 0.0 (in-distribution) and x = 6.0 (far OOD)
        let mut out_t = vec![0.0f32; 2 * channels];
        for (idx, &xq) in [0.0f64, 6.0f64].iter().enumerate() {
            let row = &mut out_t[idx * channels..(idx + 1) * channels];
            row[0] = 0.0;
            row[1] = -8.0;
            row[2] = 2.0;
            row[3] = xq as f32;
        }
        let draw = cached
            .condition_targets(&out_t, 2, 1e-5, true, 1.0)
            .unwrap();
        assert!(
            draw.mu[0].abs() < 0.05,
            "in-dist mean should be ~0, got {}",
            draw.mu[0]
        );
        assert!(
            draw.var_f[1] > draw.var_f[0] * 10.0,
            "epistemic variance far OOD ({}) must exceed in-distribution ({})",
            draw.var_f[1],
            draw.var_f[0]
        );
    }
}
