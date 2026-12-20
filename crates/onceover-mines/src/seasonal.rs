//! Calendar cycles of a series, measured by harmonic regression.
//!
//! The lag scan in [`crate::series`] reads a cycle from the
//! autocorrelation of what a line or level shift leaves. A weekly
//! cycle that is small against persistent noise, or a yearly cycle in
//! two years of daily data, does not show there: the autocorrelation
//! at lag 7 is swamped by the noise, and lag 365 has too few pairs.
//! On an evenly spaced calendar axis the periods to look for are
//! known in advance (a day, a week, a year), so each is fitted
//! directly: a line along the axis plus a few sine and cosine terms
//! per period, by least squares. A period is kept when dropping its
//! terms costs a share of the variance that is both material and
//! distinguishable from noise under an F test deflated for the
//! residuals' lag-1 autocorrelation at the cycle's frequency, as the
//! trend test in `series` deflates its t statistic.

use onceover_core::dateutil;

const MICROS_PER_HOUR: i64 = 3_600_000_000;
const MICROS_PER_DAY: i64 = 24 * MICROS_PER_HOUR;
const MICROS_PER_WEEK: i64 = 7 * MICROS_PER_DAY;
/// The mean Gregorian year.
const MICROS_PER_YEAR: i64 = 31_556_952_000_000;
/// A cycle is fitted only with at least this many steps per period.
const MIN_STEPS_PER_PERIOD: i64 = 4;
/// Full periods the series must span for a daily or weekly cycle.
const MIN_PERIODS: i64 = 4;
/// Share of a year the series must span for a yearly cycle: two
/// years, less a step's slack.
const MIN_YEARS: f64 = 1.9;
/// Harmonics fitted for a daily or weekly cycle (at most), and for a
/// yearly one.
const MAX_HARMONICS: usize = 3;
const YEAR_HARMONICS: usize = 2;
/// A yearly cycle must show in each year of the series: the monthly
/// means of what the line and the other cycles leave in every
/// year-long window correlate at least this well with the fitted
/// cycle's monthly profile. A single episode (a level collapse over
/// one spring) projects onto the yearly terms but does not repeat.
const MIN_YEAR_REPLICATION: f64 = 0.3;
/// A cycle must explain at least this share of the series' variance.
pub(crate) const MIN_CYCLE_SHARE: f64 = 0.03;
/// And clear this bar under the deflated F test.
pub(crate) const CYCLE_ALPHA: f64 = 0.001;

const WEEKDAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];
const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Period {
    Day,
    Week,
    Year,
}

impl Period {
    fn micros(self) -> i64 {
        match self {
            Period::Day => MICROS_PER_DAY,
            Period::Week => MICROS_PER_WEEK,
            Period::Year => MICROS_PER_YEAR,
        }
    }

    pub(crate) fn adjective(self) -> &'static str {
        match self {
            Period::Day => "daily",
            Period::Week => "weekly",
            Period::Year => "yearly",
        }
    }

    /// The period as the lag scan's `period` evidence spells it.
    pub(crate) fn duration(self) -> &'static str {
        match self {
            Period::Day => "1 day",
            Period::Week => "7 days",
            Period::Year => "1 year",
        }
    }

    /// The label of the part of the cycle a tick falls in, and the
    /// number of such labels.
    fn label_index(self, tick: i64) -> (usize, usize) {
        let days = tick.div_euclid(MICROS_PER_DAY);
        match self {
            Period::Day => (
                (tick.rem_euclid(MICROS_PER_DAY) / MICROS_PER_HOUR) as usize,
                24,
            ),
            Period::Week => (dateutil::weekday(days) as usize, 7),
            Period::Year => {
                let (_, m, _) = dateutil::civil_from_days(days);
                (m as usize - 1, 12)
            }
        }
    }

    fn label(self, index: usize) -> String {
        match self {
            Period::Day => format!("{index:02}:00"),
            Period::Week => WEEKDAYS[index].to_string(),
            Period::Year => MONTHS[index].to_string(),
        }
    }

    /// "on Tuesday", "in March", "at 14:00".
    pub(crate) fn preposition(self) -> &'static str {
        match self {
            Period::Day => "at",
            Period::Week => "on",
            Period::Year => "in",
        }
    }
}

/// One calendar cycle the fit kept.
#[derive(Clone, Debug)]
pub(crate) struct Cycle {
    pub period: Period,
    pub harmonics: usize,
    /// Steps per period, rounded: 7 for a weekly cycle in daily data,
    /// 52 for a yearly cycle in weekly data.
    pub lag_steps: usize,
    /// Share of the series' variance lost when the cycle's terms are
    /// dropped from the fit.
    pub share: f64,
    pub p_value: f64,
    /// The cycle's fitted contribution averaged over each label
    /// (weekday, month, hour): its highest and lowest label and the
    /// distance between them.
    pub high: String,
    pub low: String,
    pub range: f64,
}

/// What the harmonic fit found.
pub(crate) struct CalendarFit {
    pub cycles: Vec<Cycle>,
    /// The kept cycles' fitted contribution at each point.
    pub seasonal: Vec<f64>,
    pub residual_autocorrelation: f64,
    pub effective_points: f64,
}

/// The candidate periods for an axis with this step and span.
fn candidates(modal_step: i64, span: i64) -> Vec<(Period, usize)> {
    let mut out = Vec::new();
    if modal_step <= 0 {
        return out;
    }
    for period in [Period::Day, Period::Week] {
        let p = period.micros();
        if p % modal_step == 0 && p / modal_step >= MIN_STEPS_PER_PERIOD && span >= MIN_PERIODS * p
        {
            let steps = (p / modal_step) as usize;
            out.push((period, MAX_HARMONICS.min((steps - 1) / 2)));
        }
    }
    if MICROS_PER_YEAR / modal_step >= 6 && span as f64 >= MIN_YEARS * MICROS_PER_YEAR as f64 {
        out.push((Period::Year, YEAR_HARMONICS));
    }
    out
}

/// Least squares by the normal equations on centred columns; returns
/// the coefficients, or `None` when the system is singular.
fn least_squares(cols: &[Vec<f64>], y: &[f64]) -> Option<Vec<f64>> {
    let p = cols.len();
    let mut a = vec![vec![0.0; p + 1]; p];
    for (i, ci) in cols.iter().enumerate() {
        for (j, cj) in cols.iter().enumerate().skip(i) {
            let v: f64 = ci.iter().zip(cj).map(|(x, z)| x * z).sum();
            a[i][j] = v;
            a[j][i] = v;
        }
        a[i][p] = ci.iter().zip(y).map(|(x, z)| x * z).sum();
    }
    // Gaussian elimination with partial pivoting.
    for k in 0..p {
        let piv = (k..p).max_by(|&r, &s| a[r][k].abs().total_cmp(&a[s][k].abs()))?;
        if a[piv][k].abs() < 1e-10 {
            return None;
        }
        a.swap(k, piv);
        let (top, rest) = a.split_at_mut(k + 1);
        let pivot_row = &top[k];
        for row in rest.iter_mut() {
            let f = row[k] / pivot_row[k];
            if f != 0.0 {
                for (c, v) in row.iter_mut().enumerate().skip(k) {
                    *v -= f * pivot_row[c];
                }
            }
        }
    }
    let mut beta = vec![0.0; p];
    for k in (0..p).rev() {
        let s: f64 = (k + 1..p).map(|j| a[k][j] * beta[j]).sum();
        beta[k] = (a[k][p] - s) / a[k][k];
    }
    Some(beta)
}

/// Residual sum of squares of `y` on the given centred columns (with
/// `y` centred, so the intercept is implicit), and the fitted values.
fn fit(cols: &[&Vec<f64>], y: &[f64]) -> Option<(f64, Vec<f64>, Vec<f64>)> {
    let owned: Vec<Vec<f64>> = cols.iter().map(|c| (*c).clone()).collect();
    let beta = least_squares(&owned, y)?;
    let n = y.len();
    let mut fitted = vec![0.0; n];
    for (c, b) in owned.iter().zip(&beta) {
        for (f, v) in fitted.iter_mut().zip(c) {
            *f += b * v;
        }
    }
    let sse = y.iter().zip(&fitted).map(|(a, b)| (a - b) * (a - b)).sum();
    Some((sse, fitted, beta))
}

fn lag1(r: &[f64]) -> f64 {
    let n = r.len();
    if n < 3 {
        return 0.0;
    }
    let mean = r.iter().sum::<f64>() / n as f64;
    let den: f64 = r.iter().map(|v| (v - mean) * (v - mean)).sum();
    if den <= 0.0 {
        return 0.0;
    }
    r.windows(2)
        .map(|w| (w[0] - mean) * (w[1] - mean))
        .sum::<f64>()
        / den
}

fn centred(v: Vec<f64>) -> Vec<f64> {
    let m = v.iter().sum::<f64>() / v.len() as f64;
    v.into_iter().map(|x| x - m).collect()
}

/// The mean variance inflation of a period's harmonics under AR(1)
/// noise with lag-1 autocorrelation `rho`: the AR(1) spectrum at each
/// harmonic's frequency over the noise variance, at least one.
fn block_inflation(rho: f64, period: Period, harmonics: usize, modal_step: i64) -> f64 {
    let steps = period.micros() as f64 / modal_step as f64;
    let total: f64 = (1..=harmonics)
        .map(|h| {
            let w = 2.0 * std::f64::consts::PI * h as f64 / steps;
            (1.0 - rho * rho) / (1.0 - 2.0 * rho * w.cos() + rho * rho)
        })
        .sum();
    (total / harmonics.max(1) as f64).max(1.0)
}

/// Per-month means of `v`, `None` for a month with no point.
fn month_means(ticks: &[i64], v: &[f64]) -> [Option<f64>; 12] {
    let mut sums = [(0.0, 0usize); 12];
    for (t, x) in ticks.iter().zip(v) {
        let (m, _) = Period::Year.label_index(*t);
        sums[m].0 += x;
        sums[m].1 += 1;
    }
    sums.map(|(s, c)| (c > 0).then(|| s / c as f64))
}

/// Whether every year-long window of the series shows the fitted
/// yearly profile: the series is cut into as many equal windows as
/// it spans whole years (at least two), and in each the monthly
/// means of `partial` (the series less the line and the other
/// cycles) must correlate with the monthly means of the fitted
/// cycle `comp` at [`MIN_YEAR_REPLICATION`] or better, over at least
/// eight months.
fn replicates_each_year(ticks: &[i64], partial: &[f64], comp: &[f64]) -> bool {
    let n = ticks.len();
    let origin = ticks[0];
    let span = (ticks[n - 1] - origin) as f64;
    let windows = ((span / MICROS_PER_YEAR as f64 + 0.1).floor() as usize).max(2);
    let width = span / windows as f64;
    let profile = month_means(ticks, comp);
    for w in 0..windows {
        let (lo, hi) = (w as f64 * width, (w + 1) as f64 * width);
        let idx: Vec<usize> = (0..n)
            .filter(|&i| {
                let x = (ticks[i] - origin) as f64;
                x >= lo && (x < hi || (w + 1 == windows && x <= hi))
            })
            .collect();
        let wt: Vec<i64> = idx.iter().map(|&i| ticks[i]).collect();
        let wp: Vec<f64> = idx.iter().map(|&i| partial[i]).collect();
        let means = month_means(&wt, &wp);
        let (a, b): (Vec<f64>, Vec<f64>) = means
            .iter()
            .zip(&profile)
            .filter_map(|(m, p)| Some(((*m)?, (*p)?)))
            .unzip();
        if a.len() < 8 {
            return false;
        }
        let (ma, mb) = (
            a.iter().sum::<f64>() / a.len() as f64,
            b.iter().sum::<f64>() / b.len() as f64,
        );
        let (mut sab, mut saa, mut sbb) = (0.0, 0.0, 0.0);
        for (x, y) in a.iter().zip(&b) {
            sab += (x - ma) * (y - mb);
            saa += (x - ma) * (x - ma);
            sbb += (y - mb) * (y - mb);
        }
        if saa <= 0.0 || sbb <= 0.0 || sab / (saa * sbb).sqrt() < MIN_YEAR_REPLICATION {
            return false;
        }
    }
    true
}

/// Fit a line and the calendar cycles the axis allows, and keep the
/// cycles that are material and distinguishable from noise. `None`
/// when the axis allows no cycle or none is kept.
pub(crate) fn calendar_cycles(ticks: &[i64], y: &[f64], modal_step: i64) -> Option<CalendarFit> {
    let n = y.len();
    if n < 3 || ticks.len() != n {
        return None;
    }
    let origin = ticks[0];
    let span = ticks[n - 1] - origin;
    let cands = candidates(modal_step, span);
    if cands.is_empty() {
        return None;
    }
    let ym = y.iter().sum::<f64>() / n as f64;
    let yc: Vec<f64> = y.iter().map(|v| v - ym).collect();
    let sst: f64 = yc.iter().map(|v| v * v).sum();
    if sst <= 0.0 {
        return None;
    }
    // Columns: the line, then each period's sine/cosine pairs.
    let line = centred(
        ticks
            .iter()
            .map(|t| (t - origin) as f64 / MICROS_PER_YEAR as f64)
            .collect(),
    );
    let mut blocks: Vec<Vec<Vec<f64>>> = Vec::new();
    for &(period, k) in &cands {
        let p = period.micros() as f64;
        let mut cols = Vec::new();
        for h in 1..=k {
            let w = 2.0 * std::f64::consts::PI * h as f64 / p;
            cols.push(centred(
                ticks
                    .iter()
                    .map(|t| (w * (t - origin) as f64).sin())
                    .collect(),
            ));
            cols.push(centred(
                ticks
                    .iter()
                    .map(|t| (w * (t - origin) as f64).cos())
                    .collect(),
            ));
        }
        blocks.push(cols);
    }
    let all: Vec<&Vec<f64>> = std::iter::once(&line)
        .chain(blocks.iter().flatten())
        .collect();
    let params = all.len() + 1;
    if n <= params + 10 {
        return None;
    }
    let (sse, fitted, beta) = fit(&all, &yc)?;
    let resid: Vec<f64> = yc.iter().zip(&fitted).map(|(a, b)| a - b).collect();
    let rho = lag1(&resid).clamp(0.0, 0.95);
    let nf = n as f64;
    let n_eff = (nf * (1.0 - rho) / (1.0 + rho)).clamp(3.0, nf);
    let sigma2 = sse / (nf - params as f64);

    let mut cycles = Vec::new();
    let mut seasonal = vec![0.0; n];
    let mut offset = 1; // beta[0] is the line.
    for (b, &(period, k)) in blocks.iter().zip(&cands) {
        let q = 2 * k;
        let reduced: Vec<&Vec<f64>> = std::iter::once(&line)
            .chain(
                blocks
                    .iter()
                    .filter(|other| !std::ptr::eq(*other, b))
                    .flatten(),
            )
            .collect();
        let coefs = &beta[offset..offset + q];
        offset += q;
        let Some((sse_red, _, _)) = fit(&reduced, &yc) else {
            continue;
        };
        let gain = (sse_red - sse).max(0.0);
        let share = gain / sst;
        // Under AR(1) residuals the variance of a harmonic's
        // coefficient grows by the noise spectrum at its frequency
        // over the noise variance: by (1 + rho) / (1 - rho) near zero
        // frequency (a yearly cycle in daily data) and by about one at
        // a weekly frequency. The F statistic and its degrees of
        // freedom are deflated by the block's mean factor.
        let inflation = block_inflation(rho, period, k, modal_step);
        let f = (gain / q as f64) / sigma2 / inflation;
        let df2 = (nf / inflation - params as f64).max(1.0);
        let p_value = if f > 0.0 && f.is_finite() {
            crate::dep::beta_inc(df2 / (df2 + q as f64 * f), df2 / 2.0, q as f64 / 2.0)
        } else {
            1.0
        };
        if share < MIN_CYCLE_SHARE || p_value >= CYCLE_ALPHA {
            continue;
        }
        let comp: Vec<f64> = (0..n)
            .map(|i| b.iter().zip(coefs).map(|(c, w)| c[i] * w).sum())
            .collect();
        if period == Period::Year {
            let partial: Vec<f64> = resid.iter().zip(&comp).map(|(r, c)| r + c).collect();
            if !replicates_each_year(ticks, &partial, &comp) {
                continue;
            }
        }
        let (_, labels) = period.label_index(origin);
        let mut sums = vec![(0.0, 0usize); labels];
        for (t, c) in ticks.iter().zip(&comp) {
            let (idx, _) = period.label_index(*t);
            sums[idx].0 += c;
            sums[idx].1 += 1;
        }
        let means: Vec<(usize, f64)> = sums
            .iter()
            .enumerate()
            .filter(|(_, (_, c))| *c > 0)
            .map(|(i, (s, c))| (i, s / *c as f64))
            .collect();
        let Some(&(hi, hv)) = means.iter().max_by(|a, b| a.1.total_cmp(&b.1)) else {
            continue;
        };
        let Some(&(lo, lv)) = means.iter().min_by(|a, b| a.1.total_cmp(&b.1)) else {
            continue;
        };
        for (s, c) in seasonal.iter_mut().zip(&comp) {
            *s += c;
        }
        cycles.push(Cycle {
            period,
            harmonics: k,
            lag_steps: (period.micros() as f64 / modal_step as f64).round() as usize,
            share,
            p_value,
            high: period.label(hi),
            low: period.label(lo),
            range: hv - lv,
        });
    }
    if cycles.is_empty() {
        return None;
    }
    Some(CalendarFit {
        cycles,
        seasonal,
        residual_autocorrelation: rho,
        effective_points: n_eff,
    })
}
