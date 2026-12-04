//! Pure-Rust statistical kernels for Kumo causal discovery and experimental design.

use rayon::prelude::*;

/// Compute normalized RBF-HSIC statistic and Gretton / Kazi-Aoual Gamma p-value.
///
/// Filters to pairs where both `x` and `y` are finite. Returns `(0.0, 1.0)`
/// when fewer than 12 valid observations exist or either input is constant.
pub(crate) fn hsic_rbf_gamma(x: &[f64], y: &[f64]) -> (f64, f64) {
    let mut xs = Vec::with_capacity(x.len().min(y.len()));
    let mut ys = Vec::with_capacity(x.len().min(y.len()));
    for (&xi, &yi) in x.iter().zip(y) {
        if xi.is_finite() && yi.is_finite() {
            xs.push(xi);
            ys.push(yi);
        }
    }
    let n = xs.len();
    if n < 12 {
        return (0.0, 1.0);
    }
    if !standardize(&mut xs) || !standardize(&mut ys) {
        return (0.0, 1.0);
    }

    let inv_2sx = 0.5 / median_sq_dist(&xs).max(1e-12);
    let inv_2sy = 0.5 / median_sq_dist(&ys).max(1e-12);

    let (k_mat, k_row, k_mean) = rbf_kernel_stats(&xs, inv_2sx);
    let (l_mat, l_row, l_mean) = rbf_kernel_stats(&ys, inv_2sy);

    let (tr_kl, tr_k, tr_l, s2_k, s2_l) = (0..n)
        .into_par_iter()
        .map(|i| {
            let row_off = i * n;
            let kr_i = k_row[i];
            let lr_i = l_row[i];
            let mut local_kl = 0.0f64;
            let mut local_s2k = 0.0f64;
            let mut local_s2l = 0.0f64;
            for j in 0..n {
                let kc = k_mat[row_off + j] - kr_i - k_row[j] + k_mean;
                let lc = l_mat[row_off + j] - lr_i - l_row[j] + l_mean;
                local_kl += kc * lc;
                local_s2k += kc * kc;
                local_s2l += lc * lc;
            }
            let k_diag = k_mat[row_off + i] - 2.0 * kr_i + k_mean;
            let l_diag = l_mat[row_off + i] - 2.0 * lr_i + l_mean;
            (local_kl, k_diag, l_diag, local_s2k, local_s2l)
        })
        .reduce(
            || (0.0, 0.0, 0.0, 0.0, 0.0),
            |a, b| (a.0 + b.0, a.1 + b.1, a.2 + b.2, a.3 + b.3, a.4 + b.4),
        );

    let den = (s2_k * s2_l).max(1e-30).sqrt();
    let norm_stat = tr_kl.max(0.0) / den;

    let nf = n as f64;
    let n1 = nf - 1.0;
    let n2 = nf - 2.0;
    let e_t = (tr_k * tr_l) / n1;
    let var_t = (2.0 * (s2_k - tr_k * tr_k / n1) * (s2_l - tr_l * tr_l / n1)) / (n1 * n2);
    if var_t <= 1e-30 || e_t <= 1e-30 || tr_kl <= 0.0 {
        return (norm_stat, 1.0);
    }

    let shape = (e_t * e_t) / var_t;
    let scale = var_t / e_t;
    let pval = gamma_sf(tr_kl / scale, shape).clamp(0.0, 1.0);
    (norm_stat, pval)
}

/// Compute per-row CRPS from observed targets and column-major predicted quantiles.
pub(crate) fn crps_quantiles(y: &[f64], quantiles: &[Vec<f64>], probs: &[f64]) -> Vec<f64> {
    let n = y.len();
    let k = probs.len();
    if n == 0 || k == 0 || quantiles.len() != k {
        return Vec::new();
    }
    let inv_k = 2.0 / k as f64;
    let mut out = vec![0.0f64; n];
    for (col, &p) in quantiles.iter().zip(probs) {
        let pm1 = p - 1.0;
        for ((acc, &yi), &qi) in out.iter_mut().zip(y).zip(col) {
            let diff = yi - qi;
            *acc += (p * diff).max(pm1 * diff);
        }
    }
    for v in &mut out {
        *v *= inv_k;
    }
    out
}

/// One-sided paired Student-t test of H0: mean(deltas) <= 0 vs H1: mean(deltas) > 0.
///
/// Returns `(mean, std, p_value)`.
pub(crate) fn paired_t_sf(deltas: &[f64]) -> (f64, f64, f64) {
    let valid: Vec<f64> = deltas.iter().copied().filter(|v| v.is_finite()).collect();
    let n = valid.len();
    if n < 2 {
        return (0.0, 0.0, 1.0);
    }
    let nf = n as f64;
    let mean = valid.iter().sum::<f64>() / nf;
    let var = valid.iter().map(|&v| (v - mean) * (v - mean)).sum::<f64>() / (nf - 1.0);
    let sd = var.sqrt();
    if !sd.is_finite() || sd < 1e-15 || mean <= 0.0 {
        return (mean, sd, 1.0);
    }
    let t_stat = mean / (sd / nf.sqrt());
    let df = nf - 1.0;
    let x = df / (df + t_stat * t_stat);
    let pval = 0.5 * reg_incomplete_beta(0.5 * df, 0.5, x);
    (mean, sd, pval.clamp(0.0, 1.0))
}

/// Tie-aware Spearman rank correlation for finite pairs.
pub(crate) fn spearman_corr(x: &[f64], y: &[f64]) -> f64 {
    let mut xs = Vec::new();
    let mut ys = Vec::new();
    for (&xi, &yi) in x.iter().zip(y) {
        if xi.is_finite() && yi.is_finite() {
            xs.push(xi);
            ys.push(yi);
        }
    }
    if xs.len() < 3 {
        return 0.0;
    }
    let rx = average_ranks(&xs);
    let ry = average_ranks(&ys);
    pearson(&rx, &ry)
}

/// Population standard deviation over finite values.
pub(crate) fn std_dev(values: &[f64]) -> f64 {
    let mut sum = 0.0;
    let mut count = 0usize;
    for &v in values {
        if v.is_finite() {
            sum += v;
            count += 1;
        }
    }
    if count < 2 {
        return 0.0;
    }
    let mean = sum / count as f64;
    let mut var = 0.0;
    for &v in values {
        if v.is_finite() {
            let d = v - mean;
            var += d * d;
        }
    }
    (var / count as f64).max(0.0).sqrt()
}

/// Linearly interpolated quantile of an already-sorted non-empty slice.
pub(crate) fn sorted_quantile(sorted: &[f64], p: f64) -> f64 {
    let n = sorted.len();
    if n == 0 {
        return 0.0;
    }
    let pos = p.clamp(0.0, 1.0) * (n - 1) as f64;
    let lo = pos.floor() as usize;
    let hi = (lo + 1).min(n - 1);
    let frac = pos - lo as f64;
    sorted[lo] * (1.0 - frac) + sorted[hi] * frac
}

/// Evenly spaced quantile grid across `[0.05, 0.95]`.
pub(crate) fn quantile_grid(values: &[f64], grid_size: usize) -> (Vec<f64>, Vec<f64>) {
    let probs: Vec<f64> = (0..grid_size)
        .map(|i| 0.05 + 0.90 * i as f64 / (grid_size - 1).max(1) as f64)
        .collect();
    let mut ordered: Vec<f64> = values.iter().copied().filter(|v| v.is_finite()).collect();
    if ordered.is_empty() {
        return (vec![0.0; grid_size], probs);
    }
    ordered.sort_by(f64::total_cmp);
    let grid = probs
        .iter()
        .map(|&p| sorted_quantile(&ordered, p))
        .collect();
    (grid, probs)
}

/// Classify functional shape and sign from sensitivity and Spearman monotonicity.
pub(crate) fn classify_shape(
    is_cat: bool,
    sensitivity: f64,
    monotonicity: Option<f64>,
) -> (&'static str, &'static str) {
    if sensitivity < 0.02 {
        return ("flat", "none");
    }
    if is_cat {
        return ("categorical", "categorical");
    }
    match monotonicity {
        None => ("categorical", "categorical"),
        Some(m) if m >= 0.85 => ("increasing", "positive"),
        Some(m) if m <= -0.85 => ("decreasing", "negative"),
        Some(m) if m >= 0.45 => ("mostly_increasing", "positive"),
        Some(m) if m <= -0.45 => ("mostly_decreasing", "negative"),
        Some(_) => ("non_monotone", "mixed"),
    }
}

fn standardize(values: &mut [f64]) -> bool {
    let n = values.len() as f64;
    let mean = values.iter().sum::<f64>() / n;
    let var = values.iter().map(|&v| (v - mean) * (v - mean)).sum::<f64>() / n;
    let sd = var.sqrt();
    if !sd.is_finite() || sd < 1e-12 {
        return false;
    }
    let inv = 1.0 / sd;
    for v in values {
        *v = (*v - mean) * inv;
    }
    true
}

fn median_sq_dist(xs: &[f64]) -> f64 {
    let n = xs.len();
    let mut dists = Vec::with_capacity(n * (n - 1) / 2);
    for i in 0..n {
        let xi = xs[i];
        for &xj in &xs[i + 1..] {
            let d = (xi - xj) * (xi - xj);
            if d > 0.0 {
                dists.push(d);
            }
        }
    }
    if dists.is_empty() {
        return 1.0;
    }
    let len = dists.len();
    let mid = len / 2;
    let (_, median, _) = dists.select_nth_unstable_by(mid, f64::total_cmp);
    let upper = *median;
    if len % 2 == 1 {
        upper
    } else {
        let lower = dists[..mid]
            .iter()
            .copied()
            .fold(f64::NEG_INFINITY, f64::max);
        0.5 * (lower + upper)
    }
}

fn rbf_kernel_stats(xs: &[f64], inv_2s: f64) -> (Vec<f64>, Vec<f64>, f64) {
    let n = xs.len();
    let inv_n = 1.0 / n as f64;
    let mut mat = vec![0.0f64; n * n];
    let mut row_means = vec![0.0f64; n];
    mat.par_chunks_exact_mut(n)
        .zip(row_means.par_iter_mut())
        .enumerate()
        .for_each(|(i, (row, row_mean))| {
            let xi = xs[i];
            let mut sum = 0.0f64;
            for (j, cell) in row.iter_mut().enumerate() {
                let d = xi - xs[j];
                let v = (-d * d * inv_2s).exp();
                *cell = v;
                sum += v;
            }
            *row_mean = sum * inv_n;
        });
    let total_mean = row_means.iter().sum::<f64>() * inv_n;
    (mat, row_means, total_mean)
}

fn average_ranks(values: &[f64]) -> Vec<f64> {
    let n = values.len();
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&a, &b| values[a].total_cmp(&values[b]));
    let mut ranks = vec![0.0f64; n];
    let mut i = 0;
    while i < n {
        let mut j = i + 1;
        while j < n && values[order[j]] == values[order[i]] {
            j += 1;
        }
        let avg = 0.5 * ((i + 1 + j) as f64);
        for &idx in &order[i..j] {
            ranks[idx] = avg;
        }
        i = j;
    }
    ranks
}

fn pearson(x: &[f64], y: &[f64]) -> f64 {
    let n = x.len() as f64;
    let mx = x.iter().sum::<f64>() / n;
    let my = y.iter().sum::<f64>() / n;
    let mut num = 0.0;
    let mut dx2 = 0.0;
    let mut dy2 = 0.0;
    for (&xi, &yi) in x.iter().zip(y) {
        let dx = xi - mx;
        let dy = yi - my;
        num += dx * dy;
        dx2 += dx * dx;
        dy2 += dy * dy;
    }
    let den = (dx2 * dy2).sqrt();
    if den <= 1e-15 {
        0.0
    } else {
        (num / den).clamp(-1.0, 1.0)
    }
}

fn gamma_sf(x: f64, a: f64) -> f64 {
    if x <= 0.0 {
        return 1.0;
    }
    if a <= 0.0 || !x.is_finite() || !a.is_finite() {
        return 0.0;
    }
    let ln_gamma_a = libm::lgamma(a);
    if x < a + 1.0 {
        let mut ap = a;
        let mut term = 1.0 / a;
        let mut sum = term;
        for _ in 0..400 {
            ap += 1.0;
            term *= x / ap;
            sum += term;
            if term.abs() <= sum.abs() * 1e-14 {
                break;
            }
        }
        let lower = sum * (-x + a * x.ln() - ln_gamma_a).exp();
        (1.0 - lower).clamp(0.0, 1.0)
    } else {
        let fpmin = 1e-300;
        let mut b = x + 1.0 - a;
        let mut c = 1.0 / fpmin;
        let mut d = 1.0 / b.max(fpmin);
        let mut h = d;
        for i in 1..=400 {
            let fi = i as f64;
            let an = -fi * (fi - a);
            b += 2.0;
            d = an * d + b;
            if d.abs() < fpmin {
                d = fpmin;
            }
            c = b + an / c;
            if c.abs() < fpmin {
                c = fpmin;
            }
            d = 1.0 / d;
            let del = d * c;
            h *= del;
            if (del - 1.0).abs() <= 1e-14 {
                break;
            }
        }
        ((-x + a * x.ln() - ln_gamma_a).exp() * h).clamp(0.0, 1.0)
    }
}

fn reg_incomplete_beta(a: f64, b: f64, x: f64) -> f64 {
    if x <= 0.0 {
        return 0.0;
    }
    if x >= 1.0 {
        return 1.0;
    }
    let ln_beta = libm::lgamma(a) + libm::lgamma(b) - libm::lgamma(a + b);
    let front = (a * x.ln() + b * (1.0 - x).ln() - ln_beta).exp();
    if x < (a + 1.0) / (a + b + 2.0) {
        front * betacf(a, b, x) / a
    } else {
        1.0 - front * betacf(b, a, 1.0 - x) / b
    }
}

fn betacf(a: f64, b: f64, x: f64) -> f64 {
    let fpmin = 1e-300;
    let qab = a + b;
    let qap = a + 1.0;
    let qam = a - 1.0;
    let mut c = 1.0;
    let mut d = 1.0 - qab * x / qap;
    if d.abs() < fpmin {
        d = fpmin;
    }
    d = 1.0 / d;
    let mut h = d;
    for m in 1..=300 {
        let mf = m as f64;
        let m2 = 2.0 * mf;
        let aa = mf * (b - mf) * x / ((qam + m2) * (a + m2));
        d = 1.0 + aa * d;
        if d.abs() < fpmin {
            d = fpmin;
        }
        c = 1.0 + aa / c;
        if c.abs() < fpmin {
            c = fpmin;
        }
        d = 1.0 / d;
        h *= d * c;

        let aa = -(a + mf) * (qab + mf) * x / ((a + m2) * (qap + m2));
        d = 1.0 + aa * d;
        if d.abs() < fpmin {
            d = fpmin;
        }
        c = 1.0 + aa / c;
        if c.abs() < fpmin {
            c = fpmin;
        }
        d = 1.0 / d;
        let del = d * c;
        h *= del;
        if (del - 1.0).abs() <= 1e-14 {
            break;
        }
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gamma_sf_matches_exact_values() {
        for &x in &[0.1_f64, 1.0, 2.5, 7.0] {
            let expected = (-x).exp();
            assert!((gamma_sf(x, 1.0) - expected).abs() < 1e-12);
        }
        for &x in &[0.5_f64, 2.0, 5.0, 12.0] {
            let expected = (1.0 + x) * (-x).exp();
            assert!((gamma_sf(x, 2.0) - expected).abs() < 1e-12);
        }
    }

    #[test]
    fn paired_t_matches_reference_quantiles() {
        let sd = 10.0f64.sqrt();
        let mut vals = vec![5.0; 5];
        vals.extend(vec![-1.0; 5]);
        let (mean, s, p) = paired_t_sf(&vals);
        assert!((mean - 2.0).abs() < 1e-12);
        assert!((s - sd).abs() < 1e-12);
        assert!((p - 0.0382764).abs() < 1e-5, "got p={p}");
    }

    #[test]
    fn hsic_distinguishes_independent_from_nonlinear_quadratic() {
        let mut state = 123456789u64;
        let mut next_u = || {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((state >> 11) as f64) / ((1u64 << 53) as f64) * 2.0 - 1.0
        };
        let n = 200;
        let x: Vec<f64> = (0..n).map(|_| next_u()).collect();
        let y_ind: Vec<f64> = (0..n).map(|_| next_u()).collect();
        let y_quad: Vec<f64> = x.iter().map(|&v| v * v + 0.1 * next_u()).collect();

        let (_, p_ind) = hsic_rbf_gamma(&x, &y_ind);
        let (s_quad, p_quad) = hsic_rbf_gamma(&x, &y_quad);
        assert!(p_ind > 0.05, "independent pair had p={p_ind}");
        assert!(
            s_quad > 0.05 && p_quad < 1e-6,
            "quadratic pair had s={s_quad}, p={p_quad}"
        );
    }

    #[test]
    fn spearman_handles_monotone_and_ties() {
        let x = vec![1.0, 2.0, 2.0, 4.0, 5.0];
        let y = vec![10.0, 20.0, 20.0, 40.0, 50.0];
        assert!((spearman_corr(&x, &y) - 1.0).abs() < 1e-12);
        let y_rev = vec![50.0, 40.0, 40.0, 20.0, 10.0];
        assert!((spearman_corr(&x, &y_rev) + 1.0).abs() < 1e-12);
    }
}
