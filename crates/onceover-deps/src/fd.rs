//! Functional dependency (exact + approximate) and unique column
//! combination discovery.
//!
//! Discovery steps:
//! 1. Hash-based candidate evaluation over combined per-column hashes
//!    (top-2 RHS tracking per LHS group) — fast, O(m) per (LHS, RHS).
//! 2. Level-wise LHS growth (1 → 2 → 3) with subset-FD pruning.
//! 3. *Exact canonical verification* of every emitted candidate (real
//!    value bytes, not hashes): hashing can only cost recall, never truth.
//!
//! Semantics: FDs are evaluated on tuple-complete rows (rows with a null
//! in the LHS or the RHS are excluded); `n_used` is always reported.

use onceover_report::{Method, Pattern};
use std::collections::BTreeMap;

use onceover_report::{EvidenceBasis, Finding};
use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};
use serde_json::json;

use onceover_core::{TypedCol, TypedTable};

use crate::hashutil::{build_hashes, encode_value, fnv64, subsample_rows, ColHashes};
use crate::ColInfo;

/// Smallest reliable fraction of information (`rfi`: the observed
/// fraction of information minus the fraction the permutation model
/// expects) at which an approximate dependency, or a rollup or
/// duplicate encoding, is stated. Below it, agreement between the
/// columns is what their marginals produce by chance: a near-unique
/// determinant "determines" any column, and any column "determines" a
/// near-constant one. Measured on the gate's tables with every column
/// shuffled (docs/benchmarks/2026-11-18-null-bars.md): the largest rfi
/// of a stated approximate dependency there is 0.118, and no
/// unshuffled dependency lies between 0.18 and 0.35.
pub const MIN_RFI: f64 = 0.25;

/// Smallest number of violations a random pairing of the target's
/// values with the determinant's groups must be expected to produce
/// before a mapping counts as evidence. Under a Poisson approximation
/// a random pairing satisfies the mapping with probability about
/// exp(-expected); at 10 that is below 5e-5, small enough to survive
/// the hundreds of candidates a table offers, and reachable on small
/// tables (50 rows of two balanced binary columns expect about 24).
pub const MIN_CHANCE_VIOLATIONS: f64 = 10.0;

/// Random values collide unless the tuple space far exceeds n^2 / 2, so a
/// key this far below that is structure, not chance.
const KEY_CHANCE_DIVISOR: f64 = 20.0;

/// Configuration for the dependency pass.
#[derive(Clone, Debug)]
pub struct FdConfig {
    /// Max shortlisted determinants per target after broad screening.
    pub lhs_cap: usize,
    /// Smaller pool for level-3 LHS triples (deep tier).
    pub lhs3_cap: usize,
    /// Row cap for FD verification (stratified sampling beyond it).
    /// When it binds, a zero-violation mapping is a sample-scoped
    /// candidate, not a full-table FD; the claim says so.
    pub row_cap: usize,
    /// Max LHS set size: 2 (standard) or 3 (deep).
    pub max_lhs_size: usize,
    /// Max g1 error for approximate FDs.
    pub afd_g1_max: f64,
    /// Full-data verification budget after screening all composite-key pairs.
    pub key_pair_cap: usize,
}

impl Default for FdConfig {
    fn default() -> Self {
        FdConfig {
            lhs_cap: 16,
            lhs3_cap: 12,
            row_cap: 200_000,
            max_lhs_size: 2,
            afd_g1_max: 0.01,
            key_pair_cap: 16,
        }
    }
}

/// Everything the pipeline needs from dependency discovery.
#[derive(Default, Debug)]
pub struct DepsOutcome {
    pub findings: Vec<Finding>,
    /// Minimal exact FDs as (lhs column indices, rhs column index).
    pub exact_fds: Vec<(Vec<usize>, usize)>,
    /// Minimal UCCs of size >= 2 (column indices).
    pub composite_uccs: Vec<Vec<usize>>,
    /// Single columns that are (null-free and) unique.
    pub single_unique: Vec<usize>,
    /// True when the standard-tier size-3 key step ran (no 1- or
    /// 2-column key existed, so 3-column combinations were screened).
    pub triple_key_search: bool,
    /// The search caps that bound this run, in the order they
    /// apply (empty when no cap removed anything from the search):
    /// the per-target determinant shortlist, the size-3 pool, and
    /// the composite-key verification budget.
    pub caps_bound: Vec<String>,
    /// Verification ran on a stratified row sample, not all rows.
    pub sampled: bool,
    /// Approximate dependencies within the violation bar whose
    /// reliable fraction of information is below `MIN_RFI`: the
    /// agreement chance predicts, not stated.
    pub n_afd_chance: usize,
    /// Exact dependencies that random pairing would rarely break
    /// (fewer than `MIN_CHANCE_VIOLATIONS` expected violations): not
    /// stated.
    pub n_exact_chance: usize,
    pub n_exact: usize,
    pub n_afd: usize,
    pub coverage: String,
}

// ---------- helpers ----------

/// Exact FD verification via canonical encodings. Returns (n_used, violations).
pub fn verify_fd(table: &TypedTable, rows: &[u32], lhs: &[usize], rhs: usize) -> (usize, usize) {
    let mut groups: FxHashMap<Vec<u8>, FxHashMap<Vec<u8>, u32>> = FxHashMap::default();
    for &rr in rows {
        let r = rr as usize;
        if lhs.iter().any(|&c| table.cols[c].is_null_at(r)) {
            continue;
        }
        if table.cols[rhs].is_null_at(r) {
            continue;
        }
        let mut key = Vec::with_capacity(16 * lhs.len());
        for &c in lhs {
            encode_value(&table.cols[c], r, &mut key);
        }
        let mut rv = Vec::with_capacity(16);
        encode_value(&table.cols[rhs], r, &mut rv);
        *groups.entry(key).or_default().entry(rv).or_insert(0) += 1;
    }
    let mut n_used = 0usize;
    let mut violations = 0usize;
    for m in groups.values() {
        let total: u32 = m.values().sum();
        n_used += total as usize;
        let mx = m.values().copied().max().unwrap_or(0);
        violations += (total - mx) as usize;
    }
    (n_used, violations)
}

// ---------- reliable fraction of information ----------
//
// Chance-corrected FD scoring after Mandros, Boley & Vreeken,
// "Discovering Reliable Approximate Functional Dependencies"
// (Proc. KDD 2017; arXiv:1705.09391), section 3. The plug-in
// fraction of information FI = I(X;Y) / H(Y) overstates dependence
// when the determinant has many distinct values: even for
// independent X and Y the empirical mutual information is
// positive, and it grows as the determinant groups shrink. The
// reliable fraction of information subtracts the value expected
// under the permutation model (the Y values randomly reassigned
// to the X groups, margins fixed):
//
//   RFI = FI - b0,   b0 = m0 / H(Y),
//   m0 = sum over cells (i, j) of E0[(c/n) * ln(c * n / (a_i * b_j))]
//
// where a_i, b_j are the contingency-table margins, n the number
// of evaluated rows, and E0 is over c hypergeometric: the count
// in cell (i, j) when a_i rows are drawn without replacement from
// n rows of which b_j carry value j. The expectation is a closed
// form (no sampling). b0 never decreases as X grows (theorem 4.1
// of the paper), so an added determinant column raises RFI only
// by carrying information beyond the refinement's chance
// agreement. Natural log throughout; the ratios are
// base-invariant.

/// Expected plug-in mutual-information contribution of one
/// contingency cell under the permutation model:
/// E0[(c/n) * ln(c * n / (a * b))] for margins a, b over n rows.
fn chance_cell(a: u64, b: u64, n: u64, cache: &mut FxHashMap<(u64, u64), f64>) -> f64 {
    if a == 0 || b == 0 || n == 0 {
        return 0.0;
    }
    if let Some(&v) = cache.get(&(a, b)) {
        return v;
    }
    let v = chance_cell_uncached(a, b, n);
    cache.insert((a, b), v);
    v
}

fn chance_cell_uncached(a: u64, b: u64, n: u64) -> f64 {
    let (af, bf, nf) = (a as f64, b as f64, n as f64);
    let lo = (a + b).saturating_sub(n);
    let hi = a.min(b);
    let mode = (((a + 1) as u128 * (b + 1) as u128) / (n + 2) as u128) as u64;
    let mode = mode.clamp(lo, hi);
    let term = |k: u64| -> f64 {
        if k == 0 {
            0.0
        } else {
            let kf = k as f64;
            (kf / nf) * (kf * nf / (af * bf)).ln()
        }
    };
    // Walk the hypergeometric weights outward from the mode by the
    // pmf recurrence; weights are <= 1 relative to the mode and
    // shrink monotonically away from it, so cutting at 1e-17 loses
    // far less than f64 precision on the expectation.
    let base = nf - af - bf; // n - a - b; base + k >= 0 for k >= lo
    let mut w_sum = 1.0f64;
    let mut t_sum = term(mode);
    let (mut w, mut k) = (1.0f64, mode);
    while k < hi {
        let ratio =
            ((bf - k as f64) * (af - k as f64)) / ((k + 1) as f64 * (base + k as f64 + 1.0));
        w *= ratio;
        k += 1;
        w_sum += w;
        t_sum += w * term(k);
        if w < 1e-17 {
            break;
        }
    }
    let (mut w, mut k) = (1.0f64, mode);
    while k > lo {
        let ratio =
            (k as f64 * (base + k as f64)) / ((bf - k as f64 + 1.0) * (af - k as f64 + 1.0));
        w *= ratio;
        k -= 1;
        w_sum += w;
        t_sum += w * term(k);
        if w < 1e-17 {
            break;
        }
    }
    t_sum / w_sum
}

/// Contingency statistics for one (determinant, target) pair over
/// `rows`: the verification counts plus the chance-corrected
/// information scores, all from the same grouping.
#[derive(Clone, Copy, Default, Debug)]
pub struct FdStats {
    pub n_used: usize,
    pub violations: usize,
    /// Plug-in fraction of information I(X;Y)/H(Y).
    pub fi: f64,
    /// Fraction of information expected under the permutation model.
    pub expected_fi_chance: f64,
    /// Reliable fraction of information: fi - expected_fi_chance.
    pub rfi: f64,
    /// Violations a random pairing of the target's values with the
    /// determinant's groups would produce, to first order: over every
    /// group, (rows - 1) times the chance two rows differ on the
    /// target (1 - sum of squared target shares). Near zero when the
    /// determinant's groups hold one row each or the target is nearly
    /// constant: an exact mapping then holds by construction.
    pub expected_violations_chance: f64,
}

/// Group `rows` by the determinant's canonical encodings (the same
/// grouping verify_fd verifies) and compute FdStats.
pub fn fd_stats(table: &TypedTable, rows: &[u32], lhs: &[usize], rhs: usize) -> FdStats {
    let mut groups: FxHashMap<Vec<u8>, FxHashMap<Vec<u8>, u32>> = FxHashMap::default();
    for &rr in rows {
        let r = rr as usize;
        if lhs.iter().any(|&c| table.cols[c].is_null_at(r)) {
            continue;
        }
        if table.cols[rhs].is_null_at(r) {
            continue;
        }
        let mut key = Vec::with_capacity(16 * lhs.len());
        for &c in lhs {
            encode_value(&table.cols[c], r, &mut key);
        }
        let mut rv = Vec::with_capacity(16);
        encode_value(&table.cols[rhs], r, &mut rv);
        *groups.entry(key).or_default().entry(rv).or_insert(0) += 1;
    }
    let mut target_totals: FxHashMap<Vec<u8>, u64> = FxHashMap::default();
    let mut stats = FdStats::default();
    for m in groups.values() {
        let total: u32 = m.values().sum();
        stats.n_used += total as usize;
        let mx = m.values().copied().max().unwrap_or(0);
        stats.violations += (total - mx) as usize;
        for (v, c) in m {
            *target_totals.entry(v.clone()).or_insert(0) += *c as u64;
        }
    }
    if stats.n_used == 0 {
        return stats;
    }
    let n = stats.n_used as f64;
    let differ: f64 = 1.0
        - target_totals
            .values()
            .map(|&b| (b as f64 / n).powi(2))
            .sum::<f64>();
    let extra_rows: f64 = groups
        .values()
        .map(|m| m.values().map(|&c| c as f64).sum::<f64>() - 1.0)
        .sum();
    stats.expected_violations_chance = extra_rows * differ;
    let hy: f64 = target_totals
        .values()
        .map(|&b| {
            let p = b as f64 / n;
            -p * p.ln()
        })
        .sum();
    if hy <= 0.0 {
        return stats;
    }
    let mut mi = 0.0f64;
    // The chance term depends on a cell only through its margins
    // (a, b), so it is summed over the distinct margin values
    // weighted by how many groups and target values carry them:
    // O(distinct group sizes x distinct target counts) instead of
    // O(groups x target values), which grows with the square of
    // the rows when both sides are near-unique. There are at most
    // about sqrt(2n) distinct values of each margin.
    let mut group_sizes: std::collections::BTreeMap<u64, u64> = Default::default();
    for m in groups.values() {
        let a: u64 = m.values().map(|&c| c as u64).sum();
        for (v, &c) in m {
            let b = target_totals[v.as_slice()];
            let c = c as f64;
            mi += (c / n) * (c * n / (a as f64 * b as f64)).ln();
        }
        *group_sizes.entry(a).or_insert(0) += 1;
    }
    let mut target_counts: std::collections::BTreeMap<u64, u64> = Default::default();
    for &b in target_totals.values() {
        *target_counts.entry(b).or_insert(0) += 1;
    }
    let mut m0 = 0.0f64;
    let mut cache: FxHashMap<(u64, u64), f64> = FxHashMap::default();
    for (&a, &groups_with_a) in &group_sizes {
        for (&b, &values_with_b) in &target_counts {
            m0 += (groups_with_a * values_with_b) as f64
                * chance_cell(a, b, stats.n_used as u64, &mut cache);
        }
    }
    stats.fi = mi / hy;
    stats.expected_fi_chance = m0 / hy;
    stats.rfi = stats.fi - stats.expected_fi_chance;
    stats
}

/// Per-value (count, first row) tallies for one determinant key.
type ValueCounts = FxHashMap<Vec<u8>, (u32, u32)>;
/// Determinant key encoding -> per-value tallies.
type MappingGroups = FxHashMap<Vec<u8>, ValueCounts>;

/// Bespoke evidence payload for an FD finding: the mapping itself,
/// sampled. For a near-FD, the keys that map to more than one value
/// (the ambiguity the claim is about), worst first; for an exact FD,
/// the largest keys. Rows are {key, value, rows} with the key's
/// columns joined with " | ". Caps: 8 keys, 3 values per key, and no
/// collection when the determinant has more than 100,000 distinct
/// keys (the counts stay in the scalar metrics there). Returns
/// (mapping, ambiguous_keys, total_keys).
fn collect_mapping(
    table: &TypedTable,
    rows: &[u32],
    lhs: &[usize],
    rhs: usize,
) -> Option<(serde_json::Value, usize, usize)> {
    // key encoding -> value encoding -> (count, first row)
    let mut groups: MappingGroups = FxHashMap::default();
    for &rr in rows {
        let r = rr as usize;
        if lhs.iter().any(|&c| table.cols[c].is_null_at(r)) {
            continue;
        }
        if table.cols[rhs].is_null_at(r) {
            continue;
        }
        let mut key = Vec::with_capacity(16 * lhs.len());
        for &c in lhs {
            encode_value(&table.cols[c], r, &mut key);
        }
        if groups.len() > 100_000 && !groups.contains_key(&key) {
            return None;
        }
        let mut rv = Vec::with_capacity(16);
        encode_value(&table.cols[rhs], r, &mut rv);
        let e = groups.entry(key).or_default().entry(rv).or_insert((0, rr));
        e.0 += 1;
    }
    let total_keys = groups.len();
    let mut ambiguous: Vec<(&Vec<u8>, &ValueCounts)> =
        groups.iter().filter(|(_, m)| m.len() > 1).collect();
    let ambiguous_keys = ambiguous.len();
    let render_key = |first_row: u32| -> String {
        lhs.iter()
            .map(|&c| table.cols[c].render_cell(first_row as usize))
            .collect::<Vec<_>>()
            .join(" | ")
    };
    let mut out: Vec<serde_json::Value> = Vec::new();
    if ambiguous_keys > 0 {
        // Worst ambiguity first: most rows outside the majority value.
        ambiguous.sort_by_key(|(_, m)| {
            let total: u32 = m.values().map(|(c, _)| *c).sum();
            let mx = m.values().map(|(c, _)| *c).max().unwrap_or(0);
            std::cmp::Reverse((total - mx, total))
        });
        for (_, m) in ambiguous.iter().take(8) {
            let mut vals: Vec<&(u32, u32)> = m.values().collect();
            vals.sort_by_key(|(c, _)| std::cmp::Reverse(*c));
            for (count, first_row) in vals.iter().take(3) {
                out.push(json!({
                    "key": render_key(*first_row),
                    "value": table.cols[rhs].render_cell(*first_row as usize),
                    "rows": count,
                }));
            }
        }
    } else {
        let mut by_size: Vec<(&Vec<u8>, &ValueCounts)> = groups.iter().collect();
        by_size.sort_by_key(|(_, m)| std::cmp::Reverse(m.values().map(|(c, _)| *c).sum::<u32>()));
        for (_, m) in by_size.iter().take(8) {
            let (count, first_row) = m.values().next().unwrap();
            out.push(json!({
                "key": render_key(*first_row),
                "value": table.cols[rhs].render_cell(*first_row as usize),
                "rows": count,
            }));
        }
    }
    Some((serde_json::Value::Array(out), ambiguous_keys, total_keys))
}

/// Exact distinct-count of complete-row tuples over the given columns;
/// returns usize::MAX when any null is present (not a strict key).
pub(crate) fn count_distinct_tuples(table: &TypedTable, cols: &[usize]) -> usize {
    let n = table.n;
    let mut set: FxHashSet<Vec<u8>> = FxHashSet::default();
    for r in 0..n {
        if cols.iter().any(|&c| table.cols[c].is_null_at(r)) {
            return usize::MAX;
        }
        let mut key = Vec::with_capacity(16 * cols.len());
        for &c in cols {
            encode_value(&table.cols[c], r, &mut key);
        }
        set.insert(key);
        if set.len() > n {
            break;
        }
    }
    set.len()
}

// ---------- candidate evaluation (hash-based) ----------

#[derive(Default, Clone, Copy)]
struct Acc {
    n: u32,
    first: u64,
    first_c: u32,
    first_set: bool,
    second: u64,
    second_c: u32,
    any_second: bool,
    overflow: bool,
}

struct LhsGroups {
    gid: Vec<u32>, // u32::MAX = excluded
    n_groups: u32,
}

#[allow(clippy::needless_range_loop)]
fn phase_a(lhs: &[usize], ch: &ColHashes) -> LhsGroups {
    let m = ch.m;
    let mut gid = vec![u32::MAX; m];
    let mut groups: FxHashMap<u64, u32> = FxHashMap::default();
    let mut next: u32 = 0;
    for j in 0..m {
        let mut h: u64 = 0xcbf29ce484222325;
        let mut excluded = false;
        for &c in lhs {
            if ch.nulls[c][j] {
                excluded = true;
                break;
            }
            h = (h ^ ch.hashes[c][j]).wrapping_mul(0x100_0000_01B3);
        }
        if excluded {
            continue;
        }
        let g = *groups.entry(h).or_insert_with(|| {
            let g = next;
            next += 1;
            g
        });
        gid[j] = g;
    }
    LhsGroups {
        gid,
        n_groups: next,
    }
}

/// Evaluate one (LHS, RHS): (exact_candidate, est_violations, n_used).
fn eval_rhs(groups: &LhsGroups, rhs: usize, ch: &ColHashes) -> Option<(bool, usize, usize, usize)> {
    let mut accs = vec![Acc::default(); groups.n_groups as usize];
    let mut n_used = 0usize;
    for j in 0..ch.m {
        let g = groups.gid[j];
        if g == u32::MAX || ch.nulls[rhs][j] {
            continue;
        }
        let rh = ch.hashes[rhs][j];
        let a = &mut accs[g as usize];
        a.n += 1;
        n_used += 1;
        if !a.first_set {
            a.first = rh;
            a.first_set = true;
            a.first_c = 1;
        } else if rh == a.first {
            a.first_c += 1;
        } else if a.any_second && rh == a.second {
            a.second_c += 1;
        } else if !a.any_second {
            a.second = rh;
            a.second_c = 1;
            a.any_second = true;
        } else {
            a.overflow = true;
        }
    }
    if n_used < 30 {
        return None;
    }
    let mut exact = true;
    let mut violations = 0usize;
    let mut n_groups = 0usize;
    for a in &accs {
        if a.n == 0 {
            continue;
        }
        n_groups += 1;
        if a.any_second || a.overflow {
            exact = false;
        }
        let max_sub = if a.any_second {
            a.first_c.max(a.second_c)
        } else {
            a.first_c
        };
        violations += (a.n - max_sub.min(a.n)) as usize;
    }
    Some((exact, violations, n_used, n_groups))
}

// ---------- driver ----------

#[derive(Debug, Clone)]
struct Cand {
    lhs: Vec<usize>, // hash slots
    rhs: usize,      // hash slot
}

fn fd_finding(
    table: &TypedTable,
    lhs: &[usize],
    rhs: usize,
    sampled: bool,
    rows: &[u32],
    stats: &FdStats,
) -> Finding {
    let violations = stats.violations;
    let n_used = stats.n_used;
    let lhs_names: Vec<&str> = lhs.iter().map(|&i| table.names[i].as_str()).collect();
    let rhs_name = &table.names[rhs];
    let mut subject = BTreeMap::new();
    subject.insert("lhs".to_string(), json!(lhs_names));
    subject.insert("rhs".to_string(), json!(rhs_name));
    let mut evidence = BTreeMap::new();
    evidence.insert("violations".to_string(), json!(violations));
    evidence.insert("n_used".to_string(), json!(n_used));
    // Chance correction (see fd_stats): the fraction of the
    // target's information the determinant explains, the fraction
    // chance agreement predicts, and the difference.
    evidence.insert("fi".to_string(), json!(stats.fi));
    evidence.insert(
        "expected_fi_chance".to_string(),
        json!(stats.expected_fi_chance),
    );
    evidence.insert("rfi".to_string(), json!(stats.rfi));
    let conf = EvidenceBasis::Measured;
    evidence.insert("sampled".into(), json!(sampled));
    evidence.insert("population_rows".into(), json!(table.n));
    // Breadth of the determinant: distinct lhs tuples per verified row.
    // An exact mapping verified over many distinct inputs has survived
    // more chances to fail than one over a handful of repeated inputs,
    // and the exact-FD score below scales with it instead of paying a
    // flat 0.85 for exactness alone.
    let lhs_distinct = count_distinct_tuples(table, lhs);
    if lhs_distinct != usize::MAX {
        evidence.insert("lhs_distinct".into(), json!(lhs_distinct));
    }
    let breadth = if lhs_distinct == usize::MAX || n_used == 0 {
        1.0
    } else {
        (lhs_distinct as f64 / n_used as f64).min(1.0)
    };
    evidence.insert(
        "method".to_string(),
        json!(if sampled {
            "sampled_candidate"
        } else {
            "exact"
        }),
    );
    // The mapping itself, sampled (see collect_mapping for the caps).
    match collect_mapping(table, rows, lhs, rhs) {
        Some((mapping, ambiguous_keys, total_keys)) => {
            evidence.insert("mapping".into(), mapping);
            evidence.insert("mapping_keys".into(), json!(total_keys));
            if ambiguous_keys > 0 {
                evidence.insert("mapping_ambiguous_keys".into(), json!(ambiguous_keys));
            }
        }
        None => {
            evidence.insert(
                "mapping_omitted".into(),
                json!("more than 100000 distinct keys"),
            );
        }
    }
    // Full-table exact wording is reserved for full-data verification.
    // Zero violations on a stratified sample only support a candidate:
    // the claim names the sample and the population, and the evidence
    // below carries `sampled` and `population_rows` for the same basis.
    if violations == 0 {
        let claim = if sampled {
            format!(
                "On {} sampled rows out of {} rows: {} → {} (candidate: 0 violations in the sample; not verified on the full table)",
                n_used,
                table.n,
                lhs_names.join(", "),
                rhs_name
            )
        } else {
            format!(
                "{} → {} ({} is a function of {}; 0 violations in {} rows)",
                lhs_names.join(", "),
                rhs_name,
                rhs_name,
                lhs_names.join(", "),
                n_used
            )
        };
        Finding::new(
            Pattern::FunctionalDependency,
            subject,
            claim,
            conf,
            // The lower of the breadth score and the reliable
            // fraction of information: where breadth already gives
            // the lower value (every low-cardinality lookup FD) the
            // score is unchanged; the RFI term binds only where
            // chance agreement is doing the work, so a determinant
            // no finer than the agreement it produces is not
            // rewarded for its distinct count.
            (0.5 + 0.35 * breadth).min(stats.rfi.clamp(0.0, 1.0)),
            evidence,
            Some(format!(
                "inspect the mapping and its scope before treating {rhs_name} as derived"
            )),
            Method::new(
                "functional_dependencies",
                "value_mapping",
                "tane-style lattice + exact verification (onceover v0.1)",
            ),
        )
    } else {
        let g1 = violations as f64 / n_used as f64;
        evidence.insert("g1".to_string(), json!(g1));
        let claim = if sampled {
            format!(
                "On {} sampled rows out of {} rows: {} → {} holds on {:.2}% of the sample ({} violations; not verified on the full table)",
                n_used,
                table.n,
                lhs_names.join(", "),
                rhs_name,
                100.0 * (1.0 - g1),
                violations
            )
        } else if violations * 200 < n_used {
            // Under half a percent of violations the share rounds to
            // 100% in the digest, which then reads "holds on 100% of
            // rows (1 violations ...)" (issue #561): count instead.
            format!(
                "{} → {} holds on all but {} of {} rows",
                lhs_names.join(", "),
                rhs_name,
                violations,
                n_used
            )
        } else {
            format!(
                "{} → {} holds on {:.2}% of rows ({} violations in {} rows)",
                lhs_names.join(", "),
                rhs_name,
                100.0 * (1.0 - g1),
                violations,
                n_used
            )
        };
        Finding::new(
            Pattern::FunctionalDependency,
            subject,
            claim,
            conf,
            // Capped by the reliable fraction of information, like
            // the exact score: an approximate dependency whose
            // agreement chance predicts scores near zero.
            0.72f64.min(stats.rfi.clamp(0.0, 1.0)),
            evidence,
            Some(format!(
                "{} is almost determined by {}; inspect the {} violations",
                rhs_name,
                lhs_names.join(", "),
                violations
            )),
            Method::new(
                "functional_dependencies",
                "value_mapping",
                "tane-style lattice + exact verification (onceover v0.1)",
            ),
        )
    }
}

/// Discover FDs, AFDs and UCCs.
pub fn discover(
    table: &TypedTable,
    info: &[ColInfo],
    cfg: &FdConfig,
    excluded_targets: &[usize],
) -> DepsOutcome {
    let mut out = DepsOutcome::default();
    let n = table.n;
    if n < 30 || info.is_empty() {
        out.coverage = "skipped: fewer than 30 rows".into();
        return out;
    }

    // ---- eligibility ----
    let eligible: Vec<usize> = (0..info.len())
        .filter(|&i| {
            info[i].distinct >= 2
                && info[i].n_nonnull() >= 30
                && info[i].card_role != "other"
                && info[i].dtype != "null"
        })
        .collect();

    let n_eligible_lhs = eligible
        .iter()
        .filter(|&&i| info[i].distinct_ratio() < 0.98 && info[i].distinct <= 100_000)
        .count();
    let mut lhs_pool: Vec<usize> = eligible
        .iter()
        .copied()
        .filter(|&i| info[i].distinct_ratio() < 0.98 && info[i].distinct <= 100_000)
        .collect();
    lhs_pool.sort_by(|&a, &b| {
        let ca = (info[a].card_role == "categorical") as u8;
        let cb = (info[b].card_role == "categorical") as u8;
        cb.cmp(&ca)
            .then(info[a].distinct.cmp(&info[b].distinct))
            .then(a.cmp(&b))
    });
    // Broad screening considers every eligible determinant and target.
    // Per-target shortlists keep lattice search tractable on wide tables and
    // keep local bit masks below 64 slots, irrespective of input width.
    // Frame-role scaffolding (index, identifier, timestamp, assembled
    // parts) is excluded as a target: dependencies *on* a counter or a
    // calendar part restate the frame's construction, not the data.
    // Determinants are unchanged.
    let rhs_pool: Vec<usize> = eligible
        .iter()
        .copied()
        .filter(|i| !excluded_targets.contains(i))
        .collect();
    let n_eligible_rhs = rhs_pool.len();
    let rows = subsample_rows(table, cfg.row_cap);
    let sampled = rows.len() < n;
    if lhs_pool.is_empty() || rhs_pool.is_empty() {
        discover_uccs(table, info, cfg, &mut out);
        out.coverage = format!(
            "all {} columns checked for keys; no eligible dependency determinants",
            info.len()
        );
        return out;
    }
    let screen_rows = subsample_rows(table, 2048.min(cfg.row_cap));
    let broad_cols: Vec<&TypedCol> = table.cols.iter().collect();
    let broad = build_hashes(&broad_cols, &screen_rows);
    let mut scores: Vec<Vec<(usize, f64)>> = vec![Vec::new(); info.len()];
    for &lhs in &lhs_pool {
        let groups = phase_a(&[lhs], &broad);
        for &rhs in &rhs_pool {
            if lhs == rhs {
                continue;
            }
            if let Some((_, violations, used, _)) = eval_rhs(&groups, rhs, &broad) {
                scores[rhs].push((lhs, violations as f64 / used as f64));
            }
        }
    }
    let mut all_cands = Vec::new();
    let mut screened_pairs = 0usize;
    let mut triple_targets = 0usize;
    let mut shortlist_capped = 0usize;
    let mut pool3_capped = 0usize;
    for &rhs in &rhs_pool {
        let ranked = &mut scores[rhs];
        screened_pairs += ranked.len();
        if ranked.len() > cfg.lhs_cap.min(62) {
            shortlist_capped += 1;
        }
        ranked.sort_by(|a, b| {
            a.1.total_cmp(&b.1)
                .then(info[a.0].distinct.cmp(&info[b.0].distinct))
                .then(info[a.0].name.cmp(&info[b.0].name))
        });
        ranked.truncate(cfg.lhs_cap.min(62));
        let mut hash_cols: Vec<usize> = ranked.iter().map(|&(c, _)| c).collect();
        let rhs_slot = hash_cols.len();
        hash_cols.push(rhs);
        let refs: Vec<_> = hash_cols.iter().map(|&c| &table.cols[c]).collect();
        let ch = build_hashes(&refs, &screen_rows);
        let lhs_slots: Vec<_> = (0..rhs_slot).collect();
        let reach = SetReach {
            distinct: hash_cols.iter().map(|&c| info[c].distinct).collect(),
            rows: rows.len(),
        };
        let mut known_exact = FxHashSet::default();
        let mut local_cands = Vec::new();
        for level in 1..=cfg.max_lhs_size {
            let pool = if level >= 3 {
                if lhs_slots.len() > cfg.lhs3_cap {
                    pool3_capped += 1;
                }
                level3_pool(&known_exact, &lhs_slots, cfg.lhs3_cap)
            } else {
                lhs_slots.clone()
            };
            let sets = combinations(&pool, level);
            let (exact, candidates, approximate) =
                run_level(&sets, &[rhs_slot], &ch, &known_exact, cfg, &reach);
            known_exact.extend(exact);
            local_cands.extend(candidates);
            local_cands.extend(approximate);
        }
        // Standard-tier size-3 step: deep searches three-column
        // determinants everywhere; at the standard size cap of 2, a
        // target no exact FD explains gets the size-3 step on its
        // own, from the same shortlisted pool deep uses.
        if cfg.max_lhs_size == 2 && known_exact.is_empty() {
            triple_targets += 1;
            if lhs_slots.len() > cfg.lhs3_cap {
                pool3_capped += 1;
            }
            let pool = level3_pool(&known_exact, &lhs_slots, cfg.lhs3_cap);
            let sets = combinations(&pool, 3);
            let (exact, candidates, approximate) =
                run_level(&sets, &[rhs_slot], &ch, &known_exact, cfg, &reach);
            known_exact.extend(exact);
            local_cands.extend(candidates);
            local_cands.extend(approximate);
        }
        all_cands.extend(local_cands.into_iter().map(|candidate| Cand {
            lhs: candidate.lhs.iter().map(|&slot| hash_cols[slot]).collect(),
            rhs,
        }));
    }

    // ---- exact verification of all candidates (parallel) ----
    let verified: Vec<Option<FdStats>> = all_cands
        .par_iter()
        .map(|c| {
            let stats = fd_stats(table, &rows, &c.lhs, c.rhs);
            if stats.n_used < 30 {
                return None;
            }
            Some(stats)
        })
        .collect();

    // ---- classification ----
    // Approximate candidates are selected per target by the
    // reliable fraction of information, not by violation rate: a
    // refinement whose lower violation count is what chance
    // predicts for its smaller groups scores lower, not higher,
    // so an unrelated column cannot join the determinant by
    // splitting groups (issue #128). Ties fall to the smaller
    // determinant, then to the lower violation rate.
    type AfdBest = (f64, f64, Vec<usize>, FdStats);
    let mut exact_fds: Vec<(Vec<usize>, usize)> = Vec::new();
    let mut best_afd: FxHashMap<usize, AfdBest> = FxHashMap::default();
    for (cand, v) in all_cands.iter().zip(verified) {
        let Some(stats) = v else {
            continue;
        };
        let lhs_orig: Vec<usize> = cand.lhs.clone();
        let rhs_orig = cand.rhs;
        if stats.violations == 0 {
            // An exact mapping is evidence only where chance could
            // have broken it: a determinant whose groups hold one row
            // each, or a target that is nearly constant, satisfies
            // any mapping. Below MIN_CHANCE_VIOLATIONS expected
            // violations under random pairing, the mapping is neither
            // stated nor used as structure downstream.
            if stats.expected_violations_chance < MIN_CHANCE_VIOLATIONS {
                out.n_exact_chance += 1;
                continue;
            }
            out.findings.push(fd_finding(
                table, &lhs_orig, rhs_orig, sampled, &rows, &stats,
            ));
            exact_fds.push((lhs_orig, rhs_orig));
        } else {
            let g1 = stats.violations as f64 / stats.n_used as f64;
            if g1 > cfg.afd_g1_max {
                continue;
            }
            if stats.rfi < MIN_RFI || stats.expected_violations_chance < MIN_CHANCE_VIOLATIONS {
                out.n_afd_chance += 1;
                continue;
            }
            {
                let better = match best_afd.get(&rhs_orig) {
                    Some((r, g, l, _)) => {
                        stats.rfi > *r + 1e-12
                            || ((stats.rfi - *r).abs() <= 1e-12
                                && (lhs_orig.len() < l.len()
                                    || (lhs_orig.len() == l.len() && g1 < *g - 1e-12)))
                    }
                    None => true,
                };
                if better {
                    best_afd.insert(rhs_orig, (stats.rfi, g1, lhs_orig, stats));
                }
            }
        }
    }

    // An exact refinement (X, Z -> Y) does not explain away exceptions
    // to a simpler dependency (X ~> Y). Suppress only AFDs already implied
    // by an exact dependency on a subset of their own determinant.
    type AfdEntry = (usize, AfdBest);
    let mut afd_sorted: Vec<AfdEntry> = best_afd.into_iter().collect();
    afd_sorted.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1 .0.total_cmp(&b.1 .0))
            .then_with(|| a.1 .2.cmp(&b.1 .2))
    });
    for (rhs_orig, (_rfi, _g1, lhs_orig, stats)) in afd_sorted {
        if exact_fds
            .iter()
            .any(|(lhs, rhs)| *rhs == rhs_orig && lhs.iter().all(|c| lhs_orig.contains(c)))
        {
            continue;
        }
        out.findings.push(fd_finding(
            table, &lhs_orig, rhs_orig, sampled, &rows, &stats,
        ));
        out.n_afd += 1;
    }

    out.n_exact = exact_fds.len();
    out.exact_fds = exact_fds;

    // ---- UCCs ----
    discover_uccs(table, info, cfg, &mut out);
    out.sampled = sampled;
    if shortlist_capped > 0 {
        out.caps_bound.insert(
            0,
            format!(
                "determinant shortlist cap {} bound for {} of {} targets",
                cfg.lhs_cap.min(62),
                shortlist_capped,
                n_eligible_rhs
            ),
        );
    }
    if pool3_capped > 0 {
        let at = usize::from(shortlist_capped > 0);
        out.caps_bound.insert(
            at,
            format!(
                "size-3 pool cap {} bound for {} targets",
                cfg.lhs3_cap, pool3_capped
            ),
        );
    }

    // ---- coverage ----
    let mut cov = format!(
        "all {} eligible lhs / {} eligible rhs columns screened ({} directed pairs over {} rows); per-target lhs cap {}; levels <= {}; verification rows {} ({})",
        n_eligible_lhs, n_eligible_rhs, screened_pairs, screen_rows.len(), cfg.lhs_cap.min(62), cfg.max_lhs_size,
        rows.len(), if sampled { "stratified sample" } else { "full" },
    );
    if sampled {
        cov.push_str(&format!(
            " of {} rows; sample-verified zero-violation mappings are candidates, not full-table facts",
            n
        ));
    }
    cov.push_str(&format!("; {} exact FDs, {} AFDs{}; composite keys screen all eligible pairs, verify up to {} candidates (skipped when a single-column key exists); deep triples use up to 12 shortlisted columns", out.n_exact, out.n_afd, if out.n_afd_chance + out.n_exact_chance > 0 { format!(" ({} exact more not stated: random pairing would break them fewer than {MIN_CHANCE_VIOLATIONS} times; {} approximate more not stated: reliable fraction of information below {MIN_RFI}, or the same chance bar)", out.n_exact_chance, out.n_afd_chance) } else { String::new() }, cfg.key_pair_cap));
    if triple_targets > 0 {
        cov.push_str(&format!(
            "; size-3 determinants screened for {} of {} targets with no exact FD at size <= {} (standard-tier step)",
            triple_targets, n_eligible_rhs, cfg.max_lhs_size
        ));
    }
    if !out.caps_bound.is_empty() {
        cov.push_str(&format!("; caps bound: {}", out.caps_bound.join("; ")));
    }
    if out.triple_key_search {
        cov.push_str(
            "; no 1- or 2-column key exists, so 3-column key combinations were screened (standard-tier step)",
        );
    }
    out.coverage = cov;

    out
}

fn combinations(items: &[usize], k: usize) -> Vec<Vec<usize>> {
    let mut out = Vec::new();
    if k == 0 || items.len() < k {
        return out;
    }
    let mut idx: Vec<usize> = (0..k).collect();
    loop {
        out.push(idx.iter().map(|&i| items[i]).collect());
        let mut i = k;
        loop {
            if i == 0 {
                return out;
            }
            i -= 1;
            if idx[i] < items.len() - (k - i) {
                idx[i] += 1;
                for j in i + 1..k {
                    idx[j] = idx[j - 1] + 1;
                }
                break;
            }
        }
    }
}

fn level3_pool(
    known_exact: &FxHashSet<(usize, u64)>,
    lhs_slots: &[usize],
    cap: usize,
) -> Vec<usize> {
    // LHS slots that produced the most exact FDs — most likely determinants.
    let mut score = vec![0u32; lhs_slots.len()];
    for (_rhs, bits) in known_exact.iter() {
        for (i, &s) in lhs_slots.iter().enumerate() {
            if (bits & (1u64 << s)) != 0 {
                score[i] += 1;
            }
        }
    }
    let mut ranked: Vec<usize> = (0..lhs_slots.len()).collect();
    ranked.sort_by(|&a, &b| score[b].cmp(&score[a]).then(b.cmp(&a)));
    ranked.truncate(cap);
    let mut slots: Vec<usize> = ranked.iter().map(|&i| lhs_slots[i]).collect();
    slots.sort_unstable();
    slots
}

/// Evaluate one level of LHS sets against all RHS candidates.
/// Returns (new exact (rhs, lhs-mask) pairs, exact candidates, afd candidates).
/// What the full verification rows can hold for a determinant set:
/// each shortlisted slot's distinct count over the table, and the
/// number of verification rows.
struct SetReach {
    distinct: Vec<usize>,
    rows: usize,
}

impl SetReach {
    /// Whether the set can be near-unique on the verification rows:
    /// its value combinations number at most the product of its
    /// columns' distinct counts.
    fn can_be_near_unique(&self, lhs: &[usize]) -> bool {
        let combos = lhs
            .iter()
            .fold(1.0f64, |acc, &slot| acc * self.distinct[slot] as f64);
        combos >= 0.95 * self.rows as f64
    }
}

fn run_level(
    sets: &[Vec<usize>],
    rhs_slots: &[usize],
    ch: &ColHashes,
    known_exact: &FxHashSet<(usize, u64)>,
    cfg: &FdConfig,
    reach: &SetReach,
) -> (Vec<(usize, u64)>, Vec<Cand>, Vec<Cand>) {
    type LevelRow = Vec<Option<(usize, bool, usize, usize, usize)>>;
    let results: Vec<LevelRow> = sets
        .par_iter()
        .map(|lhs| {
            let groups = phase_a(lhs, ch);
            let mut row_out = Vec::with_capacity(rhs_slots.len());
            for &rhs in rhs_slots {
                if lhs.contains(&rhs) || subset_determines(lhs, rhs, known_exact) {
                    row_out.push(None);
                    continue;
                }
                match eval_rhs(&groups, rhs, ch) {
                    Some((exact, violations, n_used, n_groups)) => {
                        row_out.push(Some((rhs, exact, violations, n_used, n_groups)))
                    }
                    None => row_out.push(None),
                }
            }
            row_out
        })
        .collect();

    let mut new_exact: Vec<(usize, u64)> = Vec::new();
    let mut cands = Vec::new();
    let mut afd_cands = Vec::new();
    for (lhs, row_out) in sets.iter().zip(results) {
        for item in row_out.into_iter().flatten() {
            let (rhs, exact, violations, n_used, n_groups) = item;
            // A near-unique LHS (approximate composite key) trivially
            // determines every RHS — that is the key story, not K spurious
            // "X, Y -> everything" findings.
            //
            // Near-uniqueness on the screen sample only carries over
            // when the full rows can hold that many combinations. Two
            // 200-level columns are near-unique on 2,048 sampled rows
            // and hold at most 40,000 combinations over 50,000 rows,
            // so there they are a real determinant: the candidate goes
            // to exact verification on the full rows. Its screen-level
            // exactness is trivial, so it is not recorded as a known
            // exact FD and prunes nothing.
            if n_groups as f64 >= 0.95 * n_used as f64 {
                if reach.can_be_near_unique(lhs) {
                    continue;
                }
                let g1 = violations as f64 / n_used.max(1) as f64;
                if exact || g1 <= cfg.afd_g1_max {
                    afd_cands.push(Cand {
                        lhs: lhs.clone(),
                        rhs,
                    });
                }
                continue;
            }
            let bits = mask_of(lhs);
            if exact {
                new_exact.push((rhs, bits));
                cands.push(Cand {
                    lhs: lhs.clone(),
                    rhs,
                });
            } else {
                let g1 = violations as f64 / n_used.max(1) as f64;
                if g1 <= cfg.afd_g1_max {
                    afd_cands.push(Cand {
                        lhs: lhs.clone(),
                        rhs,
                    });
                }
            }
        }
    }
    (new_exact, cands, afd_cands)
}

fn mask_of(lhs: &[usize]) -> u64 {
    let mut m = 0u64;
    for &s in lhs {
        m |= 1u64 << s;
    }
    m
}

fn subset_determines(lhs: &[usize], rhs: usize, known_exact: &FxHashSet<(usize, u64)>) -> bool {
    let n = lhs.len();
    for mask in 1..(1u64 << n) {
        let mut sub = 0u64;
        for (i, &s) in lhs.iter().enumerate() {
            if (mask & (1 << i)) != 0 {
                sub |= 1u64 << s;
            }
        }
        if known_exact.contains(&(rhs, sub)) {
            return true;
        }
    }
    false
}

pub fn discover_keys(table: &TypedTable, info: &[ColInfo], cfg: &FdConfig) -> DepsOutcome {
    let mut out = DepsOutcome::default();
    discover_uccs(table, info, cfg, &mut out);
    out
}

fn discover_uccs(table: &TypedTable, info: &[ColInfo], cfg: &FdConfig, out: &mut DepsOutcome) {
    let n = table.n;
    // Single-column keys: null-free and unique.
    let mut single: Vec<usize> = (0..info.len())
        .filter(|&i| info[i].null_count == 0 && info[i].distinct == n && n > 0)
        .collect();
    single.sort_by(|&a, &b| {
        crate::fd::key_score(&info[b])
            .total_cmp(&crate::fd::key_score(&info[a]))
            .then(a.cmp(&b))
    });
    out.single_unique = single;

    // A unique float is a measurement, so it doesn't end the search for a key.
    let has_label_key = out
        .single_unique
        .iter()
        .any(|&c| !matches!(info[c].dtype.as_str(), "float32" | "float64"));
    if has_label_key || cfg.max_lhs_size < 2 || n < 30 {
        return;
    }

    let plausible: Vec<usize> = (0..info.len())
        .filter(|&i| {
            info[i].null_count == 0
                && info[i].distinct >= 2
                && info[i].distinct < n
                && info[i].card_role != "other"
                && !matches!(info[i].dtype.as_str(), "float32" | "float64")
        })
        .collect();
    if plausible.len() < 2 {
        return;
    }
    let mut ranked = plausible;
    ranked.sort_by(|&a, &b| {
        info[b]
            .distinct_ratio()
            .total_cmp(&info[a].distinct_ratio())
            .then(a.cmp(&b))
    });
    let sample = subsample_rows(table, 2048);
    let refs: Vec<_> = ranked.iter().map(|&c| &table.cols[c]).collect();
    let hashes = build_hashes(&refs, &sample);
    let mut candidates = Vec::new();
    for i in 0..ranked.len() {
        for j in i + 1..ranked.len() {
            let mut seen = FxHashSet::default();
            let unique =
                (0..sample.len()).all(|r| seen.insert((hashes.hashes[i][r], hashes.hashes[j][r])));
            let cells = info[ranked[i]].distinct as f64 * info[ranked[j]].distinct as f64;
            if unique && cells <= (n as f64) * (n as f64) / KEY_CHANCE_DIVISOR {
                candidates.push((ranked[i], ranked[j]));
            }
        }
    }
    candidates.sort_by(|&(a, b), &(c, d)| {
        let score = |x: usize, y: usize| key_score(&info[x]) + key_score(&info[y]);
        score(c, d)
            .total_cmp(&score(a, b))
            .then(info[a].name.cmp(&info[c].name))
            .then(info[b].name.cmp(&info[d].name))
    });
    if candidates.len() > cfg.key_pair_cap {
        out.caps_bound.push(format!(
            "composite-key verification cap {} bound ({} candidate pairs)",
            cfg.key_pair_cap,
            candidates.len()
        ));
    }
    candidates.truncate(cfg.key_pair_cap);
    let mut composite = Vec::new();
    for (a, b) in candidates {
        if tuple_hash_unique(table, &[a, b]) && count_distinct_tuples(table, &[a, b]) == n {
            composite.push(vec![a, b]);
        }
    }
    // Three columns are tried when two found no key. Too many combinations
    // for the row count would be unique by chance, so they don't qualify.
    // Below the size-3 cap this search is the standard-tier size-3
    // key step, and `triple_key_search` discloses that it ran.
    if cfg.max_lhs_size >= 3 || composite.is_empty() {
        let base: Vec<usize> = ranked
            .iter()
            .copied()
            .filter(|&c| {
                !composite.iter().any(|p: &Vec<usize>| p.contains(&c))
                    && !out.single_unique.contains(&c)
            })
            .take(12)
            .collect();
        if cfg.max_lhs_size < 3 && base.len() >= 3 {
            out.triple_key_search = true;
        }
        let position = |c: usize| ranked.iter().position(|&x| x == c);
        for comb in combinations(&base, 3) {
            let cells: f64 = comb.iter().map(|&c| info[c].distinct as f64).product();
            if cells > (n as f64) * (n as f64) / KEY_CHANCE_DIVISOR {
                continue;
            }
            let on_sample = {
                let positions: Vec<usize> = comb.iter().filter_map(|&c| position(c)).collect();
                let mut seen = FxHashSet::default();
                (0..sample.len()).all(|r| {
                    seen.insert((
                        hashes.hashes[positions[0]][r],
                        hashes.hashes[positions[1]][r],
                        hashes.hashes[positions[2]][r],
                    ))
                })
            };
            if on_sample
                && tuple_hash_unique(table, &comb)
                && count_distinct_tuples(table, &comb) == n
            {
                composite.push(comb);
            }
        }
    }
    out.composite_uccs = composite;
}

fn value_hash64(col: &TypedCol, r: usize) -> u64 {
    match col {
        TypedCol::I64 { vals } => vals.at(r).map(|v| v as u64).unwrap_or(0),
        TypedCol::U64 { vals } => vals.at(r).unwrap_or(0),
        TypedCol::F64 { vals } => vals.at(r).map(|v| v.to_bits()).unwrap_or(0),
        TypedCol::Decimal { vals, .. } => vals[r].map(|v| fnv64(&v.to_le_bytes())).unwrap_or(0),
        TypedCol::Str { vals } => match vals[r] {
            Some(s) => fnv64(s.as_bytes()),
            None => 0,
        },
        TypedCol::StrOwned { vals } => match &vals[r] {
            Some(s) => fnv64(s.as_bytes()),
            None => 0,
        },
        TypedCol::Bool { vals } => match vals[r] {
            Some(true) => 1,
            Some(false) => 2,
            None => 0,
        },
        TypedCol::Date { vals } => vals[r].map(|v| v as u64).unwrap_or(0),
        TypedCol::Datetime { vals, .. } => vals[r].map(|v| v as u64).unwrap_or(0),
        TypedCol::Null { .. } | TypedCol::Other { .. } => 0,
    }
}

/// Fast distinctness check over combined per-column hashes. False means
/// "definitely not unique (or a 2^-64 collision)"; true requires exact
/// confirmation by the caller.
fn tuple_hash_unique(table: &TypedTable, cols: &[usize]) -> bool {
    let mut set: FxHashSet<u64> = FxHashSet::default();
    for r in 0..table.n {
        let mut h: u64 = 0xcbf29ce484222325;
        for &c in cols {
            h = (h ^ value_hash64(&table.cols[c], r)).wrapping_mul(0x100_0000_01B3);
        }
        if !set.insert(h) {
            return false;
        }
    }
    true
}

/// Key-plausibility score (higher is better).
pub fn key_score(info: &ColInfo) -> f64 {
    let affinity = match info.dtype.as_str() {
        "int8" | "int16" | "int32" | "int64" => 1.0,
        "uint8" | "uint16" | "uint32" | "uint64" => 1.0,
        "string" => 0.8,
        "datetime" | "date" => 0.4,
        "float32" | "float64" => 0.2,
        _ => 0.0,
    };
    let name_hit = [
        "id", "key", "keys", "code", "no", "num", "number", "uuid", "guid", "sku", "ref",
    ];
    let lower = info.name.to_lowercase();
    let tokens: Vec<&str> = lower.split(|c: char| !c.is_alphanumeric()).collect();
    let name = if tokens.iter().any(|t| name_hit.contains(t)) {
        1.0
    } else {
        0.0
    };
    let completeness = 1.0 - info.null_count as f64 / info.n.max(1) as f64;
    0.4 * completeness + 0.4 * affinity + 0.2 * name
}

#[cfg(test)]
mod tests {
    use super::*;
    use onceover_core::extract;
    use polars::df;

    fn info_for(table: &TypedTable) -> Vec<ColInfo> {
        table
            .cols
            .iter()
            .enumerate()
            .map(|(i, col)| {
                let counts = onceover_core::build_counts(col, 1_000_000);
                ColInfo {
                    name: table.names[i].clone(),
                    dtype: table.dtypes[i].clone(),
                    card_role: String::new(),
                    n: table.n,
                    null_count: col.null_count(),
                    distinct: counts.distinct,
                    dup_examples: vec![],
                }
            })
            .collect()
    }

    #[test]
    fn excluded_targets_get_no_dependencies() {
        // counter -> part is exact; with the part excluded as a
        // target, no finding or exact FD may name it as the RHS.
        let mut counter: Vec<Option<i64>> = Vec::new();
        let mut part: Vec<Option<i64>> = Vec::new();
        let mut val: Vec<Option<f64>> = Vec::new();
        for i in 0..200i64 {
            counter.push(Some(i % 100));
            part.push(Some((i % 100) % 12));
            val.push(Some((i % 5) as f64));
        }
        let df = df! {
            "counter" => counter,
            "part" => part,
            "val" => val,
        }
        .unwrap();
        let table = extract(&df);
        let info = info_for(&table);
        let part_idx = table.names.iter().position(|n| n == "part").unwrap();
        let out = discover(&table, &info, &FdConfig::default(), &[part_idx]);
        assert!(out.exact_fds.iter().all(|(_, rhs)| *rhs != part_idx));
        assert!(out
            .findings
            .iter()
            .all(|f| f.subject.target.as_deref() != Some("part")));
        // Unexcluded, the same dependency is found.
        let out = discover(&table, &info, &FdConfig::default(), &[]);
        assert!(out.exact_fds.iter().any(|(_, rhs)| *rhs == part_idx));
    }

    #[test]
    fn finds_exact_and_approximate_fds() {
        // region -> region_name exact; region -> manager with 2 violations.
        let mut region: Vec<Option<i64>> = Vec::new();
        let mut rname: Vec<Option<&str>> = Vec::new();
        let mut mgr: Vec<Option<&str>> = Vec::new();
        let teams = ["alpha", "beta", "gamma"];
        for i in 0..300 {
            let t = (i % 3) as usize;
            region.push(Some(t as i64));
            rname.push(Some(teams[t]));
            if i == 100 || i == 200 {
                mgr.push(Some("odd_manager")); // 2 violations
            } else {
                mgr.push(Some(teams[t]));
            }
        }
        let df = df! {
            "region_id" => region,
            "region_name" => rname,
            "manager" => mgr,
        }
        .unwrap();
        let table = extract(&df);
        let info = info_for(&table);
        let out = discover(&table, &info, &FdConfig::default(), &[]);
        let exact: Vec<_> = out
            .findings
            .iter()
            .filter(|f| {
                f.is(onceover_report::Category::Dependencies, Some("functional"))
                    && f.specification.form.as_deref() == Some("value_mapping")
                    && f.metrics()
                        .get("violations")
                        .and_then(serde_json::Value::as_u64)
                        == Some(0)
            })
            .collect();
        assert!(
            exact
                .iter()
                .any(|f| f.claim.contains("region_id → region_name")),
            "claims: {:?}",
            out.findings
                .iter()
                .map(|f| f.claim.clone())
                .collect::<Vec<_>>()
        );
        let afd: Vec<_> = out
            .findings
            .iter()
            .filter(|f| {
                f.is(onceover_report::Category::Dependencies, Some("functional"))
                    && f.metrics()
                        .get("violations")
                        .and_then(serde_json::Value::as_u64)
                        .is_some_and(|n| n > 0)
            })
            .collect();
        assert!(afd.iter().any(|f| f.claim.contains("region_id → manager")));
        assert!(afd
            .iter()
            .any(|f| f.metrics()["violations"].as_u64() == Some(2)));
    }

    #[test]
    fn rare_unsampled_violation_is_not_a_full_table_fd() {
        // A single determinant group outside the verification sample
        // breaks key -> code on the full table. The sample sees no
        // violation, so the claim must be a sample-scoped candidate.
        let n = 600usize;
        let cap = 60usize;
        let key: Vec<i64> = (0..n as i64).map(|i| i % 50).collect();
        // The sampler is content-keyed, so choose a violating row that is
        // outside the sample of the final frame, not merely outside a
        // sample of the pristine frame.
        let mut chosen = None;
        for candidate in 0..n {
            let mut code = key.clone();
            code[candidate] = (key[candidate] + 1) % 50;
            let frame = df! {
                "key" => key.clone(),
                "code" => code,
            }
            .unwrap();
            let table = extract(&frame);
            let sampled = subsample_rows(&table, cap);
            if !sampled.contains(&(candidate as u32)) {
                chosen = Some((candidate, sampled));
                break;
            }
        }
        let (violation_row, sampled) =
            chosen.expect("a 60-row content sample of 600 rows leaves an unsampled row");
        let mut code = key.clone();
        code[violation_row] = (key[violation_row] + 1) % 50;
        let df = df! {
            "key" => key,
            "code" => code,
        }
        .unwrap();
        let table = extract(&df);
        let info = info_for(&table);
        let all_rows: Vec<u32> = (0..n as u32).collect();
        assert_eq!(verify_fd(&table, &sampled, &[0], 1).1, 0);
        assert_eq!(verify_fd(&table, &all_rows, &[0], 1).1, 1);

        let cfg = FdConfig {
            row_cap: cap,
            ..FdConfig::default()
        };
        let out = discover(&table, &info, &cfg, &[]);
        assert!(out.sampled);
        let f = out
            .findings
            .iter()
            .find(|f| f.claim.contains("key → code"))
            .expect("sample-zero FD must be reported");
        assert!(f.claim.contains("sampled"), "{}", f.claim);
        assert!(f.claim.contains(&format!("of {n} rows:")), "{}", f.claim);
        assert!(!f.claim.contains("is a function of"), "{}", f.claim);
        assert!(
            f.claim.contains("not verified on the full table"),
            "{}",
            f.claim
        );
        let m = f.metrics();
        assert_eq!(m.get("sampled").and_then(|v| v.as_bool()), Some(true));
        assert_eq!(
            m.get("population_rows").and_then(|v| v.as_u64()),
            Some(n as u64)
        );
        assert_eq!(
            m.get("method").and_then(|v| v.as_str()),
            Some("sampled_candidate")
        );
        assert_eq!(
            f.evidence[0].scope.sampling,
            onceover_report::Sampling::Sample
        );
        assert_eq!(f.evidence[0].scope.population_rows, Some(n));
        assert!(
            out.coverage.contains("candidates, not full-table facts"),
            "{}",
            out.coverage
        );

        // With the whole table verified, the rare violation is counted.
        let full_cfg = FdConfig {
            row_cap: n,
            ..FdConfig::default()
        };
        let full = discover(&table, &info, &full_cfg, &[]);
        assert!(!full.sampled);
        let full_f = full
            .findings
            .iter()
            .find(|f| f.claim.contains("key → code"))
            .expect("the one violation still qualifies as an AFD");
        assert!(
            full_f.claim.contains("holds on all but 1 of 600 rows"),
            "{}",
            full_f.claim
        );
        assert!(!full_f.claim.contains("sampled"), "{}", full_f.claim);
    }

    #[test]
    fn exact_refinement_does_not_hide_simpler_approximate_dependency() {
        let n = 600;
        let region: Vec<_> = (0..n).map(|i| (i % 3) as i64).collect();
        let exceptions: Vec<_> = (0..n).map(|i| i == 100 || i == 200).collect();
        let manager: Vec<_> = region
            .iter()
            .zip(&exceptions)
            .map(|(&r, &exception)| if exception { 3 } else { r })
            .collect();
        let df = df! {
            "region_id" => region,
            "exception" => exceptions,
            "manager" => manager,
        }
        .unwrap();
        let table = extract(&df);
        let out = discover(&table, &info_for(&table), &FdConfig::default(), &[]);
        assert!(
            out.exact_fds.contains(&(vec![1, 0], 2)) || out.exact_fds.contains(&(vec![0, 1], 2))
        );
        let afd = out
            .findings
            .iter()
            .find(|f| {
                f.is(onceover_report::Category::Dependencies, Some("functional"))
                    && f.metrics()
                        .get("violations")
                        .and_then(serde_json::Value::as_u64)
                        .is_some_and(|n| n > 0)
                    && f.subject.target.as_deref() == Some("manager")
            })
            .expect("exact refinement must not suppress region_id ~> manager");
        assert_eq!(afd.subject.inputs, vec!["region_id"]);
        assert_eq!(afd.metrics()["violations"], json!(2));
        assert_eq!(afd.metrics()["n_used"], json!(n));
    }

    #[test]
    fn finds_composite_ucc() {
        let a: Vec<Option<i64>> = (0..100).map(|i| Some(i % 10)).collect();
        let b: Vec<Option<i64>> = (0..100).map(|i| Some(i / 10)).collect();
        let df = df! {
            "a" => a,
            "b" => b,
        }
        .unwrap();
        let table = extract(&df);
        let info = info_for(&table);
        let out = discover(&table, &info, &FdConfig::default(), &[]);
        assert!(out.composite_uccs.iter().any(|u| u.len() == 2));
        assert!(out.single_unique.is_empty());
    }
    #[test]
    fn chance_cell_matches_brute_force() {
        // The mode-recurrence expectation against an explicit
        // hypergeometric pmf sum over the full support.
        fn brute(a: u64, b: u64, n: u64) -> f64 {
            let (af, bf, nf) = (a as f64, b as f64, n as f64);
            let lo = (a + b).saturating_sub(n);
            let hi = a.min(b);
            // lf[x] = ln(x!) by prefix sums (computed once).
            let mut lf = vec![0.0f64; (n + 1) as usize];
            for i in 1..=n as usize {
                lf[i] = lf[i - 1] + (i as f64).ln();
            }
            let log_c = |x: u64| -> f64 { lf[x as usize] };
            let log_pmf = |k: u64| -> f64 {
                log_c(b) - log_c(k) - log_c(b - k) + log_c(n - b)
                    - log_c(a - k)
                    - log_c(n - b - a + k)
                    - (log_c(n) - log_c(a) - log_c(n - a))
            };
            let mut total = 0.0;
            for k in lo..=hi {
                if k == 0 {
                    continue;
                }
                let kf = k as f64;
                total += log_pmf(k).exp() * (kf / nf) * (kf * nf / (af * bf)).ln();
            }
            total
        }
        let mut cache = FxHashMap::default();
        for &(a, b, n) in &[
            (1u64, 1u64, 10u64),
            (3, 7, 50),
            (10, 10, 100),
            (104, 625, 5000),
            (500, 44_000, 48_842),
            (2000, 3000, 5000),
        ] {
            let got = chance_cell(a, b, n, &mut cache);
            let want = brute(a, b, n);
            assert!(
                (got - want).abs() < 1e-9 * want.abs().max(1.0),
                "a={a} b={b} n={n}: recurrence {got} vs brute force {want}"
            );
        }
    }

    #[test]
    fn rfi_ranks_true_determinant_above_noise_refinement() {
        // 48 zips x 104 rows; zip 5 is split 60/40 between two
        // states (about 0.84% violations of zip -> state). The
        // noise column (top bits of a multiplicative hash of the
        // row index) is unrelated; splitting zip 5 by it makes the
        // flipped rows the majority in some cells, which lowers
        // the violation count by chance, so violation rate alone
        // prefers the pair and RFI must not.
        let n = 48 * 104;
        let mut zip: Vec<Option<i64>> = Vec::new();
        let mut state: Vec<Option<i64>> = Vec::new();
        let mut noise: Vec<Option<i64>> = Vec::new();
        for i in 0..n {
            let z = (i / 104) as i64;
            zip.push(Some(z));
            let mut s = z % 8;
            if z == 5 && i % 5 < 2 {
                s = (s + 1) % 8;
            }
            state.push(Some(s));
            let h = (i as u32).wrapping_mul(2_654_435_761) >> 29;
            noise.push(Some((h % 8) as i64));
        }
        let df = df! {
            "zip" => zip,
            "state" => state,
            "noise" => noise,
        }
        .unwrap();
        let table = extract(&df);
        let rows: Vec<u32> = (0..n as u32).collect();
        let zip_i = table.names.iter().position(|x| x == "zip").unwrap();
        let state_i = table.names.iter().position(|x| x == "state").unwrap();
        let noise_i = table.names.iter().position(|x| x == "noise").unwrap();
        let single = fd_stats(&table, &rows, &[zip_i], state_i);
        let pair = fd_stats(&table, &rows, &[zip_i, noise_i], state_i);
        assert!(single.violations > 0 && single.violations <= 50);
        assert!(
            pair.violations < single.violations,
            "the chance refinement must show the lower violation count \
             ({} vs {}) for this test to test anything",
            pair.violations,
            single.violations
        );
        assert!(
            single.rfi > pair.rfi + 0.05,
            "RFI must separate them: single {} vs pair {}",
            single.rfi,
            pair.rfi
        );
        // And discovery reports the single-column statement.
        let out = discover(&table, &info_for(&table), &FdConfig::default(), &[]);
        let afd = out
            .findings
            .iter()
            .find(|f| f.subject.target.as_deref() == Some("state"))
            .expect("the planted AFD must be reported");
        assert_eq!(afd.subject.inputs, vec!["zip"]);
    }

    #[test]
    fn chance_term_over_margins_matches_the_cell_sum() {
        // The margin-grouped chance term must equal the sum over
        // every (group, target value) cell, on a table with repeated
        // group sizes and repeated target counts.
        let n = 3000usize;
        let mut state: u64 = 7;
        let mut next = |m: u64| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (state >> 33) % m
        };
        let det: Vec<i64> = (0..n).map(|_| next(400) as i64).collect();
        let target: Vec<i64> = det.iter().map(|&d| (d * 3 + next(5) as i64) % 97).collect();
        let df = df! { "det" => det.clone(), "target" => target.clone() }.unwrap();
        let table = extract(&df);
        let rows: Vec<u32> = (0..n as u32).collect();
        let stats = fd_stats(&table, &rows, &[0], 1);
        let mut group_size: FxHashMap<i64, u64> = FxHashMap::default();
        let mut target_count: FxHashMap<i64, u64> = FxHashMap::default();
        for (&d, &t) in det.iter().zip(&target) {
            *group_size.entry(d).or_insert(0) += 1;
            *target_count.entry(t).or_insert(0) += 1;
        }
        let mut cache = FxHashMap::default();
        let mut m0 = 0.0;
        for &a in group_size.values() {
            for &b in target_count.values() {
                m0 += chance_cell(a, b, n as u64, &mut cache);
            }
        }
        let hy: f64 = target_count
            .values()
            .map(|&b| {
                let p = b as f64 / n as f64;
                -p * p.ln()
            })
            .sum();
        let expected = m0 / hy;
        assert!(
            (stats.expected_fi_chance - expected).abs() < 1e-9,
            "{} vs {}",
            stats.expected_fi_chance,
            expected
        );
    }

    #[test]
    fn near_unique_exact_fd_has_rfi_near_zero() {
        // Exact FD on a determinant with 4,500 distinct values over
        // 5,000 rows: agreement is what chance predicts.
        let n = 5000;
        let det: Vec<Option<i64>> = (0..n).map(|i| Some((i % 4500) as i64)).collect();
        let target: Vec<Option<i64>> = (0..n)
            .map(|i| Some((((i % 4500) * 7) % 6) as i64))
            .collect();
        let df = df! {
            "det" => det,
            "target" => target,
        }
        .unwrap();
        let table = extract(&df);
        let rows: Vec<u32> = (0..n as u32).collect();
        let stats = fd_stats(&table, &rows, &[0], 1);
        assert_eq!(stats.violations, 0);
        assert!(stats.fi > 0.99, "exact FD: fi {}", stats.fi);
        assert!(
            stats.rfi < 0.15,
            "chance-level RFI expected, got {}",
            stats.rfi
        );
    }

    #[test]
    fn triple_key_triggers_at_standard_budget() {
        // (a, b, c) jointly identify rows; no single column or pair
        // does. The standard-tier step must run and disclose itself.
        let i: Vec<i64> = (0..1000).collect();
        let df = df! {
            "a" => i.iter().map(|v| v % 10).collect::<Vec<_>>(),
            "b" => i.iter().map(|v| (v / 10) % 10).collect::<Vec<_>>(),
            "c" => i.iter().map(|v| (v / 100) % 10).collect::<Vec<_>>(),
            "val" => i.iter().map(|v| (v % 7) as f64).collect::<Vec<_>>(),
        }
        .unwrap();
        let table = extract(&df);
        let out = discover(&table, &info_for(&table), &FdConfig::default(), &[]);
        assert!(out.triple_key_search, "the size-3 key step must have run");
        assert!(
            out.composite_uccs.iter().any(|u| u.len() == 3),
            "uccs: {:?}",
            out.composite_uccs
        );
    }

    #[test]
    fn single_column_key_does_not_trigger_triple_search() {
        let id: Vec<Option<i64>> = (0..500).map(Some).collect();
        let grp: Vec<Option<i64>> = (0..500).map(|i| Some(i % 7)).collect();
        let df = df! {
            "row_id" => id,
            "grp" => grp,
        }
        .unwrap();
        let table = extract(&df);
        let out = discover(&table, &info_for(&table), &FdConfig::default(), &[]);
        assert!(!out.triple_key_search);
        assert!(out.composite_uccs.is_empty());
    }

    #[test]
    fn triple_fd_triggers_at_standard_budget() {
        // d = (a + b + c) % 4: no pair determines d, the triple
        // does, and the triple is not a key.
        let i: Vec<i64> = (0..5000).collect();
        let a: Vec<i64> = i.iter().map(|v| v % 10).collect();
        let b: Vec<i64> = i.iter().map(|v| (v / 10) % 10).collect();
        let c: Vec<i64> = i.iter().map(|v| (v / 100) % 10).collect();
        let d: Vec<i64> = a
            .iter()
            .zip(&b)
            .zip(&c)
            .map(|((x, y), z)| (x + y + z) % 4)
            .collect();
        let df = df! {
            "a" => a,
            "b" => b,
            "c" => c,
            "d" => d,
        }
        .unwrap();
        let table = extract(&df);
        let out = discover(&table, &info_for(&table), &FdConfig::default(), &[]);
        assert!(
            out.exact_fds
                .iter()
                .any(|(lhs, rhs)| *rhs == 3 && lhs.len() == 3),
            "exact FDs: {:?}",
            out.exact_fds
        );
        assert!(
            out.coverage.contains("size-3 determinants screened for"),
            "coverage must disclose the step: {}",
            out.coverage
        );
    }
}
