//! Numeric columns that wrap around: hours of the day, compass degrees.
//!
//! A sleep-onset hour clustered either side of midnight has a linear
//! mean near 9:30, a time almost nobody falls asleep, and a middle
//! half from 0.5 to 23.2 that spans nearly the whole day. Read around
//! the circle the same values sit within an hour of midnight. The
//! test here looks for that shape in the data: values inside 0 to 24
//! (or 0 to 360), a tenth or more of them in each end tenth of the
//! range, and a middle half that shrinks to at most half its linear
//! width once the values are unrolled around their circular mean.
//! Uniform hours keep their linear width and are left alone.

/// The periods tried, in order.
const PERIODS: [f64; 2] = [24.0, 360.0];
/// Minimum values for the test.
const MIN_VALUES: usize = 30;
/// Each end tenth of the range must hold at least this share.
const MIN_END_SHARE: f64 = 0.1;
/// The unrolled middle half must be at most this share of the linear one.
const MAX_IQR_RATIO: f64 = 0.5;

/// A column read around a circle of length `period`, unrolled so its
/// values lie within half a period of `centre`.
#[derive(Clone, Copy, Debug)]
pub struct Wrap {
    pub period: f64,
    pub centre: f64,
}

impl Wrap {
    /// The value moved by whole periods to within half a period of
    /// the centre.
    pub fn unroll(&self, v: f64) -> f64 {
        let half = self.period / 2.0;
        self.centre + ((v - self.centre + half).rem_euclid(self.period) - half)
    }

    /// An unrolled value back on the column's own scale.
    pub fn show(&self, v: f64) -> f64 {
        v.rem_euclid(self.period)
    }
}

fn quantile(sorted: &[f64], q: f64) -> f64 {
    let n = sorted.len();
    let pos = q * (n - 1) as f64;
    let lo = pos.floor() as usize;
    let hi = pos.ceil() as usize;
    sorted[lo] + (sorted[hi] - sorted[lo]) * (pos - lo as f64)
}

fn iqr(values: &[f64]) -> f64 {
    let mut s = values.to_vec();
    s.sort_by(|a, b| a.total_cmp(b));
    quantile(&s, 0.75) - quantile(&s, 0.25)
}

/// The circular mean of `values` on a circle of length `period`, on
/// the column's scale; `None` when the values cancel out.
pub fn circular_mean(values: &[f64], period: f64) -> Option<f64> {
    let k = 2.0 * std::f64::consts::PI / period;
    let (s, c) = values.iter().fold((0.0, 0.0), |(s, c), v| {
        (s + (k * v).sin(), c + (k * v).cos())
    });
    let r = (s * s + c * c).sqrt() / values.len() as f64;
    if r < 1e-6 {
        return None;
    }
    Some((s.atan2(c) / k).rem_euclid(period))
}

/// The wrap a column's values show, if any.
pub fn detect(values: &[f64]) -> Option<Wrap> {
    let n = values.len();
    if n < MIN_VALUES {
        return None;
    }
    let (min, max) = values
        .iter()
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), &v| {
            (a.min(v), b.max(v))
        });
    if !min.is_finite() || !max.is_finite() {
        return None;
    }
    for period in PERIODS {
        if min < 0.0 || max > period {
            continue;
        }
        let low = values.iter().filter(|&&v| v < 0.1 * period).count() as f64 / n as f64;
        let high = values.iter().filter(|&&v| v > 0.9 * period).count() as f64 / n as f64;
        if low < MIN_END_SHARE || high < MIN_END_SHARE {
            continue;
        }
        let Some(centre) = circular_mean(values, period) else {
            continue;
        };
        let wrap = Wrap { period, centre };
        let unrolled: Vec<f64> = values.iter().map(|&v| wrap.unroll(v)).collect();
        let linear = iqr(values);
        if linear > 0.0 && iqr(&unrolled) <= MAX_IQR_RATIO * linear {
            return Some(wrap);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hours_around_midnight_wrap() {
        let v: Vec<f64> = (0..200)
            .map(|i| {
                let x = (i as f64 / 200.0 - 0.5) * 2.0; // -1 .. 1 hours
                (x + 24.0).rem_euclid(24.0)
            })
            .collect();
        let w = detect(&v).expect("wraps");
        assert_eq!(w.period, 24.0);
        assert!(w.show(w.centre) < 0.2 || w.show(w.centre) > 23.8);
    }

    #[test]
    fn uniform_hours_do_not_wrap() {
        let v: Vec<f64> = (0..240).map(|i| i as f64 / 10.0).collect();
        assert!(detect(&v).is_none());
    }

    #[test]
    fn midday_hours_do_not_wrap() {
        let v: Vec<f64> = (0..200).map(|i| 10.0 + i as f64 / 50.0).collect();
        assert!(detect(&v).is_none());
    }
}
