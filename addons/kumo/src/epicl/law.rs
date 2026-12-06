//! EpICL predictive law and KumoEpi marginal-copula algebra in pure Rust:
//! epistemic/aleatoric decomposition, quantiles, credible intervals for E[Y|X],
//! marginal & joint log-densities, moment-matched function covariance, and joint sampling.

use std::f64::consts::PI;

use rand::RngExt;
use rand::SeedableRng;
use rand_chacha::ChaCha8Rng;

use super::gp::{ProcessDraw, SplineKnots};
use super::math::{
    chi2_ppf, chol_psd, chol_with_jitter, cholesky_solve, hermegauss, logsumexp, norm_cdf,
    student_t_cdf, student_t_ppf,
};

const N_GH: usize = 32;
const N_R: usize = 32;
const N_GRID: usize = 2048;
const TAIL: f64 = 1e-7;
const W_MIN: f64 = 1e-12;

const COPULA_TOL: f64 = 1e-6;
const COPULA_MIN_BETA: f64 = 0.01;
const COPULA_MAX_BETA: f64 = 100.0;
const COPULA_N_TAIL: usize = 20;
const COPULA_MIN_SLOPE: f64 = 1e-6;
const COPULA_MAX_SLOPE: f64 = 1e6;

/// Predictive moments per query row (in standardized target units).
pub(crate) struct SplitMoments {
    pub(crate) mean: Vec<f64>,
    pub(crate) epi2: Vec<f64>,
    pub(crate) alea2: Vec<f64>,
}

/// Law of total variance decomposition matching `epicl.law.split`.
pub(crate) fn split_moments(draws: &[ProcessDraw], n_bins: usize) -> SplitMoments {
    let t_rows = draws[0].mu.len();
    let (z, zw) = hermegauss(N_GH);
    let w_max = draws.iter().map(|d| d.weight).fold(0.0f64, f64::max);

    let mut mean = vec![0.0f64; t_rows];
    let mut m2 = vec![0.0f64; t_rows];
    let mut alea2 = vec![0.0f64; t_rows];
    let mut w_sum = 0.0f64;

    for d in draws {
        if d.weight < W_MIN * w_max {
            continue;
        }
        w_sum += d.weight;
        let r_raw: Vec<f64> = (0..N_R)
            .map(|i| (d.nu - 2.0) / chi2_ppf((i as f64 + 0.5) / N_R as f64, d.nu))
            .collect();
        let r_mean = r_raw.iter().sum::<f64>() / N_R as f64;
        let sqrt_rs: Vec<f64> = r_raw.iter().map(|&r| (r / r_mean).sqrt()).collect();

        for t in 0..t_rows {
            let knots = SplineKnots::from_params(&d.wp[t], n_bins);
            let mu = d.mu[t];
            let epi = d.var_f[t].max(0.0).sqrt();
            let sig = d.noise[t].max(0.0).sqrt();
            let mut m1_t = 0.0;
            let mut s2_t = 0.0;
            let mut va_t = 0.0;
            for &sr in &sqrt_rs {
                let mut e_mean = 0.0;
                let mut e_sq = 0.0;
                let mut va_r = 0.0;
                for i1 in 0..N_GH {
                    let base = mu + sr * epi * z[i1];
                    let mut ey = 0.0;
                    let mut ey2 = 0.0;
                    for i2 in 0..N_GH {
                        let y = knots.unwarp_scalar(base + sr * sig * z[i2]);
                        let w2 = zw[i2];
                        ey += y * w2;
                        ey2 += y * y * w2;
                    }
                    let w1 = zw[i1];
                    e_mean += ey * w1;
                    e_sq += ey * ey * w1;
                    va_r += (ey2 - ey * ey).max(0.0) * w1;
                }
                m1_t += e_mean;
                s2_t += e_sq;
                va_t += va_r;
            }
            let inv_nr = 1.0 / N_R as f64;
            mean[t] += d.weight * (m1_t * inv_nr);
            m2[t] += d.weight * (s2_t * inv_nr);
            alea2[t] += d.weight * (va_t * inv_nr);
        }
    }
    if w_sum > 0.0 {
        for t in 0..t_rows {
            mean[t] /= w_sum;
            m2[t] /= w_sum;
            alea2[t] /= w_sum;
        }
    }
    let epi2: Vec<f64> = (0..t_rows)
        .map(|t| (m2[t] - mean[t] * mean[t]).max(0.0))
        .collect();
    SplitMoments { mean, epi2, alea2 }
}

/// Linear interpolation of `x` on sorted increasing `(xp, fp)` clamped to endpoints.
#[inline]
fn interp_1d(x: f64, xp: &[f64], fp: &[f64]) -> f64 {
    let n = xp.len();
    if n == 0 {
        return 0.0;
    }
    if x <= xp[0] {
        return fp[0];
    }
    if x >= xp[n - 1] {
        return fp[n - 1];
    }
    let idx = xp.partition_point(|&v| v < x).clamp(1, n - 1);
    let x0 = xp[idx - 1];
    let x1 = xp[idx];
    let t = ((x - x0) / (x1 - x0).max(1e-300)).clamp(0.0, 1.0);
    fp[idx - 1] + t * (fp[idx] - fp[idx - 1])
}

/// Per-target mixture CDF grid `(edges_y, cdf_vals)` matching `epicl.law.mixture_grid`.
pub(crate) fn mixture_grid(draws: &[ProcessDraw], n_bins: usize) -> (Vec<Vec<f64>>, Vec<Vec<f64>>) {
    let t_rows = draws[0].mu.len();
    let w_sum: f64 = draws.iter().map(|d| d.weight).sum();
    let w_norm: Vec<f64> = draws.iter().map(|d| d.weight / w_sum).collect();
    let w_max = w_norm.iter().copied().fold(0.0f64, f64::max);
    let heaviest = w_norm
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.total_cmp(b.1))
        .map(|(i, _)| i)
        .unwrap_or(0);

    let q_tails: Vec<f64> = draws.iter().map(|d| student_t_ppf(d.nu, TAIL)).collect();
    let mut all_edges = Vec::with_capacity(t_rows);
    let mut all_cdf = Vec::with_capacity(t_rows);

    for t in 0..t_rows {
        let knots_r = SplineKnots::from_params(&draws[heaviest].wp[t], n_bins);
        let mut lo = f64::INFINITY;
        let mut hi = f64::NEG_INFINITY;
        let knots_all: Vec<SplineKnots> = draws
            .iter()
            .map(|d| SplineKnots::from_params(&d.wp[t], n_bins))
            .collect();
        for (k, d) in draws.iter().enumerate() {
            if w_norm[k] <= 1e-9 * w_max {
                continue;
            }
            let sc = ((d.var_f[t] + d.noise[t]) * (d.nu - 2.0) / d.nu)
                .max(1e-30)
                .sqrt();
            let y_lo = knots_all[k].unwarp_scalar(d.mu[t] + q_tails[k] * sc);
            let y_hi = knots_all[k].unwarp_scalar(d.mu[t] - q_tails[k] * sc);
            let (z_lo, _) = knots_r.warp_scalar(y_lo);
            let (z_hi, _) = knots_r.warp_scalar(y_hi);
            lo = lo.min(z_lo);
            hi = hi.max(z_hi);
        }
        let mut edges = Vec::with_capacity(N_GRID + 1);
        for g in 0..=N_GRID {
            let z_g = lo + (hi - lo) * (g as f64 / N_GRID as f64);
            edges.push(knots_r.unwarp_scalar(z_g));
        }
        let mut cdf = vec![0.0f64; N_GRID + 1];
        for (k, d) in draws.iter().enumerate() {
            let wk = w_norm[k];
            if wk <= 0.0 {
                continue;
            }
            let sc = ((d.var_f[t] + d.noise[t]) * (d.nu - 2.0) / d.nu)
                .max(1e-30)
                .sqrt();
            for g in 0..=N_GRID {
                let (z_val, _) = knots_all[k].warp_scalar(edges[g]);
                cdf[g] += wk * student_t_cdf(d.nu, (z_val - d.mu[t]) / sc);
            }
        }
        cdf[0] = 0.0;
        cdf[N_GRID] = 1.0;
        all_edges.push(edges);
        all_cdf.push(cdf);
    }
    (all_edges, all_cdf)
}

/// Marginal predictive quantiles `(T x alphas.len())` matching `epicl.law.quantiles`.
pub(crate) fn marginal_quantiles(
    draws: &[ProcessDraw],
    alphas: &[f64],
    n_bins: usize,
) -> Vec<Vec<f64>> {
    let t_rows = draws[0].mu.len();
    if draws.len() == 1 {
        let d = &draws[0];
        let t_qs: Vec<f64> = alphas
            .iter()
            .map(|&a| student_t_ppf(d.nu, a.clamp(1e-6, 1.0 - 1e-6)))
            .collect();
        let nu_scale = ((d.nu - 2.0) / d.nu).sqrt();
        let mut out = Vec::with_capacity(t_rows);
        for t in 0..t_rows {
            let knots = SplineKnots::from_params(&d.wp[t], n_bins);
            let sc = (d.var_f[t] + d.noise[t]).max(0.0).sqrt() * nu_scale;
            let row = t_qs
                .iter()
                .map(|&tq| knots.unwarp_scalar(d.mu[t] + sc * tq))
                .collect();
            out.push(row);
        }
        return out;
    }
    let (edges, cdfs) = mixture_grid(draws, n_bins);
    (0..t_rows)
        .map(|t| {
            alphas
                .iter()
                .map(|&a| interp_1d(a, &cdfs[t], &edges[t]))
                .collect()
        })
        .collect()
}

/// Exact quantiles of the posterior of the conditional mean `E[Y | X]` (epistemic credible intervals),
/// matching `epicl.law.mean_quantiles`.
pub(crate) fn mean_quantiles(
    draws: &[ProcessDraw],
    alphas: &[f64],
    n_bins: usize,
    n_r: usize,
) -> Vec<Vec<f64>> {
    let t_rows = draws[0].mu.len();
    let (e_nodes, e_weights) = hermegauss(N_GH);
    let n_a = 81;
    let a_grid: Vec<f64> = (0..n_a)
        .map(|i| -4.0 + 8.0 * (i as f64 / (n_a - 1) as f64))
        .collect();
    let w_max = draws.iter().map(|d| d.weight).fold(0.0f64, f64::max);

    let mut out = vec![vec![0.0f64; alphas.len()]; t_rows];
    for t in 0..t_rows {
        let mut tabs: Vec<Vec<f64>> = Vec::new();
        let mut weights: Vec<f64> = Vec::new();
        for d in draws {
            if d.weight <= 1e-6 * w_max {
                continue;
            }
            let knots = SplineKnots::from_params(&d.wp[t], n_bins);
            let mu = d.mu[t];
            let sf = d.var_f[t].max(0.0).sqrt();
            let sn = d.noise[t].max(0.0).sqrt();
            let r_raw: Vec<f64> = (0..n_r)
                .map(|i| (d.nu - 2.0) / chi2_ppf((i as f64 + 0.5) / n_r as f64, d.nu))
                .collect();
            let r_mean = r_raw.iter().sum::<f64>() / n_r as f64;
            for &r in &r_raw {
                let sr = (r / r_mean).sqrt();
                let mut tab = Vec::with_capacity(n_a);
                let mut running_max = f64::NEG_INFINITY;
                for &a_val in &a_grid {
                    let base = mu + sr * sf * a_val;
                    let mut ey = 0.0;
                    for j in 0..N_GH {
                        ey += knots.unwarp_scalar(base + sr * sn * e_nodes[j]) * e_weights[j];
                    }
                    running_max = running_max.max(ey);
                    tab.push(running_max);
                }
                tabs.push(tab);
                weights.push(d.weight / n_r as f64);
            }
        }
        let w_sum: f64 = weights.iter().sum();
        for w in &mut weights {
            *w /= w_sum;
        }
        let lo0 = tabs.iter().map(|tb| tb[0]).fold(f64::INFINITY, f64::min);
        let hi0 = tabs
            .iter()
            .map(|tb| tb[n_a - 1])
            .fold(f64::NEG_INFINITY, f64::max);
        for (ai, &alpha) in alphas.iter().enumerate() {
            let mut lo = lo0;
            let mut hi = hi0;
            for _ in 0..50 {
                let mid = 0.5 * (lo + hi);
                let cdf_val: f64 = tabs
                    .iter()
                    .zip(&weights)
                    .map(|(tb, &w)| w * norm_cdf(interp_1d(mid, tb, &a_grid)))
                    .sum();
                if cdf_val < alpha {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            out[t][ai] = 0.5 * (lo + hi);
        }
    }
    out
}

#[inline]
fn t_logpdf(r2: f64, logdet: f64, nu: f64, dim: usize) -> f64 {
    let df = dim as f64;
    libm::lgamma(0.5 * (nu + df))
        - libm::lgamma(0.5 * nu)
        - 0.5 * df * ((nu - 2.0) * PI).ln()
        - 0.5 * logdet
        - 0.5 * (nu + df) * (r2 / (nu - 2.0)).ln_1p()
}

/// Marginal log-density `log p(y_t | x_t)` per target (in standardized target units).
pub(crate) fn marginal_logpdf(draws: &[ProcessDraw], y: &[f64], n_bins: usize) -> Vec<f64> {
    let t_rows = y.len();
    let w_sum: f64 = draws.iter().map(|d| d.weight).sum();
    let mut out = Vec::with_capacity(t_rows);
    let mut lp = Vec::with_capacity(draws.len());
    for t in 0..t_rows {
        lp.clear();
        for d in draws {
            let w = d.weight / w_sum;
            if w <= 0.0 {
                continue;
            }
            let knots = SplineKnots::from_params(&d.wp[t], n_bins);
            let (z, jac) = knots.warp_scalar(y[t]);
            let tot = (d.var_f[t] + d.noise[t]).max(1e-30);
            let r2 = (z - d.mu[t]).powi(2) / tot;
            lp.push(w.ln() + t_logpdf(r2, tot.ln(), d.nu, 1) + jac);
        }
        out.push(logsumexp(&lp));
    }
    out
}

/// Marginal CDF (PIT) `P(Y_t <= y_t | x_t)` per target.
pub(crate) fn marginal_cdf(draws: &[ProcessDraw], y: &[f64], n_bins: usize) -> Vec<f64> {
    let t_rows = y.len();
    let w_sum: f64 = draws.iter().map(|d| d.weight).sum();
    let mut out = vec![0.0f64; t_rows];
    for d in draws {
        let w = d.weight / w_sum;
        if w <= 0.0 {
            continue;
        }
        for t in 0..t_rows {
            let knots = SplineKnots::from_params(&d.wp[t], n_bins);
            let (z, _) = knots.warp_scalar(y[t]);
            let sc = ((d.var_f[t] + d.noise[t]) * (d.nu - 2.0) / d.nu)
                .max(1e-30)
                .sqrt();
            out[t] += w * student_t_cdf(d.nu, (z - d.mu[t]) / sc);
        }
    }
    out
}

/// Joint log-density `log p(y_1, ..., y_T | x_1, ..., x_T)` (standardized target units).
pub(crate) fn joint_logpdf(draws: &[ProcessDraw], y: &[f64], n_bins: usize) -> Result<f64, String> {
    let t_rows = y.len();
    let w_sum: f64 = draws.iter().map(|d| d.weight).sum();
    let mut lp = Vec::with_capacity(draws.len());
    for d in draws {
        let w = d.weight / w_sum;
        if w <= 0.0 {
            continue;
        }
        let cov = d
            .cov
            .as_ref()
            .ok_or_else(|| "joint_logpdf requires joint covariance".to_string())?;
        let mut r = Vec::with_capacity(t_rows);
        let mut jac_sum = 0.0;
        for t in 0..t_rows {
            let knots = SplineKnots::from_params(&d.wp[t], n_bins);
            let (z, jac) = knots.warp_scalar(y[t]);
            r.push(z - d.mu[t]);
            jac_sum += jac;
        }
        let mut total_cov = cov.clone();
        for t in 0..t_rows {
            total_cov[t * t_rows + t] += d.noise[t];
        }
        let l = chol_with_jitter(&total_cov, t_rows, 0.0)?;
        let sol = cholesky_solve(&l, t_rows, &r, 1);
        let q: f64 = r.iter().zip(&sol).map(|(&a, &b)| a * b).sum();
        let logdet = 2.0 * (0..t_rows).map(|i| l[i * t_rows + i].ln()).sum::<f64>();
        lp.push(w.ln() + t_logpdf(q, logdet, d.nu, t_rows) + jac_sum);
    }
    Ok(logsumexp(&lp))
}

/// Moment-matched function covariance `(T x T)` in standardized y units, matching `epicl.law.function_cov`
/// plus diagonal normalization from `EpICLRegressor.predict_cov`.
pub(crate) fn predict_cov(
    draws: &[ProcessDraw],
    moments: &SplitMoments,
    n_bins: usize,
    include_noise: bool,
) -> Result<Vec<f64>, String> {
    let t_rows = moments.mean.len();
    let (xg, wg) = hermegauss(N_GH);
    let w_sum: f64 = draws.iter().map(|d| d.weight).sum();

    let mut ms: Vec<Vec<f64>> = Vec::with_capacity(draws.len());
    let mut js: Vec<Vec<f64>> = Vec::with_capacity(draws.len());
    let mut w_norm = Vec::with_capacity(draws.len());

    for d in draws {
        w_norm.push(d.weight / w_sum);
        let mut mk = vec![0.0f64; t_rows];
        let mut jk = vec![0.0f64; t_rows];
        for t in 0..t_rows {
            let knots = SplineKnots::from_params(&d.wp[t], n_bins);
            let sd = d.var_f[t].max(0.0).sqrt();
            let vals: Vec<f64> = xg
                .iter()
                .map(|&x| knots.unwarp_scalar(d.mu[t] + sd * x))
                .collect();
            let mean_t: f64 = vals.iter().zip(&wg).map(|(&v, &w)| v * w).sum();
            let var_t: f64 = vals
                .iter()
                .zip(&wg)
                .map(|(&v, &w)| (v - mean_t).powi(2) * w)
                .sum();
            mk[t] = mean_t;
            jk[t] = (var_t / d.var_f[t].max(1e-300)).sqrt();
        }
        ms.push(mk);
        js.push(jk);
    }

    let mut grand_mean = vec![0.0f64; t_rows];
    for (k, &wk) in w_norm.iter().enumerate() {
        for t in 0..t_rows {
            grand_mean[t] += wk * ms[k][t];
        }
    }

    let mut m_cov = vec![0.0f64; t_rows * t_rows];
    for (k, d) in draws.iter().enumerate() {
        let wk = w_norm[k];
        let cov_k = d
            .cov
            .as_ref()
            .ok_or_else(|| "predict_cov requires joint covariance".to_string())?;
        for i in 0..t_rows {
            let dm_i = ms[k][i] - grand_mean[i];
            for j in 0..t_rows {
                let dm_j = ms[k][j] - grand_mean[j];
                m_cov[i * t_rows + j] +=
                    wk * (js[k][i] * cov_k[i * t_rows + j] * js[k][j] + dm_i * dm_j);
            }
        }
    }
    // Symmetrize & rescale diagonal to exact moments.epi2 (matching EpICLRegressor.predict_cov)
    let scale: Vec<f64> = (0..t_rows)
        .map(|i| moments.epi2[i].max(0.0).sqrt() / m_cov[i * t_rows + i].max(1e-300).sqrt())
        .collect();
    let mut cov = vec![0.0f64; t_rows * t_rows];
    for i in 0..t_rows {
        for j in 0..t_rows {
            let sym = 0.5 * (m_cov[i * t_rows + j] + m_cov[j * t_rows + i]);
            cov[i * t_rows + j] = scale[i] * sym * scale[j];
        }
        if include_noise {
            cov[i * t_rows + i] += moments.alea2[i];
        }
    }
    Ok(cov)
}

/// Joint draws `(n_samples x T)` matching `epicl.law.sample`.
pub(crate) fn sample_joint(
    draws: &[ProcessDraw],
    n_samples: usize,
    include_noise: bool,
    n_bins: usize,
    seed: u64,
) -> Result<Vec<Vec<f64>>, String> {
    let t_rows = draws[0].mu.len();
    let mut rng = ChaCha8Rng::seed_from_u64(seed);
    let w_sum: f64 = draws.iter().map(|d| d.weight).sum();
    let mut cdf_w = Vec::with_capacity(draws.len());
    let mut acc = 0.0;
    for d in draws {
        acc += d.weight / w_sum;
        cdf_w.push(acc);
    }
    if let Some(last) = cdf_w.last_mut() {
        *last = 1.0;
    }

    let mut ks = Vec::with_capacity(n_samples);
    for _ in 0..n_samples {
        let u: f64 = rng.random();
        let k = cdf_w.partition_point(|&c| c < u).min(draws.len() - 1);
        ks.push(k);
    }

    let (e_nodes, e_weights) = hermegauss(N_GH);
    let mut out = vec![vec![0.0f64; t_rows]; n_samples];

    // Precompute Cholesky factors only for selected draws
    for (k, d) in draws.iter().enumerate() {
        let idxs: Vec<usize> = ks
            .iter()
            .enumerate()
            .filter_map(|(s, &dk)| (dk == k).then_some(s))
            .collect();
        if idxs.is_empty() {
            continue;
        }
        let cov = d
            .cov
            .as_ref()
            .ok_or_else(|| "sample_joint requires joint covariance".to_string())?;
        let l = chol_psd(cov, t_rows)?;
        let sigs: Vec<f64> = d.noise.iter().map(|&v| v.max(0.0).sqrt()).collect();
        let knots: Vec<SplineKnots> = (0..t_rows)
            .map(|t| SplineKnots::from_params(&d.wp[t], n_bins))
            .collect();

        for &s_idx in &idxs {
            let a_std = sample_normals(&mut rng, t_rows);
            // f = L * a_std
            let mut f = vec![0.0f64; t_rows];
            for i in 0..t_rows {
                let mut sum = 0.0;
                for j in 0..=i {
                    sum += l[i * t_rows + j] * a_std[j];
                }
                f[i] = sum;
            }
            let u_chi: f64 = rng.random::<f64>().clamp(1e-12, 1.0 - 1e-12);
            let r_sqrt = ((d.nu - 2.0) / chi2_ppf(u_chi, d.nu)).sqrt();
            if include_noise {
                let eps = sample_normals(&mut rng, t_rows);
                for t in 0..t_rows {
                    let z = d.mu[t] + r_sqrt * (f[t] + sigs[t] * eps[t]);
                    out[s_idx][t] = knots[t].unwarp_scalar(z);
                }
            } else {
                for t in 0..t_rows {
                    let base = d.mu[t] + r_sqrt * f[t];
                    let mut ey = 0.0;
                    for g in 0..N_GH {
                        ey += knots[t].unwarp_scalar(base + r_sqrt * sigs[t] * e_nodes[g])
                            * e_weights[g];
                    }
                    out[s_idx][t] = ey;
                }
            }
        }
    }
    Ok(out)
}

fn sample_normals(rng: &mut ChaCha8Rng, n: usize) -> Vec<f64> {
    let mut out = Vec::with_capacity(n);
    while out.len() < n {
        let u1: f64 = rng.random::<f64>().max(1e-15);
        let u2: f64 = rng.random::<f64>();
        let r = (-2.0_f64 * u1.ln()).sqrt();
        let theta = 2.0 * PI * u2;
        out.push(r * theta.cos());
        if out.len() < n {
            out.push(r * theta.sin());
        }
    }
    out
}

// ---------------------------------------------------------------------------
// KumoEpi copula: Kumo-Tabular's 999-quantile marginal law + EpICL dependence
// ---------------------------------------------------------------------------

/// Marginal quantile distribution from sorted quantiles `q (T x L)` at levels `1/(L+1) .. L/(L+1)`
/// with exponential tails fitted on the 20 outermost quantiles, matching `epicl.copula.QuantileLaw`.
pub(crate) struct QuantileLaw {
    pub(crate) q: Vec<Vec<f64>>,
    pub(crate) lv: Vec<f64>,
    pub(crate) bl: Vec<f64>,
    pub(crate) br: Vec<f64>,
    pub(crate) cl: Vec<f64>,
    pub(crate) cr: Vec<f64>,
    pub(crate) al: f64,
    pub(crate) ar: f64,
}

impl QuantileLaw {
    pub(crate) fn new(q: Vec<Vec<f64>>) -> Self {
        let t_rows = q.len();
        let l = q[0].len();
        let lv: Vec<f64> = (1..=l).map(|i| i as f64 / (l + 1) as f64).collect();
        let k = COPULA_N_TAIL.min(l / 4).max(2);
        let s_left: Vec<f64> = lv[..k].iter().map(|&v| v.max(COPULA_TOL).ln()).collect();
        let s_right: Vec<f64> = lv[l - k..]
            .iter()
            .map(|&v| (1.0 - v).max(COPULA_TOL).ln())
            .collect();
        let al = lv[0];
        let ar = lv[l - 1];
        let log_al = al.max(COPULA_TOL).ln();
        let log_1_ar = (1.0 - ar.min(1.0 - COPULA_TOL)).ln();

        let mut bl = Vec::with_capacity(t_rows);
        let mut br = Vec::with_capacity(t_rows);
        let mut cl = Vec::with_capacity(t_rows);
        let mut cr = Vec::with_capacity(t_rows);

        for row in &q {
            let b_l = ols_slope(&row[..k], &s_left)
                .abs()
                .clamp(COPULA_MIN_BETA, COPULA_MAX_BETA);
            let b_r = ols_slope(&row[l - k..], &s_right)
                .abs()
                .clamp(COPULA_MIN_BETA, COPULA_MAX_BETA);
            bl.push(b_l);
            br.push(b_r);
            cl.push(row[0] - b_l * log_al);
            cr.push(row[l - 1] + b_r * log_1_ar);
        }
        Self {
            q,
            lv,
            bl,
            br,
            cl,
            cr,
            al,
            ar,
        }
    }

    #[inline]
    pub(crate) fn icdf_row(&self, t: usize, p: f64) -> f64 {
        if p < self.al {
            return self.bl[t] * p.max(COPULA_TOL).ln() + self.cl[t];
        }
        if p > self.ar {
            return -self.br[t] * (1.0 - p).max(COPULA_TOL).ln() + self.cr[t];
        }
        let l = self.lv.len();
        let idx = self
            .lv
            .partition_point(|&v| v <= p)
            .saturating_sub(1)
            .min(l - 2);
        let denom = (self.lv[idx + 1] - self.lv[idx]).max(COPULA_TOL);
        let frac = ((p - self.lv[idx]) / denom).clamp(0.0, 1.0);
        if p >= self.ar {
            self.q[t][l - 1]
        } else {
            self.q[t][idx] + frac * (self.q[t][idx + 1] - self.q[t][idx])
        }
    }

    #[inline]
    pub(crate) fn cdf_row(&self, t: usize, y: f64) -> f64 {
        let row = &self.q[t];
        let l = row.len();
        if y < row[0] {
            return (((y - self.cl[t]) / self.bl[t]).min(0.0).exp()).min(self.al);
        }
        if y > row[l - 1] {
            return (1.0 - (-((y - self.cr[t]) / self.br[t]).max(0.0)).exp()).max(self.ar);
        }
        let idx = row
            .partition_point(|&v| v <= y)
            .saturating_sub(1)
            .min(l - 2);
        let dq = (row[idx + 1] - row[idx]).max(COPULA_TOL * 1e-6);
        let frac = ((y - row[idx]) / dq).clamp(0.0, 1.0);
        self.lv[idx] + frac * (self.lv[idx + 1] - self.lv[idx])
    }

    #[inline]
    pub(crate) fn logpdf_row(&self, t: usize, y: f64) -> f64 {
        let row = &self.q[t];
        let l = row.len();
        let p = self.cdf_row(t, y);
        let dq = if y < row[0] {
            self.bl[t] / p.max(COPULA_TOL)
        } else if y > row[l - 1] {
            self.br[t] / (1.0 - p).max(COPULA_TOL)
        } else {
            let idx = row
                .partition_point(|&v| v <= y)
                .saturating_sub(1)
                .min(l - 2);
            let step = (row[idx + 1] - row[idx]).max(COPULA_TOL * 1e-6);
            step / (self.lv[idx + 1] - self.lv[idx])
        };
        -dq.clamp(COPULA_MIN_SLOPE, COPULA_MAX_SLOPE).ln()
    }

    pub(crate) fn means(&self) -> Vec<f64> {
        let l = self.lv.len();
        (0..self.q.len())
            .map(|t| {
                let row = &self.q[t];
                let mut mid = 0.0;
                for i in 0..(l - 1) {
                    mid += (self.lv[i + 1] - self.lv[i]) * 0.5 * (row[i] + row[i + 1]);
                }
                self.al * (row[0] - self.bl[t]) + mid + (1.0 - self.ar) * (row[l - 1] + self.br[t])
            })
            .collect()
    }

    pub(crate) fn vars(&self) -> Vec<f64> {
        let means = self.means();
        let l = self.lv.len();
        (0..self.q.len())
            .map(|t| {
                let row = &self.q[t];
                let al = self.bl[t];
                let ar = -self.br[t];
                let mut mid = 0.0;
                for i in 0..(l - 1) {
                    let da = self.lv[i + 1] - self.lv[i];
                    mid += da * (row[i] * row[i] + row[i] * row[i + 1] + row[i + 1] * row[i + 1])
                        / 3.0;
                }
                let ez2 = self.al * (row[0] * row[0] - 2.0 * al * row[0] + 2.0 * al * al)
                    + mid
                    + (1.0 - self.ar)
                        * (row[l - 1] * row[l - 1] - 2.0 * ar * row[l - 1] + 2.0 * ar * ar);
                (ez2 - means[t] * means[t]).max(0.0)
            })
            .collect()
    }
}

fn ols_slope(q: &[f64], s: &[f64]) -> f64 {
    let n = s.len() as f64;
    let ms = s.iter().sum::<f64>() / n;
    let mq = q.iter().sum::<f64>() / n;
    let mut num = 0.0;
    let mut den = 0.0;
    for (&qi, &si) in q.iter().zip(s.iter()) {
        let ds = si - ms;
        num += (qi - mq) * ds;
        den += ds * ds;
    }
    num / (den / n).max(COPULA_TOL) / n
}

/// KumoEpi t-copula epistemic/aleatoric split for a single plain view (`epicl.copula.t_split`).
pub(crate) fn copula_t_split(law: &QuantileLaw, d: &ProcessDraw) -> SplitMoments {
    let n_gh = 20;
    let n_r = 8;
    let (z, w) = hermegauss(n_gh);
    let (zr, wr) = hermegauss(n_r);
    let dof = d.nu;
    let sr: Vec<f64> = zr
        .iter()
        .map(|&zv| (dof / chi2_ppf(norm_cdf(zv), dof)).sqrt())
        .collect();

    let means = law.means();
    let vars = law.vars();
    let t_rows = means.len();
    let mut epi2 = vec![0.0f64; t_rows];
    let mut alea2 = vec![0.0f64; t_rows];

    for t in 0..t_rows {
        let rho = (d.var_f[t] / (d.var_f[t] + d.noise[t]).max(1e-30)).clamp(0.0, 1.0);
        let sr_rho = rho.sqrt();
        let sr_1m = (1.0 - rho).sqrt();
        let mut e_table = vec![vec![0.0f64; n_gh]; n_r];
        let mut alea_t = 0.0;
        let mut grand_e = 0.0;
        for (ri, (&r_s, &vr)) in sr.iter().zip(&wr).enumerate() {
            for i1 in 0..n_gh {
                let mut ey = 0.0;
                let mut ys = [0.0f64; 20];
                for i2 in 0..n_gh {
                    let u = r_s * (sr_rho * z[i1] + sr_1m * z[i2]);
                    let y = law.icdf_row(t, student_t_cdf(dof, u));
                    ys[i2] = y;
                    ey += y * w[i2];
                }
                e_table[ri][i1] = ey;
                grand_e += vr * w[i1] * ey;
                let mut var_e = 0.0;
                for i2 in 0..n_gh {
                    var_e += (ys[i2] - ey).powi(2) * w[i2];
                }
                alea_t += vr * w[i1] * var_e;
            }
        }
        let mut epi_t = 0.0;
        for (ri, &vr) in wr.iter().enumerate() {
            for i1 in 0..n_gh {
                epi_t += vr * w[i1] * (e_table[ri][i1] - grand_e).powi(2);
            }
        }
        let s = vars[t] / (epi_t + alea_t).max(1e-300);
        epi2[t] = epi_t * s;
        alea2[t] = alea_t * s;
    }
    SplitMoments {
        mean: means,
        epi2,
        alea2,
    }
}

/// KumoEpi multi-view / latent copula split (`epicl.copula.mix_split`).
pub(crate) fn copula_mix_split(
    views: &[Vec<ProcessDraw>],
    law: &QuantileLaw,
    n_bins: usize,
) -> SplitMoments {
    if views.len() == 1 && views[0].len() == 1 {
        return copula_t_split(law, &views[0][0]);
    }
    let n_gh = 20;
    let n_r = 8;
    let (z, zw) = hermegauss(n_gh);
    let grids: Vec<(Vec<Vec<f64>>, Vec<Vec<f64>>)> =
        views.iter().map(|v| mixture_grid(v, n_bins)).collect();
    let w_max = views
        .iter()
        .flat_map(|v| v.iter().map(|d| d.weight))
        .fold(0.0f64, f64::max);

    let means = law.means();
    let vars = law.vars();
    let t_rows = means.len();
    let mut m1 = vec![0.0f64; t_rows];
    let mut m2 = vec![0.0f64; t_rows];
    let mut alea = vec![0.0f64; t_rows];
    let mut w_sum = 0.0f64;

    for (v_draws, (edges, cdfs)) in views.iter().zip(&grids) {
        for d in v_draws {
            if d.weight <= 1e-6 * w_max {
                continue;
            }
            let r_raw: Vec<f64> = (0..n_r)
                .map(|i| (d.nu - 2.0) / chi2_ppf((i as f64 + 0.5) / n_r as f64, d.nu))
                .collect();
            let r_mean = r_raw.iter().sum::<f64>() / n_r as f64;
            let wr = d.weight / n_r as f64;
            for &r in &r_raw {
                let sr = (r / r_mean).sqrt();
                w_sum += wr;
                for t in 0..t_rows {
                    let knots = SplineKnots::from_params(&d.wp[t], n_bins);
                    let mu = d.mu[t];
                    let sf = d.var_f[t].max(0.0).sqrt();
                    let sn = d.noise[t].max(0.0).sqrt();
                    let mut e_m1 = 0.0;
                    let mut e_m2 = 0.0;
                    let mut va_r = 0.0;
                    for i1 in 0..n_gh {
                        let base = mu + sr * sf * z[i1];
                        let mut ey = 0.0;
                        let mut ey2 = 0.0;
                        for i2 in 0..n_gh {
                            let y_hat = knots.unwarp_scalar(base + sr * sn * z[i2]);
                            let rank =
                                interp_1d(y_hat, &edges[t], &cdfs[t]).clamp(1e-12, 1.0 - 1e-12);
                            let y = law.icdf_row(t, rank);
                            let w2 = zw[i2];
                            ey += y * w2;
                            ey2 += y * y * w2;
                        }
                        let w1 = zw[i1];
                        e_m1 += ey * w1;
                        e_m2 += ey * ey * w1;
                        va_r += (ey2 - ey * ey).max(0.0) * w1;
                    }
                    m1[t] += wr * e_m1;
                    m2[t] += wr * e_m2;
                    alea[t] += wr * va_r;
                }
            }
        }
    }
    let mut epi2 = vec![0.0f64; t_rows];
    let mut alea2 = vec![0.0f64; t_rows];
    for t in 0..t_rows {
        let mean_t = m1[t] / w_sum;
        let e2 = (m2[t] / w_sum - mean_t * mean_t).max(0.0);
        let a2 = alea[t] / w_sum;
        let s = vars[t] / (e2 + a2).max(1e-300);
        epi2[t] = e2 * s;
        alea2[t] = a2 * s;
    }
    SplitMoments {
        mean: means,
        epi2,
        alea2,
    }
}

/// KumoEpi copula mean credible intervals (`epicl.copula.mean_quantiles`).
pub(crate) fn copula_mean_quantiles(
    views: &[Vec<ProcessDraw>],
    law: &QuantileLaw,
    alphas: &[f64],
    n_bins: usize,
    n_r: usize,
) -> Vec<Vec<f64>> {
    let t_rows = law.q.len();
    let (e_nodes, e_weights) = hermegauss(N_GH);
    let n_a = 81;
    let a_grid: Vec<f64> = (0..n_a)
        .map(|i| -4.0 + 8.0 * (i as f64 / (n_a - 1) as f64))
        .collect();
    let grids: Vec<(Vec<Vec<f64>>, Vec<Vec<f64>>)> =
        views.iter().map(|v| mixture_grid(v, n_bins)).collect();
    let w_max = views
        .iter()
        .flat_map(|v| v.iter().map(|d| d.weight))
        .fold(0.0f64, f64::max);

    let mut out = vec![vec![0.0f64; alphas.len()]; t_rows];
    for t in 0..t_rows {
        let mut tabs: Vec<Vec<f64>> = Vec::new();
        let mut weights: Vec<f64> = Vec::new();
        for (v_draws, (edges, cdfs)) in views.iter().zip(&grids) {
            for d in v_draws {
                if d.weight <= 1e-6 * w_max {
                    continue;
                }
                let knots = SplineKnots::from_params(&d.wp[t], n_bins);
                let mu = d.mu[t];
                let sf = d.var_f[t].max(0.0).sqrt();
                let sn = d.noise[t].max(0.0).sqrt();
                let r_raw: Vec<f64> = (0..n_r)
                    .map(|i| (d.nu - 2.0) / chi2_ppf((i as f64 + 0.5) / n_r as f64, d.nu))
                    .collect();
                let r_mean = r_raw.iter().sum::<f64>() / n_r as f64;
                for &r in &r_raw {
                    let sr = (r / r_mean).sqrt();
                    let mut tab = Vec::with_capacity(n_a);
                    let mut running_max = f64::NEG_INFINITY;
                    for &a_val in &a_grid {
                        let base = mu + sr * sf * a_val;
                        let mut ey = 0.0;
                        for j in 0..N_GH {
                            let y_hat = knots.unwarp_scalar(base + sr * sn * e_nodes[j]);
                            let rank =
                                interp_1d(y_hat, &edges[t], &cdfs[t]).clamp(1e-12, 1.0 - 1e-12);
                            ey += law.icdf_row(t, rank) * e_weights[j];
                        }
                        running_max = running_max.max(ey);
                        tab.push(running_max);
                    }
                    tabs.push(tab);
                    weights.push(d.weight / n_r as f64);
                }
            }
        }
        let w_sum: f64 = weights.iter().sum();
        for w in &mut weights {
            *w /= w_sum;
        }
        let lo0 = tabs.iter().map(|tb| tb[0]).fold(f64::INFINITY, f64::min);
        let hi0 = tabs
            .iter()
            .map(|tb| tb[n_a - 1])
            .fold(f64::NEG_INFINITY, f64::max);
        for (ai, &alpha) in alphas.iter().enumerate() {
            let mut lo = lo0;
            let mut hi = hi0;
            for _ in 0..50 {
                let mid = 0.5 * (lo + hi);
                let cdf_val: f64 = tabs
                    .iter()
                    .zip(&weights)
                    .map(|(tb, &w)| w * norm_cdf(interp_1d(mid, tb, &a_grid)))
                    .sum();
                if cdf_val < alpha {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            out[t][ai] = 0.5 * (lo + hi);
        }
    }
    out
}

/// KumoEpi copula joint log-density (`epicl.copula.joint_logpdf`).
pub(crate) fn copula_joint_logpdf(
    views: &[Vec<ProcessDraw>],
    law: &QuantileLaw,
    y: &[f64],
    n_bins: usize,
) -> Result<f64, String> {
    let t_rows = y.len();
    let grids: Vec<(Vec<Vec<f64>>, Vec<Vec<f64>>)> =
        views.iter().map(|v| mixture_grid(v, n_bins)).collect();
    let u: Vec<f64> = (0..t_rows)
        .map(|t| law.cdf_row(t, y[t]).clamp(1e-12, 1.0 - 1e-12))
        .collect();
    let mut logc = Vec::with_capacity(views.len());
    for (v_draws, (edges, cdfs)) in views.iter().zip(&grids) {
        let h: Vec<f64> = if v_draws.len() == 1 {
            let d = &v_draws[0];
            let nu_scale = ((d.nu - 2.0) / d.nu).sqrt();
            (0..t_rows)
                .map(|t| {
                    let knots = SplineKnots::from_params(&d.wp[t], n_bins);
                    let sc = (d.var_f[t] + d.noise[t]).max(1e-30).sqrt() * nu_scale;
                    knots.unwarp_scalar(d.mu[t] + sc * student_t_ppf(d.nu, u[t]))
                })
                .collect()
        } else {
            (0..t_rows)
                .map(|t| interp_1d(u[t], &cdfs[t], &edges[t]))
                .collect()
        };
        let jlp = joint_logpdf(v_draws, &h, n_bins)?;
        let mlp_sum: f64 = marginal_logpdf(v_draws, &h, n_bins).into_iter().sum();
        logc.push(jlp - mlp_sum);
    }
    let marginal_sum: f64 = (0..t_rows).map(|t| law.logpdf_row(t, y[t])).sum();
    Ok(marginal_sum + logsumexp(&logc) - (views.len() as f64).ln())
}

/// KumoEpi copula predictive covariance (`epicl.copula.function_cov` + diagonal normalization).
pub(crate) fn copula_predict_cov(
    views: &[Vec<ProcessDraw>],
    law: &QuantileLaw,
    moments: &SplitMoments,
    n_bins: usize,
    include_noise: bool,
) -> Result<Vec<f64>, String> {
    let t_rows = moments.mean.len();
    let (xg, wg) = hermegauss(N_GH);
    let grids: Vec<(Vec<Vec<f64>>, Vec<Vec<f64>>)> =
        views.iter().map(|v| mixture_grid(v, n_bins)).collect();
    let w_sum: f64 = views.iter().flat_map(|v| v.iter().map(|d| d.weight)).sum();

    let mut flat_draws: Vec<&ProcessDraw> = Vec::new();
    let mut ms: Vec<Vec<f64>> = Vec::new();
    let mut js: Vec<Vec<f64>> = Vec::new();
    let mut w_norm: Vec<f64> = Vec::new();

    for (v_draws, (edges, cdfs)) in views.iter().zip(&grids) {
        for d in v_draws {
            flat_draws.push(d);
            w_norm.push(d.weight / w_sum);
            let mut mk = vec![0.0f64; t_rows];
            let mut jk = vec![0.0f64; t_rows];
            for t in 0..t_rows {
                let knots = SplineKnots::from_params(&d.wp[t], n_bins);
                let sd = d.var_f[t].max(0.0).sqrt();
                let vals: Vec<f64> = xg
                    .iter()
                    .map(|&x| {
                        let yh = knots.unwarp_scalar(d.mu[t] + sd * x);
                        let rank = interp_1d(yh, &edges[t], &cdfs[t]).clamp(1e-12, 1.0 - 1e-12);
                        law.icdf_row(t, rank)
                    })
                    .collect();
                let mean_t: f64 = vals.iter().zip(&wg).map(|(&v, &w)| v * w).sum();
                let var_t: f64 = vals
                    .iter()
                    .zip(&wg)
                    .map(|(&v, &w)| (v - mean_t).powi(2) * w)
                    .sum();
                mk[t] = mean_t;
                jk[t] = (var_t / d.var_f[t].max(1e-300)).sqrt();
            }
            ms.push(mk);
            js.push(jk);
        }
    }

    let mut grand_mean = vec![0.0f64; t_rows];
    for (k, &wk) in w_norm.iter().enumerate() {
        for t in 0..t_rows {
            grand_mean[t] += wk * ms[k][t];
        }
    }
    let mut m_cov = vec![0.0f64; t_rows * t_rows];
    for (k, d) in flat_draws.iter().enumerate() {
        let wk = w_norm[k];
        let cov_k = d
            .cov
            .as_ref()
            .ok_or_else(|| "predict_cov requires joint covariance".to_string())?;
        for i in 0..t_rows {
            let dm_i = ms[k][i] - grand_mean[i];
            for j in 0..t_rows {
                let dm_j = ms[k][j] - grand_mean[j];
                m_cov[i * t_rows + j] +=
                    wk * (js[k][i] * cov_k[i * t_rows + j] * js[k][j] + dm_i * dm_j);
            }
        }
    }
    let scale: Vec<f64> = (0..t_rows)
        .map(|i| moments.epi2[i].max(0.0).sqrt() / m_cov[i * t_rows + i].max(1e-300).sqrt())
        .collect();
    let mut cov = vec![0.0f64; t_rows * t_rows];
    for i in 0..t_rows {
        for j in 0..t_rows {
            let sym = 0.5 * (m_cov[i * t_rows + j] + m_cov[j * t_rows + i]);
            cov[i * t_rows + j] = scale[i] * sym * scale[j];
        }
        if include_noise {
            cov[i * t_rows + i] += moments.alea2[i];
        }
    }
    Ok(cov)
}

/// KumoEpi copula joint draws (`epicl.copula.mix_sample`).
pub(crate) fn copula_sample_joint(
    views: &[Vec<ProcessDraw>],
    law: &QuantileLaw,
    n_samples: usize,
    include_noise: bool,
    n_bins: usize,
    seed: u64,
) -> Result<Vec<Vec<f64>>, String> {
    let t_rows = law.q.len();
    let grids: Vec<(Vec<Vec<f64>>, Vec<Vec<f64>>)> =
        views.iter().map(|v| mixture_grid(v, n_bins)).collect();
    let mut flat: Vec<(&ProcessDraw, usize)> = Vec::new();
    for (vi, v_draws) in views.iter().enumerate() {
        for d in v_draws {
            flat.push((d, vi));
        }
    }
    let mut rng = ChaCha8Rng::seed_from_u64(seed);
    let w_sum: f64 = flat.iter().map(|(d, _)| d.weight).sum();
    let mut cdf_w = Vec::with_capacity(flat.len());
    let mut acc = 0.0;
    for (d, _) in &flat {
        acc += d.weight / w_sum;
        cdf_w.push(acc);
    }
    if let Some(last) = cdf_w.last_mut() {
        *last = 1.0;
    }

    let mut ks = Vec::with_capacity(n_samples);
    for _ in 0..n_samples {
        let u: f64 = rng.random();
        ks.push(cdf_w.partition_point(|&c| c < u).min(flat.len() - 1));
    }
    let (e_nodes, e_weights) = hermegauss(N_GH);
    let mut out = vec![vec![0.0f64; t_rows]; n_samples];

    for (idx_f, &(d, vi)) in flat.iter().enumerate() {
        let idxs: Vec<usize> = ks
            .iter()
            .enumerate()
            .filter_map(|(s, &dk)| (dk == idx_f).then_some(s))
            .collect();
        if idxs.is_empty() {
            continue;
        }
        let cov = d
            .cov
            .as_ref()
            .ok_or_else(|| "sample_joint requires joint covariance".to_string())?;
        let l = chol_psd(cov, t_rows)?;
        let sigs: Vec<f64> = d.noise.iter().map(|&v| v.max(0.0).sqrt()).collect();
        let knots: Vec<SplineKnots> = (0..t_rows)
            .map(|t| SplineKnots::from_params(&d.wp[t], n_bins))
            .collect();
        let (edges, cdfs) = &grids[vi];

        for &s_idx in &idxs {
            let a_std = sample_normals(&mut rng, t_rows);
            let mut f = vec![0.0f64; t_rows];
            for i in 0..t_rows {
                let mut sum = 0.0;
                for j in 0..=i {
                    sum += l[i * t_rows + j] * a_std[j];
                }
                f[i] = sum;
            }
            let u_chi: f64 = rng.random::<f64>().clamp(1e-12, 1.0 - 1e-12);
            let r_sqrt = ((d.nu - 2.0) / chi2_ppf(u_chi, d.nu)).sqrt();
            if include_noise {
                let eps = sample_normals(&mut rng, t_rows);
                for t in 0..t_rows {
                    let yh = knots[t].unwarp_scalar(d.mu[t] + r_sqrt * (f[t] + sigs[t] * eps[t]));
                    let rank = interp_1d(yh, &edges[t], &cdfs[t]).clamp(1e-12, 1.0 - 1e-12);
                    out[s_idx][t] = law.icdf_row(t, rank);
                }
            } else {
                for t in 0..t_rows {
                    let base = d.mu[t] + r_sqrt * f[t];
                    let mut ey = 0.0;
                    for g in 0..N_GH {
                        let yh = knots[t].unwarp_scalar(base + r_sqrt * sigs[t] * e_nodes[g]);
                        let rank = interp_1d(yh, &edges[t], &cdfs[t]).clamp(1e-12, 1.0 - 1e-12);
                        ey += law.icdf_row(t, rank) * e_weights[g];
                    }
                    out[s_idx][t] = ey;
                }
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::super::math::norm_ppf;
    use super::*;

    #[test]
    fn split_moments_matches_exact_unwarped_student_t_decomposition() {
        let n_bins = 8;
        let zero_wp = vec![0.0f64; 3 * n_bins - 1];
        // With identity warp, epi2 == var_f and alea2 == noise exactly!
        let draw = ProcessDraw {
            weight: 1.0,
            nu: 25.0,
            mu: vec![0.5, -1.2],
            var_f: vec![0.3, 0.8],
            noise: vec![0.2, 0.4],
            wp: vec![zero_wp.clone(), zero_wp],
            cov: Some(vec![0.3, 0.1, 0.1, 0.8]),
        };
        let sp = split_moments(&[draw.clone()], n_bins);
        for t in 0..2 {
            assert!((sp.mean[t] - draw.mu[t]).abs() < 1e-10);
            assert!((sp.epi2[t] - draw.var_f[t]).abs() < 1e-10);
            assert!((sp.alea2[t] - draw.noise[t]).abs() < 1e-10);
        }
        // Mean credible intervals must be strictly narrower than full predictive intervals
        let pred_q = marginal_quantiles(&[draw.clone()], &[0.05, 0.95], n_bins);
        let mean_q = mean_quantiles(&[draw], &[0.05, 0.95], n_bins, 8);
        for t in 0..2 {
            assert!(mean_q[t][1] - mean_q[t][0] < pred_q[t][1] - pred_q[t][0]);
            assert!(mean_q[t][0] < sp.mean[t] && sp.mean[t] < mean_q[t][1]);
        }
    }

    #[test]
    fn quantile_law_normal_roundtrip_and_copula_t_split_conserves_variance() {
        let l = 999;
        let q_row: Vec<f64> = (1..=l)
            .map(|i| 2.0 + 1.5 * norm_ppf(i as f64 / (l + 1) as f64))
            .collect();
        let law = QuantileLaw::new(vec![q_row]);
        assert!((law.means()[0] - 2.0).abs() < 1e-2);
        assert!((law.vars()[0] - 2.25).abs() < 0.05);
        for &p in &[0.01, 0.1, 0.5, 0.9, 0.99] {
            let y = law.icdf_row(0, p);
            let p2 = law.cdf_row(0, y);
            assert!((p2 - p).abs() < 1e-4, "p={p}, y={y}, p2={p2}");
        }
        let draw = ProcessDraw {
            weight: 1.0,
            nu: 30.0,
            mu: vec![0.0],
            var_f: vec![0.4],
            noise: vec![0.6],
            wp: vec![vec![0.0; 23]],
            cov: None,
        };
        let sp = copula_t_split(&law, &draw);
        assert!((sp.epi2[0] + sp.alea2[0] - law.vars()[0]).abs() < 1e-12);
        assert!(sp.epi2[0] > 0.0 && sp.alea2[0] > 0.0);
    }
}
