//! Two questions the target-shapes pass asks of each numeric predictor
//! beyond "step or curve" (issue #482):
//!
//! - **Does a continuous hinge fit?** `y = a + b*x + d*max(0, x - c)`:
//!   one straight line up to the cut `c` and a second, joined line
//!   after it. The cut is located on the fit half of the rows, then
//!   frozen; the validation half compares the hinge with a straight
//!   line, with a line plus a jump (a step), and with a cubic
//!   polynomial (a smooth curve). The hinge is reported only when it
//!   improves on the line materially and beats both alternatives; when
//!   it beats the line but not the step or the curve, the pass
//!   abstains and counts the predictor as ambiguous.
//! - **Does the numeric order of an integer predictor help?** A
//!   predictor with 13 to 200 repeated integer values may be a set of
//!   labels coded as numbers. The pass asks whether the level means
//!   differ reproducibly (fit-half means predict validation rows
//!   better than one overall mean), whether adjacent levels differ as
//!   much as arbitrary pairs of levels once sampling noise is taken
//!   out, and whether per-level means beat smoothers that pool
//!   neighbouring levels. All three together say the order carries no
//!   information and the values behave like category labels.
//!
//! Every row of the complete pairs is assigned to the fit or the
//! validation half by a hash of its row index, before any search, so
//! the assignment is the same for every predictor and every run.
//! Reporting bars on validation statistics are calibrated across the
//! predictors searched: with `m` predictors evaluated for a question,
//! the paired improvement statistic must reach the one-sided normal
//! quantile at `alpha / m` (Bonferroni, `alpha = 0.01`).

/// The half a row belongs to: `true` for the fit half. A splitmix64
/// hash of the row index, so the halves are fixed before any search,
/// shared by every predictor, and independent of row order patterns.
pub fn fit_half(row: usize) -> bool {
    let mut z = (row as u64).wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^= z >> 31;
    z & 1 == 0
}

/// The reporting bar for `m` predictors searched: the one-sided
/// standard normal quantile at `alpha / m`.
pub fn calibrated_bar(alpha: f64, m: usize) -> f64 {
    crate::hotspots::inv_normal_cdf(1.0 - alpha / m.max(1) as f64)
}

/// Paired improvement statistic of model B over model A from their
/// squared errors on the same rows: the mean of `a - b` over its
/// standard error. Positive when B predicts better.
pub fn paired_t(a: &[f64], b: &[f64]) -> f64 {
    let n = a.len();
    if n < 2 {
        return 0.0;
    }
    let d: Vec<f64> = a.iter().zip(b).map(|(x, y)| x - y).collect();
    let nf = n as f64;
    let mean = d.iter().sum::<f64>() / nf;
    let var = d.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / (nf - 1.0);
    if var <= 0.0 {
        return if mean > 0.0 { f64::INFINITY } else { 0.0 };
    }
    mean / (var / nf).sqrt()
}

/// Solve the square system `a * x = b` by Gaussian elimination with
/// partial pivoting; `None` when it is singular.
fn solve(mut a: Vec<Vec<f64>>, mut b: Vec<f64>) -> Option<Vec<f64>> {
    let n = b.len();
    let scale = a
        .iter()
        .flat_map(|r| r.iter())
        .fold(0.0f64, |m, v| m.max(v.abs()));
    if scale == 0.0 || !scale.is_finite() {
        return None;
    }
    for col in 0..n {
        let piv = (col..n).max_by(|&i, &j| a[i][col].abs().total_cmp(&a[j][col].abs()))?;
        if a[piv][col].abs() <= scale * 1e-12 {
            return None;
        }
        a.swap(col, piv);
        b.swap(col, piv);
        for row in col + 1..n {
            let f = a[row][col] / a[col][col];
            for k in col..n {
                a[row][k] -= f * a[col][k];
            }
            b[row] -= f * b[col];
        }
    }
    let mut x = vec![0.0; n];
    for row in (0..n).rev() {
        let s: f64 = (row + 1..n).map(|k| a[row][k] * x[k]).sum();
        x[row] = (b[row] - s) / a[row][row];
    }
    x.iter().all(|v| v.is_finite()).then_some(x)
}

/// Least squares on the given design columns (an intercept is not
/// added); returns the coefficients.
fn ols(cols: &[Vec<f64>], y: &[f64]) -> Option<Vec<f64>> {
    let p = cols.len();
    let mut a = vec![vec![0.0; p]; p];
    let mut b = vec![0.0; p];
    for i in 0..p {
        for j in i..p {
            let s: f64 = cols[i].iter().zip(&cols[j]).map(|(u, v)| u * v).sum();
            a[i][j] = s;
            a[j][i] = s;
        }
        b[i] = cols[i].iter().zip(y).map(|(u, v)| u * v).sum();
    }
    solve(a, b)
}

/// Rows of one predictor's complete pairs, split into halves.
pub struct Halves {
    pub fit_x: Vec<f64>,
    pub fit_y: Vec<f64>,
    pub val_x: Vec<f64>,
    pub val_y: Vec<f64>,
}

impl Halves {
    pub fn new(rows: &[usize], x: &[f64], y: &[f64]) -> Self {
        let mut h = Halves {
            fit_x: Vec::new(),
            fit_y: Vec::new(),
            val_x: Vec::new(),
            val_y: Vec::new(),
        };
        for (k, &r) in rows.iter().enumerate() {
            if fit_half(r) {
                h.fit_x.push(x[k]);
                h.fit_y.push(y[k]);
            } else {
                h.val_x.push(x[k]);
                h.val_y.push(y[k]);
            }
        }
        h
    }
}

fn sst(y: &[f64]) -> f64 {
    let m = y.iter().sum::<f64>() / y.len().max(1) as f64;
    y.iter().map(|v| (v - m).powi(2)).sum()
}

fn sq_errors(y: &[f64], pred: impl Fn(usize) -> f64) -> Vec<f64> {
    y.iter()
        .enumerate()
        .map(|(i, v)| (v - pred(i)).powi(2))
        .collect()
}

// ---------------------------------------------------------------------
// Hinge
// ---------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct HingeSettings {
    /// Minimum fit-half rows on each side of a candidate cut, as a
    /// share of the fit half and as an absolute floor.
    pub min_side_share: f64,
    pub min_side: usize,
    /// Minimum validation-half rows on each side of the frozen cut.
    pub min_val_side: usize,
    /// Minimum validation improvement over the line, as a share of the
    /// line's validation sum of squared errors.
    pub gain_min: f64,
    /// Minimum paired statistic of the hinge over the step and over
    /// the cubic; below it on either the pass abstains.
    pub alt_t_min: f64,
}

impl Default for HingeSettings {
    fn default() -> Self {
        Self {
            min_side_share: 0.1,
            min_side: 20,
            min_val_side: 10,
            gain_min: 0.02,
            alt_t_min: 2.0,
        }
    }
}

/// A located hinge and its validation record.
#[derive(Clone, Debug)]
pub struct HingeFit {
    pub cut: f64,
    /// Slopes before and after the cut, in the original units of the
    /// predictor and target, refitted on all complete rows at the
    /// frozen cut.
    pub slope_left: f64,
    pub slope_right: f64,
    pub n_fit_left: usize,
    pub n_fit_right: usize,
    pub n_val_left: usize,
    pub n_val_right: usize,
    pub n_left: usize,
    pub n_right: usize,
    /// Validation sums of squared errors.
    pub sse_line: f64,
    pub sse_hinge: f64,
    pub sse_step: f64,
    pub sse_smooth: f64,
    pub sst: f64,
    /// Validation improvement over the line, as a share of the line's
    /// validation sum of squared errors (what the line leaves).
    pub gain_over_line: f64,
    pub t_line: f64,
    pub t_step: f64,
    pub t_smooth: f64,
    /// The step alternative's located cut (fit half).
    pub step_cut: f64,
}

/// Running sums over a suffix of the sorted, centred fit half.
#[derive(Clone, Copy, Default)]
struct Sums {
    n: f64,
    x: f64,
    xx: f64,
    y: f64,
    xy: f64,
}

/// Locate the hinge and the step cut on the fit half, freeze them,
/// and score line, hinge, step and cubic on the validation half.
/// `None` when the predictor has too few distinct values or rows for
/// a supported cut, or a fit is singular.
pub fn hinge_fit(h: &Halves, all_x: &[f64], all_y: &[f64], s: &HingeSettings) -> Option<HingeFit> {
    let n = h.fit_x.len();
    if n < 2 * s.min_side || h.val_x.len() < 2 * s.min_val_side {
        return None;
    }
    let min_side = s
        .min_side
        .max((s.min_side_share * n as f64).ceil() as usize);
    let xm = h.fit_x.iter().sum::<f64>() / n as f64;
    let ym = h.fit_y.iter().sum::<f64>() / n as f64;
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&a, &b| h.fit_x[a].total_cmp(&h.fit_x[b]));
    let xc: Vec<f64> = order.iter().map(|&i| h.fit_x[i] - xm).collect();
    let yc: Vec<f64> = order.iter().map(|&i| h.fit_y[i] - ym).collect();

    // Suffix sums: suffix[k] covers sorted positions k..n.
    let mut suffix = vec![Sums::default(); n + 1];
    for k in (0..n).rev() {
        let p = suffix[k + 1];
        suffix[k] = Sums {
            n: p.n + 1.0,
            x: p.x + xc[k],
            xx: p.xx + xc[k] * xc[k],
            y: p.y + yc[k],
            xy: p.xy + xc[k] * yc[k],
        };
    }
    let t = suffix[0];
    let tyy: f64 = yc.iter().map(|v| v * v).sum();

    // Best hinge and best step over every supported cut between
    // distinct values.
    // (cut, residual sum of squares) of the best hinge and best step.
    let mut best_h: Option<(f64, f64)> = None;
    let mut best_s: Option<(f64, f64)> = None;
    for k in (min_side - 1)..(n - min_side) {
        if xc[k] == xc[k + 1] {
            continue;
        }
        let cc = 0.5 * (xc[k] + xc[k + 1]);
        let r = suffix[k + 1];
        let sh = r.x - cc * r.n;
        let shh = r.xx - 2.0 * cc * r.x + cc * cc * r.n;
        let shx = r.xx - cc * r.x;
        let shy = r.xy - cc * r.y;
        let a = vec![vec![t.n, t.x, sh], vec![t.x, t.xx, shx], vec![sh, shx, shh]];
        let b = vec![t.y, t.xy, shy];
        if let Some(beta) = solve(a, b.clone()) {
            let rss = tyy - beta.iter().zip(&b).map(|(u, v)| u * v).sum::<f64>();
            if best_h.is_none_or(|(_, best)| rss < best) {
                best_h = Some((cc, rss));
            }
        }
        let a = vec![
            vec![t.n, t.x, r.n],
            vec![t.x, t.xx, r.x],
            vec![r.n, r.x, r.n],
        ];
        let b = vec![t.y, t.xy, r.y];
        if let Some(beta) = solve(a, b.clone()) {
            let rss = tyy - beta.iter().zip(&b).map(|(u, v)| u * v).sum::<f64>();
            if best_s.is_none_or(|(_, best)| rss < best) {
                best_s = Some((cc, rss));
            }
        }
    }
    let (hc, _) = best_h?;
    let (sc, _) = best_s?;

    // Frozen fits on the fit half, in centred coordinates.
    let fx: Vec<f64> = h.fit_x.iter().map(|v| v - xm).collect();
    let fy: Vec<f64> = h.fit_y.iter().map(|v| v - ym).collect();
    let ones = vec![1.0; n];
    let line = ols(&[ones.clone(), fx.clone()], &fy)?;
    let hinge_col: Vec<f64> = fx.iter().map(|v| (v - hc).max(0.0)).collect();
    let hinge = ols(&[ones.clone(), fx.clone(), hinge_col], &fy)?;
    let step_col: Vec<f64> = fx.iter().map(|v| f64::from(*v > sc)).collect();
    let step = ols(&[ones.clone(), fx.clone(), step_col], &fy)?;
    let (lo, hi) = fx
        .iter()
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), v| {
            (a.min(*v), b.max(*v))
        });
    let (mid, half) = (0.5 * (lo + hi), 0.5 * (hi - lo));
    if half <= 0.0 {
        return None;
    }
    let tt = |v: f64| (v - mid) / half;
    let cubic_cols: Vec<Vec<f64>> = (0..4)
        .map(|p| fx.iter().map(|v| tt(*v).powi(p)).collect())
        .collect();
    let cubic = ols(&cubic_cols, &fy)?;

    let vx: Vec<f64> = h.val_x.iter().map(|v| v - xm).collect();
    let vy: Vec<f64> = h.val_y.iter().map(|v| v - ym).collect();
    let e_line = sq_errors(&vy, |i| line[0] + line[1] * vx[i]);
    let e_hinge = sq_errors(&vy, |i| {
        hinge[0] + hinge[1] * vx[i] + hinge[2] * (vx[i] - hc).max(0.0)
    });
    let e_step = sq_errors(&vy, |i| {
        step[0] + step[1] * vx[i] + step[2] * f64::from(vx[i] > sc)
    });
    let e_smooth = sq_errors(&vy, |i| {
        let t = tt(vx[i]);
        cubic[0] + cubic[1] * t + cubic[2] * t * t + cubic[3] * t * t * t
    });
    let sst_v = sst(&h.val_y);
    if sst_v <= 0.0 {
        return None;
    }
    let sum = |e: &[f64]| e.iter().sum::<f64>();
    let (sse_line, sse_hinge, sse_step, sse_smooth) =
        (sum(&e_line), sum(&e_hinge), sum(&e_step), sum(&e_smooth));

    let cut = hc + xm;
    // Slopes in original units on all complete rows at the frozen cut.
    let ax: Vec<f64> = all_x.iter().map(|v| v - xm).collect();
    let all_ones = vec![1.0; ax.len()];
    let all_hinge: Vec<f64> = ax.iter().map(|v| (v - hc).max(0.0)).collect();
    let refit = ols(&[all_ones, ax.clone(), all_hinge], all_y)?;
    let n_val_left = vx.iter().filter(|v| **v <= hc).count();
    let n_fit_left = fx.iter().filter(|v| **v <= hc).count();
    let n_left = ax.iter().filter(|v| **v <= hc).count();
    Some(HingeFit {
        cut,
        slope_left: refit[1],
        slope_right: refit[1] + refit[2],
        n_fit_left,
        n_fit_right: n - n_fit_left,
        n_val_left,
        n_val_right: vx.len() - n_val_left,
        n_left,
        n_right: ax.len() - n_left,
        sse_line,
        sse_hinge,
        sse_step,
        sse_smooth,
        sst: sst_v,
        gain_over_line: if sse_line > 0.0 {
            (sse_line - sse_hinge) / sse_line
        } else {
            0.0
        },
        t_line: paired_t(&e_line, &e_hinge),
        t_step: paired_t(&e_step, &e_hinge),
        t_smooth: paired_t(&e_smooth, &e_hinge),
        step_cut: sc + xm,
    })
}

/// The verdict on a located hinge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HingeVerdict {
    /// No material, significant improvement over a straight line.
    NoHinge,
    /// Better than the line, but a step or a smooth curve fits as
    /// well: the pass abstains.
    Ambiguous,
    /// Better than the line, the step and the smooth curve.
    Confirmed,
}

pub fn hinge_verdict(f: &HingeFit, s: &HingeSettings, bar: f64) -> HingeVerdict {
    let supported = f.n_val_left >= s.min_val_side && f.n_val_right >= s.min_val_side;
    if !supported || f.gain_over_line < s.gain_min || f.t_line < bar {
        HingeVerdict::NoHinge
    } else if f.t_step < s.alt_t_min || f.t_smooth < s.alt_t_min {
        HingeVerdict::Ambiguous
    } else {
        HingeVerdict::Confirmed
    }
}

// ---------------------------------------------------------------------
// Unordered levels
// ---------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct LevelSettings {
    pub min_levels: usize,
    pub max_levels: usize,
    /// Minimum share of rows whose level occurs at least twice.
    pub repeated_share_min: f64,
    /// Minimum validation improvement of per-level means over one
    /// overall mean, as a share of the validation total sum of squares.
    pub gain_min: f64,
    /// Minimum paired statistic of per-level means over the best
    /// ordered smoother.
    pub alt_t_min: f64,
    /// Minimum noise-adjusted adjacency ratio (1 when adjacent levels
    /// differ like arbitrary pairs, near 0 when the means move
    /// smoothly with the order).
    pub adjacency_min: f64,
    /// Windows (levels) of the ordered running-mean smoothers.
    pub windows: Vec<usize>,
}

impl Default for LevelSettings {
    fn default() -> Self {
        Self {
            min_levels: 13,
            max_levels: 200,
            repeated_share_min: 0.8,
            gain_min: 0.02,
            alt_t_min: 2.0,
            adjacency_min: 0.5,
            windows: vec![3, 5, 9],
        }
    }
}

/// Screening facts of an integer predictor's levels.
#[derive(Clone, Debug)]
pub struct LevelScreen {
    pub levels: Vec<f64>,
    pub index: Vec<usize>,
    pub repeated_rows: usize,
}

/// The level structure, when the predictor is eligible: every value
/// an integer, between `min_levels` and `max_levels` distinct values,
/// and at least `repeated_share_min` of rows in repeated levels.
pub fn level_screen(x: &[f64], s: &LevelSettings) -> Option<LevelScreen> {
    if x.is_empty()
        || x.iter()
            .any(|v| v.fract() != 0.0 || v.abs() > 9.007_199_254_740_992e15)
    {
        return None;
    }
    let mut levels: Vec<f64> = x.to_vec();
    levels.sort_by(f64::total_cmp);
    levels.dedup();
    if levels.len() < s.min_levels || levels.len() > s.max_levels {
        return None;
    }
    let index: Vec<usize> = x
        .iter()
        .map(|v| levels.partition_point(|l| l < v))
        .collect();
    let mut counts = vec![0usize; levels.len()];
    for &k in &index {
        counts[k] += 1;
    }
    let repeated_rows = index.iter().filter(|&&k| counts[k] >= 2).count();
    if (repeated_rows as f64) < s.repeated_share_min * x.len() as f64 {
        return None;
    }
    Some(LevelScreen {
        levels,
        index,
        repeated_rows,
    })
}

#[derive(Clone, Debug)]
pub struct LevelFit {
    pub n_levels: usize,
    pub repeated_rows: usize,
    pub n_rows: usize,
    /// Validation improvement of per-level means over one mean, and
    /// over the best ordered smoother, as shares of the validation
    /// total sum of squares.
    pub gain_over_mean: f64,
    pub gain_over_ordered: f64,
    pub t_signal: f64,
    pub t_order: f64,
    /// The window of the best ordered smoother on the validation half.
    pub ordered_window: usize,
    /// Noise-adjusted mean squared difference of adjacent level means,
    /// of all pairs of level means, and their ratio.
    pub adjacent_msd: f64,
    pub all_pairs_msd: f64,
    pub adjacency_ratio: f64,
}

pub fn level_fit(
    screen: &LevelScreen,
    rows: &[usize],
    y: &[f64],
    s: &LevelSettings,
) -> Option<LevelFit> {
    let l = screen.levels.len();
    let fit: Vec<bool> = rows.iter().map(|&r| fit_half(r)).collect();
    let (mut sum_f, mut cnt_f) = (vec![0.0; l], vec![0.0; l]);
    let (mut gsum, mut gcnt) = (0.0, 0.0);
    for (i, &k) in screen.index.iter().enumerate() {
        if fit[i] {
            sum_f[k] += y[i];
            cnt_f[k] += 1.0;
            gsum += y[i];
            gcnt += 1.0;
        }
    }
    let val: Vec<usize> = (0..y.len()).filter(|&i| !fit[i]).collect();
    if gcnt < 2.0 || val.len() < 2 {
        return None;
    }
    let gmean = gsum / gcnt;
    let level_mean: Vec<f64> = (0..l)
        .map(|k| {
            if cnt_f[k] > 0.0 {
                sum_f[k] / cnt_f[k]
            } else {
                gmean
            }
        })
        .collect();
    let vy: Vec<f64> = val.iter().map(|&i| y[i]).collect();
    let sst_v = sst(&vy);
    if sst_v <= 0.0 {
        return None;
    }
    let e_mean = sq_errors(&vy, |_| gmean);
    let e_level = sq_errors(&vy, |j| level_mean[screen.index[val[j]]]);
    // Ordered smoothers: count-weighted running means of the fit-half
    // level means over a window of neighbouring levels.
    let mut best: Option<(usize, Vec<f64>, f64)> = None;
    for &w in &s.windows {
        let h = w / 2;
        let smooth: Vec<f64> = (0..l)
            .map(|k| {
                let (a, b) = (k.saturating_sub(h), (k + h).min(l - 1));
                let (sw, cw) =
                    (a..=b).fold((0.0, 0.0), |(s0, c0), j| (s0 + sum_f[j], c0 + cnt_f[j]));
                if cw > 0.0 {
                    sw / cw
                } else {
                    gmean
                }
            })
            .collect();
        let e = sq_errors(&vy, |j| smooth[screen.index[val[j]]]);
        let sse: f64 = e.iter().sum();
        if best.as_ref().is_none_or(|b| sse < b.2) {
            best = Some((w, e, sse));
        }
    }
    let (ordered_window, e_ord, sse_ord) = best?;
    let sse_mean: f64 = e_mean.iter().sum();
    let sse_level: f64 = e_level.iter().sum();

    // Noise-adjusted adjacency on all rows.
    let (mut sum_a, mut cnt_a) = (vec![0.0; l], vec![0.0f64; l]);
    for (i, &k) in screen.index.iter().enumerate() {
        sum_a[k] += y[i];
        cnt_a[k] += 1.0;
    }
    let mean_a: Vec<f64> = (0..l).map(|k| sum_a[k] / cnt_a[k]).collect();
    let within: f64 = screen
        .index
        .iter()
        .enumerate()
        .map(|(i, &k)| (y[i] - mean_a[k]).powi(2))
        .sum();
    let df = y.len() as f64 - l as f64;
    let s2 = if df > 0.0 { within / df } else { 0.0 };
    let msd = |i: usize, j: usize| {
        (mean_a[i] - mean_a[j]).powi(2) - s2 * (1.0 / cnt_a[i] + 1.0 / cnt_a[j])
    };
    let adjacent_msd = (0..l - 1).map(|k| msd(k, k + 1)).sum::<f64>() / (l - 1) as f64;
    let mut all = 0.0;
    for i in 0..l {
        for j in i + 1..l {
            all += msd(i, j);
        }
    }
    let all_pairs_msd = all / (l * (l - 1) / 2) as f64;
    let adjacency_ratio = if all_pairs_msd > 0.0 {
        adjacent_msd / all_pairs_msd
    } else {
        f64::NAN
    };
    Some(LevelFit {
        n_levels: l,
        repeated_rows: screen.repeated_rows,
        n_rows: y.len(),
        gain_over_mean: (sse_mean - sse_level) / sst_v,
        gain_over_ordered: (sse_ord - sse_level) / sst_v,
        t_signal: paired_t(&e_mean, &e_level),
        t_order: paired_t(&e_ord, &e_level),
        ordered_window,
        adjacent_msd,
        all_pairs_msd,
        adjacency_ratio,
    })
}

/// Whether the levels read as labels: reproducible between-level
/// signal at the calibrated bar, per-level means beating the ordered
/// smoothers, and adjacent levels as different as arbitrary pairs.
pub fn levels_unordered(f: &LevelFit, s: &LevelSettings, bar: f64) -> bool {
    f.gain_over_mean >= s.gain_min
        && f.t_signal >= bar
        && f.t_order >= s.alt_t_min
        && f.adjacency_ratio >= s.adjacency_min
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Deterministic standard normal draws (Box-Muller on an LCG).
    fn normals(seed: u64, n: usize) -> Vec<f64> {
        let mut s = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let mut u = || {
            s = s
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((s >> 11) as f64 + 0.5) / (1u64 << 53) as f64
        };
        (0..n)
            .map(|_| (-2.0 * u().ln()).sqrt() * (2.0 * std::f64::consts::PI * u()).cos())
            .collect()
    }

    fn uniforms(seed: u64, n: usize) -> Vec<f64> {
        let mut s = seed ^ 0x2545_f491_4f6c_dd1d;
        (0..n)
            .map(|_| {
                s = s
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                ((s >> 11) as f64 + 0.5) / (1u64 << 53) as f64
            })
            .collect()
    }

    fn hinge_of(x: &[f64], y: &[f64]) -> (HingeFit, HingeVerdict) {
        let rows: Vec<usize> = (0..x.len()).collect();
        let h = Halves::new(&rows, x, y);
        let s = HingeSettings::default();
        let f = hinge_fit(&h, x, y, &s).unwrap();
        let v = hinge_verdict(&f, &s, calibrated_bar(0.01, 1));
        (f, v)
    }

    #[test]
    fn halves_are_fixed_and_balanced() {
        let fit = (0..10_000).filter(|&r| fit_half(r)).count();
        assert!((4_800..5_200).contains(&fit), "{fit}");
        assert_eq!(fit_half(17), fit_half(17));
    }

    #[test]
    fn calibrated_bar_grows_with_the_predictors_searched() {
        assert!((calibrated_bar(0.01, 1) - 2.326).abs() < 1e-3);
        assert!((calibrated_bar(0.01, 100) - 3.719).abs() < 1e-3);
    }

    #[test]
    fn clean_hinge_is_located_with_both_slopes() {
        let x = uniforms(482, 1200);
        let e = normals(482, 1200);
        let y: Vec<f64> = x
            .iter()
            .zip(&e)
            .map(|(x, e)| x + 5.0 * (x - 0.4).max(0.0) + 0.15 * e)
            .collect();
        let (f, v) = hinge_of(&x, &y);
        assert_eq!(v, HingeVerdict::Confirmed, "{f:?}");
        assert!((f.cut - 0.4).abs() < 0.05, "{f:?}");
        assert!((f.slope_left - 1.0).abs() < 0.3, "{f:?}");
        assert!((f.slope_right - 6.0).abs() < 0.3, "{f:?}");
    }

    #[test]
    fn line_and_smooth_curves_are_not_hinges() {
        let x = uniforms(1, 1200);
        let e = normals(1, 1200);
        type Curve = fn(f64) -> f64;
        let cases: [(&str, Curve); 4] = [
            ("line", |x| 2.0 * x),
            ("square", |x| 3.0 * x * x),
            ("sine", |x| (6.0 * x).sin()),
            ("steep logistic", |x| {
                2.0 / (1.0 + (-(x - 0.5) / 0.02).exp())
            }),
        ];
        for (name, f) in cases {
            let y: Vec<f64> = x.iter().zip(&e).map(|(x, e)| f(*x) + 0.15 * e).collect();
            let (fit, v) = hinge_of(&x, &y);
            assert_ne!(v, HingeVerdict::Confirmed, "{name}: {fit:?}");
        }
    }

    #[test]
    fn step_is_not_a_hinge() {
        let x = uniforms(3, 1200);
        let e = normals(3, 1200);
        let y: Vec<f64> = x
            .iter()
            .zip(&e)
            .map(|(x, e)| x + 3.0 * f64::from(*x > 0.5) + 0.3 * e)
            .collect();
        let (fit, v) = hinge_of(&x, &y);
        assert_ne!(v, HingeVerdict::Confirmed, "{fit:?}");
    }

    fn levels_of(x: &[f64], y: &[f64]) -> Option<(LevelFit, bool)> {
        let s = LevelSettings::default();
        let screen = level_screen(x, &s)?;
        let rows: Vec<usize> = (0..x.len()).collect();
        let f = level_fit(&screen, &rows, y, &s)?;
        let u = levels_unordered(&f, &s, calibrated_bar(0.01, 1));
        Some((f, u))
    }

    #[test]
    fn permuted_level_effects_read_as_labels() {
        let n = 600;
        let u = uniforms(5, n);
        let e = normals(5, n);
        let effect = [
            0.6, -2.1, 1.8, -0.3, 2.7, -1.5, 0.0, 2.4, -2.7, 1.2, -0.9, 0.3, -1.8, 2.1, -0.6, 1.5,
            -2.4, 0.9, -1.2, 3.0,
        ];
        let x: Vec<f64> = u.iter().map(|v| (v * 20.0).floor() + 1.0).collect();
        let y: Vec<f64> = x
            .iter()
            .zip(&e)
            .map(|(x, e)| effect[*x as usize - 1] + 0.5 * e)
            .collect();
        let (f, unordered) = levels_of(&x, &y).unwrap();
        assert!(unordered, "{f:?}");
        assert_eq!(f.n_levels, 20);
        assert!(f.adjacency_ratio > 0.7, "{f:?}");
    }

    #[test]
    fn ordered_counts_and_steps_in_order_are_not_labels() {
        let n = 1000;
        let u = uniforms(6, n);
        let e = normals(6, n);
        let x: Vec<f64> = u.iter().map(|v| (v * 30.0).floor()).collect();
        let smooth: Vec<f64> = x
            .iter()
            .zip(&e)
            .map(|(x, e)| (x / 5.0).sin() + 0.3 * e)
            .collect();
        let (f, unordered) = levels_of(&x, &smooth).unwrap();
        assert!(!unordered, "{f:?}");
        let step: Vec<f64> = x
            .iter()
            .zip(&e)
            .map(|(x, e)| 3.0 * f64::from(*x > 14.0) + 0.3 * e)
            .collect();
        let (f, unordered) = levels_of(&x, &step).unwrap();
        assert!(!unordered, "{f:?}");
    }

    #[test]
    fn ineligible_level_structures_are_screened_out() {
        let s = LevelSettings::default();
        // Too few levels.
        let few: Vec<f64> = (0..600).map(|i| (i % 5) as f64).collect();
        assert!(level_screen(&few, &s).is_none());
        // Sparse identifiers: mostly singletons.
        let ids: Vec<f64> = (0..600).map(|i| (i * 7) as f64).collect();
        assert!(level_screen(&ids, &s).is_none());
        // Non-integral values.
        let frac: Vec<f64> = (0..600).map(|i| (i % 20) as f64 + 0.5).collect();
        assert!(level_screen(&frac, &s).is_none());
    }

    #[test]
    fn shuffled_target_has_no_level_signal() {
        let n = 600;
        let u = uniforms(8, n);
        let x: Vec<f64> = u.iter().map(|v| (v * 20.0).floor()).collect();
        let y = normals(9, n);
        let (f, unordered) = levels_of(&x, &y).unwrap();
        assert!(!unordered, "{f:?}");
    }
}
