//! Rows that disagree with the table's own structure.
//!
//! Three checks, none of which a column-at-a-time scan can see:
//!
//! - Near-duplicate rows: rows that match another row on every column but one.
//!   A record entered twice with a new id or timestamp is not an exact duplicate.
//! - Residual outliers: for a pair of columns on a tight line, the few rows far
//!   from it. Each value can be ordinary for its column and still impossible
//!   next to the other.
//! - Swapped values: columns whose usual ranges do not overlap, on rows where
//!   each holds a value from the other's range.
//!
//! Every reported count comes from a scan of all rows in scope.

use std::collections::BTreeMap;

use onceover_core::{TypedCol, TypedTable};
use onceover_report::{EvidenceBasis, Finding, Method, Pattern};
use rayon::prelude::*;
use serde_json::json;

use crate::dep::PairDep;

/// Near-duplicate scanning hashes every value once per column, so it is
/// skipped above this many cells.
const MAX_NEAR_DUPLICATE_CELLS: usize = 50_000_000;
const MIN_ROWS: usize = 100;
const MIN_OTHER_COLUMNS: usize = 3;
const MIN_NEAR_DUPLICATE_ROWS: usize = 5;
const MIN_NEAR_DUPLICATE_SHARE: f64 = 0.001;
/// With the column left out, this share of rows must still be distinct. Below
/// it the remaining columns are too coarse to tell records apart.
const MIN_DISTINCT_WITHOUT: f64 = 0.5;
const MAX_NEAR_DUPLICATE_STATEMENTS: usize = 3;
/// Chance must account for less than this share of the repeats:
/// the repeats are stated only when they exceed this multiple of
/// the coincidences expected if the compared columns were
/// independent (see `chance_pairs`).
const MIN_OVER_CHANCE: f64 = 4.0;
/// The chance baseline is stated in the claim once it reaches this
/// many expected coincident pairs: below it the baseline is a
/// fraction of one pair and the raw count already says everything.
const CHANCE_CLAIM_MIN: f64 = 1.0;
/// Once the coincident pairs expected by chance reach this share
/// of the table, the near-duplicate score is capped at
/// `CHANCE_CAPPED_SCORE` however far the observed count sits above
/// chance: a table where chance alone repeats one row in a hundred
/// is a low-resolution table before it is a duplicated one.
const CHANCE_SHARE_FLOOR: f64 = 0.01;
const CHANCE_CAPPED_SCORE: f64 = 0.70;
/// A compared column enters the chance model only when it raises
/// the distinct count of the columns already in it by more than this
/// share; otherwise it is determined by them and adds no resolution.
const REDUNDANT_SHARE: f64 = 0.01;
/// At most this many compared columns are tested, coarsest first;
/// columns past the limit are left out of the chance model, which
/// can only raise the chance estimate.
const MAX_RESOLUTION_TESTS: usize = 64;

const MIN_PAIR_R: f64 = 0.9;
const MAX_LINE_PAIRS: usize = 256;
const MIN_RESIDUAL_Z: f64 = 8.0;
const MAX_OUTLIER_SHARE: f64 = 0.005;
const MIN_OUTLIER_FLOOR: usize = 5;
/// The largest ordinary residual must stay below this share of the smallest
/// flagged one, so the outliers stand apart from a fat-tailed bulk.
const MAX_ORDINARY_OVER_FLAGGED: f64 = 0.6;
const MAX_LISTED_ROWS: usize = 20;

const SWAP_SAMPLE_ROWS: usize = 20_000;
const MAX_SWAP_PAIRS: usize = 5_000;
const MIN_SWAPPED_ROWS: usize = 2;
const MAX_SWAPPED_SHARE: f64 = 0.05;
/// A column's usual range is its middle 90%, widened by this share of itself
/// on each side, so that an ordinary value swapped across still falls inside.
const RANGE_MARGIN: f64 = 0.5;
/// Share of the rows where either value moved in which both did.
const MIN_SWAP_COINCIDENCE: f64 = 0.8;

fn value_hash(col: &TypedCol, r: usize, salt: u64) -> u64 {
    const NULL: u64 = 0x9E37_79B9_7F4A_7C15;
    let raw = match col {
        TypedCol::I64 { vals } => vals.at(r).map(|v| v as u64),
        TypedCol::U64 { vals } => vals.at(r),
        TypedCol::F64 { vals } => vals.at(r).map(f64::to_bits),
        TypedCol::Bool { vals } => vals[r].map(u64::from),
        TypedCol::Date { vals } => vals[r].map(|v| v as u64),
        TypedCol::Datetime { vals, .. } => vals[r].map(|v| v as u64),
        _ => col.str_at(r).map(|s| {
            let mut h: u64 = 0xcbf2_9ce4_8422_2325;
            for b in s.as_bytes() {
                h ^= *b as u64;
                h = h.wrapping_mul(0x0100_0000_01b3);
            }
            h
        }),
    };
    // A strong mix, so that summing values across columns is order-aware.
    let mut x = raw.unwrap_or(NULL) ^ salt;
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

fn distinct_count_buf(buf: &mut [u64]) -> usize {
    if buf.is_empty() {
        return 0;
    }
    buf.sort_unstable();
    let mut d = 1usize;
    for i in 1..buf.len() {
        if buf[i] != buf[i - 1] {
            d += 1;
        }
    }
    d
}

fn distinct_count(mut keys: Vec<u64>) -> usize {
    distinct_count_buf(&mut keys)
}

fn salt_of(c: usize) -> u64 {
    (c as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15)
}

/// Probability that two rows drawn at random agree on one column:
/// the sum of squared value shares, nulls counted as one value.
fn collision_probability(table: &TypedTable, c: usize) -> f64 {
    let salt = salt_of(c);
    let mut keys: Vec<u64> = (0..table.n)
        .map(|r| value_hash(&table.cols[c], r, salt))
        .collect();
    keys.sort_unstable();
    let n = table.n as f64;
    let mut p = 0.0;
    let mut start = 0;
    for i in 1..=keys.len() {
        if i == keys.len() || keys[i] != keys[start] {
            let share = (i - start) as f64 / n;
            p += share * share;
            start = i;
        }
    }
    p
}

/// Coincident row pairs expected on the compared columns (every
/// column but `left_out`) if those columns were independent:
/// C(n, 2) times the product of their collision probabilities.
///
/// Independence understates chance when the compared columns
/// depend on each other — a price fixed by store and product
/// repeats exactly when store and product do — so the product runs
/// only over columns that add resolution. Columns enter coarsest
/// first; a column is kept when it splits the value combinations
/// of the columns already kept (it raises their distinct count by
/// more than `REDUNDANT_SHARE`), and skipped otherwise, because it
/// is then determined by the coarser columns.
fn chance_pairs(table: &TypedTable, left_out: usize, probs: &[(usize, f64)]) -> f64 {
    let mut order: Vec<(usize, f64)> = probs
        .iter()
        .copied()
        .filter(|(c, _)| *c != left_out)
        .collect();
    order.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    let mut keys = vec![0u64; table.n];
    let mut with = vec![0u64; table.n];
    let mut sort_buf = vec![0u64; table.n];
    let mut distinct = 1usize;
    let n = table.n as f64;
    let mut chance = n * (n - 1.0) / 2.0;
    for &(c, p) in order.iter().take(MAX_RESOLUTION_TESTS) {
        // Once distinct * (1 + REDUNDANT_SHARE) + 1 >= n, no subsequent
        // column can raise distinct_with above that threshold (since
        // distinct_with <= n always).
        let threshold = distinct as f64 * (1.0 + REDUNDANT_SHARE) + 1.0;
        if threshold >= n {
            break;
        }
        let salt = salt_of(c);
        let col = &table.cols[c];
        for r in 0..table.n {
            with[r] = keys[r].wrapping_add(value_hash(col, r, salt));
        }
        sort_buf.copy_from_slice(&with);
        let distinct_with = distinct_count_buf(&mut sort_buf);
        if distinct_with as f64 > threshold {
            std::mem::swap(&mut keys, &mut with);
            distinct = distinct_with;
            chance *= p;
        }
    }
    chance
}

/// The over-chance ratio of a near-duplicate count: the observed
/// rows against the coincident pairs expected by chance, with the
/// baseline floored at one pair so a near-zero baseline cannot
/// produce an unbounded ratio.
fn over_chance(extra: usize, chance: f64) -> f64 {
    extra as f64 / chance.max(1.0)
}

/// The score of a near-duplicate statement. The share term (how
/// much of the table repeats) is multiplied by a saturating
/// function of the log over-chance ratio, so two tables with the
/// same raw repeat count score differently when chance explains
/// very different amounts of it, and the score is capped once the
/// expected-by-chance share of the table passes the floor above.
fn near_duplicate_score(extra: usize, n: usize, chance: f64) -> f64 {
    let share_term = (extra as f64 / n as f64 / 0.1).min(1.0);
    let ratio = over_chance(extra, chance);
    let chance_factor = if ratio <= 1.0 {
        0.0
    } else {
        (ratio.ln() / 6.0).min(1.0)
    };
    let mut score = 0.68 + 0.2 * share_term * chance_factor;
    if chance / n as f64 > CHANCE_SHARE_FLOOR {
        score = score.min(CHANCE_CAPPED_SCORE);
    }
    score
}

/// The chance baseline as it is stated in a claim: whole pairs at
/// three figures or more, one decimal below that.
fn fmt_chance(chance: f64) -> String {
    if chance >= 100.0 {
        format!("{chance:.0}")
    } else if chance >= 10.0 {
        format!("{chance:.1}")
    } else {
        format!("{chance:.2}")
    }
}

/// The near-duplicate claim. When the chance baseline is
/// non-trivial it is stated in the claim with the over-chance
/// ratio, so the count reads against what the compared columns'
/// own value distributions already explain.
fn near_duplicate_claim(extra: usize, n: usize, name: &str, chance: f64) -> String {
    let base = format!(
        "{extra} rows repeat another row on every column except {name} ({:.2}% of {n} rows)",
        100.0 * extra as f64 / n as f64,
    );
    if chance >= CHANCE_CLAIM_MIN {
        format!(
            "{base}; {} expected by chance ({:.1}x the chance baseline)",
            fmt_chance(chance),
            over_chance(extra, chance)
        )
    } else {
        base
    }
}

fn hashable(col: &TypedCol) -> bool {
    !matches!(col, TypedCol::Null { .. } | TypedCol::Other { .. })
}

fn near_duplicates(table: &TypedTable, findings: &mut Vec<Finding>) -> Option<String> {
    let columns: Vec<usize> = (0..table.cols.len())
        .filter(|&c| hashable(&table.cols[c]))
        .collect();
    if table.n < MIN_ROWS || columns.len() <= MIN_OTHER_COLUMNS {
        return None;
    }
    if table.n.saturating_mul(columns.len()) > MAX_NEAR_DUPLICATE_CELLS {
        return Some(format!(
            "near-duplicate rows not checked above {MAX_NEAR_DUPLICATE_CELLS} cells"
        ));
    }
    let mut totals = vec![0u64; table.n];
    for &c in &columns {
        let salt = salt_of(c);
        for (r, total) in totals.iter_mut().enumerate() {
            *total = total.wrapping_add(value_hash(&table.cols[c], r, salt));
        }
    }
    let exact_repeats = table.n - distinct_count(totals.clone());
    let bar = MIN_NEAR_DUPLICATE_ROWS.max((MIN_NEAR_DUPLICATE_SHARE * table.n as f64) as usize);
    let hits: Vec<(usize, usize)> = columns
        .par_iter()
        .filter_map(|&c| {
            let salt = salt_of(c);
            let keys: Vec<u64> = totals
                .iter()
                .enumerate()
                .map(|(r, t)| t.wrapping_sub(value_hash(&table.cols[c], r, salt)))
                .collect();
            let distinct = distinct_count(keys);
            if (distinct as f64) < MIN_DISTINCT_WITHOUT * table.n as f64 {
                return None;
            }
            let extra = (table.n - distinct).saturating_sub(exact_repeats);
            (extra >= bar).then_some((c, extra))
        })
        .collect();
    // Repeats that chance coincidence on the compared columns would
    // produce are not evidence of a record entered twice: five
    // independent six-level answers already coincide on about one
    // pair in 7,800.
    let probs: Vec<(usize, f64)> = if hits.is_empty() {
        Vec::new()
    } else {
        columns
            .par_iter()
            .map(|&c| (c, collision_probability(table, c)))
            .collect()
    };
    let mut hits: Vec<(usize, usize, f64)> = hits
        .par_iter()
        .filter_map(|&(c, extra)| {
            let chance = chance_pairs(table, c, &probs);
            (extra as f64 > MIN_OVER_CHANCE * chance).then_some((c, extra, chance))
        })
        .collect();
    hits.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    for (c, extra, chance) in hits.into_iter().take(MAX_NEAR_DUPLICATE_STATEMENTS) {
        let name = &table.names[c];
        findings.push(Finding::new(
            Pattern::NearDuplicateRows,
            BTreeMap::from([("columns".to_string(), json!([name]))]),
            near_duplicate_claim(extra, table.n, name, chance),
            EvidenceBasis::Measured,
            near_duplicate_score(extra, table.n, chance),
            BTreeMap::from([
                ("n".to_string(), json!(table.n)),
                ("varying_column".to_string(), json!(name)),
                ("near_duplicates".to_string(), json!(extra)),
                ("exact_repeats".to_string(), json!(exact_repeats)),
                ("expected_by_chance".to_string(), json!(chance)),
                ("over_chance".to_string(), json!(over_chance(extra, chance))),
            ]),
            Some(format!(
                "check whether these are one record entered twice with a different {name}"
            )),
            Method::new(
                "row_consistency",
                "leave_one_column_out_hash",
                "row hashes with each column left out in turn (onceover v0.1)",
            ),
        ));
    }
    None
}

/// Similarity two differing strings need to count as one value
/// misspelt: one minus the edit distance over the longer length.
const FUZZY_SIMILARITY: f64 = 0.75;
/// And at most this many edits: a typo or two, not a different word
/// that shares a long common part (two people's emails that both
/// spell out a common surname).
const FUZZY_MAX_EDITS: usize = 2;
/// Fields a pair must not agree on exactly. One is the
/// leave-one-column-out pass's case.
const FUZZY_MIN_UNEQUAL: usize = 2;
/// Fields a pair may disagree on outright (a value that has since
/// moved, a swapped date); the rest agree or differ only slightly.
const FUZZY_MAX_DIFFERENT: usize = 1;
/// Blocks larger than this do not generate candidate pairs: their
/// rows share a value that does not identify a record.
const FUZZY_MAX_BLOCK: usize = 50;
/// Candidate pairs compared at most.
const FUZZY_MAX_CANDIDATES: usize = 2_000_000;
/// Random row pairs drawn to estimate how often each field agrees by
/// chance.
const FUZZY_CHANCE_SAMPLE: usize = 20_000;
/// Characters compared per string.
const FUZZY_MAX_CHARS: usize = 64;
/// Characters in the prefix and suffix block keys of a text field.
const FUZZY_AFFIX: usize = 4;
/// How often a field agrees in a true duplicate pair, by level, for
/// a text field (equal, slightly different, different) and for any
/// other field (equal, different). Only the ratio to the chance
/// rates matters, and the threshold below is set well above it.
const M_TEXT: [f64; 3] = [0.9, 0.07, 0.03];
const M_OTHER: [f64; 2] = [0.95, 0.05];
/// A pair is a match when its likelihood ratio is at least this many
/// times the number of rows (prior odds of about one in n).
const FUZZY_PRIOR_MULTIPLE: f64 = 10.0;

/// Whether two strings are one value misspelt: at most
/// `FUZZY_MAX_EDITS` edits and a similarity of at least
/// `FUZZY_SIMILARITY`.
fn misspelt(a: &[char], b: &[char]) -> bool {
    let (la, lb) = (a.len(), b.len());
    if la.abs_diff(lb) > FUZZY_MAX_EDITS {
        return false;
    }
    let longer = la.max(lb).max(1);
    match bounded_edits(a, b, FUZZY_MAX_EDITS) {
        Some(edits) => 1.0 - edits as f64 / longer as f64 >= FUZZY_SIMILARITY,
        None => false,
    }
}

/// The Levenshtein distance between `a` and `b` when it is at most
/// `max`, computed in a band of width 2 max + 1 around the diagonal
/// and abandoned once every cell of a row exceeds `max`.
fn bounded_edits(a: &[char], b: &[char], max: usize) -> Option<usize> {
    let (n, m) = (a.len(), b.len());
    if n.abs_diff(m) > max {
        return None;
    }
    let big = max + 1;
    let mut prev: Vec<usize> = (0..=m).map(|j| j.min(big)).collect();
    let mut cur = vec![big; m + 1];
    for i in 1..=n {
        let lo = i.saturating_sub(max).max(1);
        let hi = (i + max).min(m);
        cur.iter_mut().for_each(|c| *c = big);
        cur[0] = i.min(big);
        let mut row_min = cur[0];
        for j in lo..=hi {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let v = (prev[j] + 1)
                .min(cur[j - 1] + 1)
                .min(prev[j - 1] + cost)
                .min(big);
            cur[j] = v;
            row_min = row_min.min(v);
        }
        if row_min > max {
            return None;
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    (prev[m] <= max).then_some(prev[m])
}

/// A field's value in a row, compared exactly: text lowercased and
/// trimmed, anything else by its stored value.
#[derive(Clone, PartialEq, Eq, Hash)]
enum FieldValue {
    Text(String),
    Bits(u64),
    Wide(i128),
}

fn field_value(col: &TypedCol, r: usize) -> Option<FieldValue> {
    match col {
        TypedCol::I64 { vals } => vals.at(r).map(|v| FieldValue::Bits(v as u64)),
        TypedCol::U64 { vals } => vals.at(r).map(FieldValue::Bits),
        TypedCol::F64 { vals } => vals.at(r).map(|v| FieldValue::Bits(v.to_bits())),
        TypedCol::Decimal { vals, .. } => vals[r].map(FieldValue::Wide),
        TypedCol::Bool { vals } => vals[r].map(|v| FieldValue::Bits(u64::from(v))),
        TypedCol::Date { vals } => vals[r].map(|v| FieldValue::Bits(v as u64)),
        TypedCol::Datetime { vals, .. } => vals[r].map(|v| FieldValue::Bits(v as u64)),
        _ => col
            .str_at(r)
            .map(|s| FieldValue::Text(s.trim().to_lowercase())),
    }
}

/// How two rows compare on one field.
#[derive(Clone, Copy, PartialEq)]
enum Level {
    Equal,
    Similar,
    Different,
    Missing,
}

struct Field {
    col: usize,
    text: bool,
    /// Each row's value as a code into this field's distinct values;
    /// equal codes are equal values.
    codes: Vec<Option<u32>>,
    /// The distinct text values by code (lowercased, trimmed, at most
    /// `FUZZY_MAX_CHARS` characters); empty for other fields.
    texts: Vec<Vec<char>>,
    /// Log likelihood ratio by level: equal, similar, different.
    weight: [f64; 3],
    /// Chance rates by level: equal, similar, different, missing.
    chance: [f64; 4],
}

impl Field {
    fn level(&self, i: usize, j: usize) -> Level {
        match (self.codes[i], self.codes[j]) {
            (Some(a), Some(b)) if a == b => Level::Equal,
            (Some(a), Some(b))
                if self.text && misspelt(&self.texts[a as usize], &self.texts[b as usize]) =>
            {
                Level::Similar
            }
            (Some(_), Some(_)) => Level::Different,
            _ => Level::Missing,
        }
    }

    fn weight_of(&self, level: Level) -> f64 {
        match level {
            Level::Equal => self.weight[0],
            Level::Similar => self.weight[1],
            Level::Different => self.weight[2],
            Level::Missing => 0.0,
        }
    }
}

fn find_root(parent: &mut [usize], mut x: usize) -> usize {
    while parent[x] != x {
        parent[x] = parent[parent[x]];
        x = parent[x];
    }
    x
}

/// The expected share of random row pairs that would pass the match
/// rule if every field agreed by chance independently of the others:
/// the distribution of the score, the count of fields that differ
/// outright, and the count not equal, built field by field.
fn independent_pass_share(fields: &[Field], threshold: f64) -> f64 {
    // (score bucket, different, unequal capped at 2) -> probability
    const STEP: f64 = 0.05;
    let mut states: std::collections::HashMap<(i64, usize, usize), f64> =
        std::collections::HashMap::from([((0, 0, 0), 1.0)]);
    for f in fields {
        let mut next: std::collections::HashMap<(i64, usize, usize), f64> =
            std::collections::HashMap::new();
        for (&(score, diff, unequal), &p) in &states {
            for (k, level) in [
                Level::Equal,
                Level::Similar,
                Level::Different,
                Level::Missing,
            ]
            .into_iter()
            .enumerate()
            {
                let q = f.chance[k];
                if q <= 0.0 {
                    continue;
                }
                let d = diff + usize::from(level == Level::Different);
                if d > FUZZY_MAX_DIFFERENT {
                    continue;
                }
                let u = (unequal + usize::from(matches!(level, Level::Similar | Level::Different)))
                    .min(FUZZY_MIN_UNEQUAL);
                let s = score + (f.weight_of(level) / STEP).round() as i64;
                *next.entry((s, d, u)).or_default() += p * q;
            }
        }
        states = next;
    }
    states
        .iter()
        .filter(|((s, _, u), _)| *u >= FUZZY_MIN_UNEQUAL && *s as f64 * STEP >= threshold)
        .map(|(_, p)| p)
        .sum()
}

/// Rows that repeat another row's record with small differences in
/// several fields at once (issue #515): a customer entered twice with
/// a typo in the name and another in the email, and perhaps a spend
/// figure that has since moved. The leave-one-column-out pass sees
/// only rows that differ in one column.
///
/// Every column takes part except a non-text column unique on every
/// row (a surrogate id); a unique text column (an email address) is
/// an identifier this pass compares. Candidate pairs come from
/// blocks on single fields: each field's exact value, and the first
/// and last four characters of each text field, so a pair is a
/// candidate when any one of these agrees, and a block of more than
/// `FUZZY_MAX_BLOCK` rows is skipped. Each candidate pair is scored
/// field by field as in record linkage: a text field is equal,
/// similar (at most two edits, and one minus the edit distance over
/// the longer length at least `FUZZY_SIMILARITY`) or different, any other field equal or
/// different, and each level adds the log of how much more often it
/// occurs in a duplicate pair than in a random pair, the random rate
/// estimated on random row pairs. A pair is stated when its score is
/// at least ln(10 n), at most one field differs outright and at
/// least two are not equal. Values are compared, not hashes. Pairs
/// are joined into clusters, and the rows beyond one per cluster are
/// the duplicates. The chance baseline is the number of random pairs
/// expected to pass if the fields agreed independently of one
/// another, and the claim says that it rests on that assumption.
fn fuzzy_duplicates(table: &TypedTable, findings: &mut Vec<Finding>) -> Option<String> {
    let n = table.n;
    if n < MIN_ROWS {
        return None;
    }
    let is_text = |c: &TypedCol| matches!(c, TypedCol::Str { .. } | TypedCol::StrOwned { .. });
    let mut fields: Vec<Field> = Vec::new();
    for (c, col) in table.cols.iter().enumerate() {
        if !hashable(col) {
            continue;
        }
        let text = is_text(col);
        let mut index: std::collections::HashMap<FieldValue, u32> =
            std::collections::HashMap::new();
        let mut texts: Vec<Vec<char>> = Vec::new();
        // A text value is trimmed and lowercased once per distinct raw
        // string.
        let mut raw: std::collections::HashMap<&str, u32> = std::collections::HashMap::new();
        let codes: Vec<Option<u32>> = (0..n)
            .map(|r| {
                let raw_str = if text { col.str_at(r) } else { None };
                if let Some(&code) = raw_str.and_then(|s| raw.get(s)) {
                    return Some(code);
                }
                let v = field_value(col, r)?;
                if let Some(&code) = index.get(&v) {
                    if let Some(s) = raw_str {
                        raw.insert(s, code);
                    }
                    return Some(code);
                }
                let code = index.len() as u32;
                if let FieldValue::Text(t) = &v {
                    texts.push(t.chars().take(FUZZY_MAX_CHARS).collect());
                }
                index.insert(v, code);
                if let Some(s) = raw_str {
                    raw.insert(s, code);
                }
                Some(code)
            })
            .collect();
        if !text && col.null_count() == 0 && index.len() == n {
            continue;
        }
        fields.push(Field {
            col: c,
            text,
            codes,
            texts,
            weight: [0.0; 3],
            chance: [0.0; 4],
        });
    }
    if fields.len() <= MIN_OTHER_COLUMNS || !fields.iter().any(|f| f.text) {
        return None;
    }
    // Chance rates per field on random row pairs.
    let mut state: u64 = 0x2545_F491_4F6C_DD1D;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % n as u64) as usize
    };
    let mut counts = vec![[0usize; 4]; fields.len()];
    let mut drawn = 0usize;
    for _ in 0..FUZZY_CHANCE_SAMPLE {
        let (i, j) = (next(), next());
        if i == j {
            continue;
        }
        drawn += 1;
        for (k, f) in fields.iter().enumerate() {
            let slot = match f.level(i, j) {
                Level::Equal => 0,
                Level::Similar => 1,
                Level::Different => 2,
                Level::Missing => 3,
            };
            counts[k][slot] += 1;
        }
    }
    let denom = drawn as f64 + 1.0;
    for (f, c) in fields.iter_mut().zip(&counts) {
        let eq = (c[0] as f64 + 0.5) / denom;
        let sim = if f.text {
            (c[1] as f64 + 0.5) / denom
        } else {
            0.0
        };
        let miss = c[3] as f64 / denom;
        let diff = (1.0 - eq - sim - miss).max(0.5 / denom);
        f.chance = [eq, sim, diff, miss];
        f.weight = if f.text {
            [
                (M_TEXT[0] / eq).ln(),
                (M_TEXT[1] / sim).ln(),
                (M_TEXT[2] / diff).ln(),
            ]
        } else {
            [(M_OTHER[0] / eq).ln(), 0.0, (M_OTHER[1] / diff).ln()]
        };
    }
    let threshold = (FUZZY_PRIOR_MULTIPLE * n as f64).ln();
    // Candidate pairs from blocks on single fields.
    // Blocks on single fields: for each field, the rows sharing a
    // value code, and for text the rows sharing a prefix or a suffix.
    let mut groups: Vec<Vec<u32>> = Vec::new();
    for f in &fields {
        let mut affix: std::collections::HashMap<&[char], u32> = std::collections::HashMap::new();
        let mut affixes: Vec<Option<(u32, u32)>> = Vec::with_capacity(f.texts.len());
        for t in &f.texts {
            if t.len() >= 2 * FUZZY_AFFIX {
                let next = affix.len() as u32;
                let head = *affix.entry(&t[..FUZZY_AFFIX]).or_insert(next);
                let next = affix.len() as u32;
                let tail = *affix.entry(&t[t.len() - FUZZY_AFFIX..]).or_insert(next);
                affixes.push(Some((head, tail)));
            } else {
                affixes.push(None);
            }
        }
        let distinct = f
            .codes
            .iter()
            .flatten()
            .max()
            .map_or(0, |m| *m as usize + 1);
        let mut by_value: Vec<Vec<u32>> = vec![Vec::new(); distinct];
        let mut by_affix: Vec<Vec<u32>> = vec![Vec::new(); 2 * affix.len()];
        for (r, code) in f.codes.iter().enumerate() {
            let Some(code) = *code else { continue };
            by_value[code as usize].push(r as u32);
            if let Some(Some((head, tail))) = affixes.get(code as usize) {
                by_affix[2 * *head as usize].push(r as u32);
                by_affix[2 * *tail as usize + 1].push(r as u32);
            }
        }
        groups.extend(
            by_value
                .into_iter()
                .chain(by_affix)
                .filter(|rows| (2..=FUZZY_MAX_BLOCK).contains(&rows.len())),
        );
    }
    let mut candidates: Vec<u64> = Vec::new();
    let mut truncated = false;
    'blocks: for rows in &groups {
        for (a, &i) in rows.iter().enumerate() {
            for &j in &rows[a + 1..] {
                if candidates.len() >= 4 * FUZZY_MAX_CANDIDATES {
                    truncated = true;
                    break 'blocks;
                }
                let (lo, hi) = (i.min(j) as u64, i.max(j) as u64);
                candidates.push((lo << 32) | hi);
            }
        }
    }
    candidates.par_sort_unstable();
    candidates.dedup();
    if candidates.len() > FUZZY_MAX_CANDIDATES {
        candidates.truncate(FUZZY_MAX_CANDIDATES);
        truncated = true;
    }
    let ordered = candidates;
    let mut parent: Vec<usize> = (0..n).collect();
    let mut pairs = 0usize;
    let mut similar_by: BTreeMap<usize, usize> = BTreeMap::new();
    let mut different_by: BTreeMap<usize, usize> = BTreeMap::new();
    let mut example: Option<(usize, usize, usize)> = None;
    // Fields in order of how much an outright difference costs, so a
    // pair that cannot match is dropped after the fewest comparisons;
    // `rest_max[k]` is the most the fields from k on can still add.
    let mut order: Vec<usize> = (0..fields.len()).collect();
    order.sort_by(|&a, &b| {
        fields[a].weight[2]
            .total_cmp(&fields[b].weight[2])
            .then(a.cmp(&b))
    });
    let mut rest_max = vec![0.0f64; order.len() + 1];
    for (pos, &k) in order.iter().enumerate().rev() {
        let best = fields[k].weight[0].max(fields[k].weight[1]).max(0.0);
        rest_max[pos] = rest_max[pos + 1] + best;
    }
    // Each candidate pair scored on its own (in parallel); the pairs
    // that pass are joined in their sorted order below, so the result
    // does not depend on the thread schedule.
    let passing: Vec<(usize, usize, Vec<usize>, Vec<usize>)> = ordered
        .par_iter()
        .filter_map(|key| {
            let (i, j) = ((key >> 32) as usize, (key & 0xFFFF_FFFF) as usize);
            let mut score = 0.0;
            let (mut diff, mut unequal) = (0usize, 0usize);
            let mut similar: Vec<usize> = Vec::new();
            let mut different: Vec<usize> = Vec::new();
            for (pos, &k) in order.iter().enumerate() {
                let f = &fields[k];
                let level = f.level(i, j);
                score += f.weight_of(level);
                match level {
                    Level::Similar => {
                        unequal += 1;
                        similar.push(k);
                    }
                    Level::Different => {
                        unequal += 1;
                        diff += 1;
                        different.push(k);
                    }
                    _ => {}
                }
                if diff > FUZZY_MAX_DIFFERENT || score + rest_max[pos + 1] < threshold {
                    return None;
                }
            }
            if unequal < FUZZY_MIN_UNEQUAL || score < threshold {
                return None;
            }
            similar.sort_unstable();
            different.sort_unstable();
            Some((i, j, similar, different))
        })
        .collect();
    for (i, j, similar, different) in passing {
        pairs += 1;
        for &k in &similar {
            *similar_by.entry(fields[k].col).or_default() += 1;
        }
        for &k in &different {
            *different_by.entry(fields[k].col).or_default() += 1;
        }
        if example.is_none() {
            if let Some(&k) = similar.first() {
                example = Some((i, j, fields[k].col));
            }
        }
        let (ri, rj) = (find_root(&mut parent, i), find_root(&mut parent, j));
        if ri != rj {
            parent[ri.max(rj)] = ri.min(rj);
        }
    }
    let coverage = format!(
        "records repeated with small differences: {} candidate pairs from single-field blocks{} compared over {} fields",
        ordered.len(),
        if truncated {
            format!(" (stopped at {FUZZY_MAX_CANDIDATES})")
        } else {
            String::new()
        },
        fields.len()
    );
    if pairs == 0 {
        return Some(coverage);
    }
    let mut sizes: std::collections::HashMap<usize, usize> = std::collections::HashMap::new();
    for r in 0..n {
        *sizes.entry(find_root(&mut parent, r)).or_default() += 1;
    }
    let clusters = sizes.values().filter(|&&s| s >= 2).count();
    let extra: usize = sizes.values().filter(|&&s| s >= 2).map(|s| s - 1).sum();
    let bar = MIN_NEAR_DUPLICATE_ROWS.max((MIN_NEAR_DUPLICATE_SHARE * n as f64) as usize);
    let all_pairs = n as f64 * (n as f64 - 1.0) / 2.0;
    let chance = all_pairs * independent_pass_share(&fields, threshold);
    if extra < bar || (pairs as f64) <= MIN_OVER_CHANCE * chance {
        return Some(coverage);
    }
    // The fields named in the claim: those that differ slightly in at
    // least a tenth of the pairs, most often first.
    let mut varying: Vec<(usize, usize)> = similar_by
        .iter()
        .filter(|(_, &k)| 10 * k >= pairs)
        .map(|(&c, &k)| (c, k))
        .collect();
    varying.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    let varying_names: Vec<&str> = varying
        .iter()
        .map(|(c, _)| table.names[*c].as_str())
        .collect();
    let example_clause = example
        .and_then(|(i, j, c)| {
            Some(format!(
                ", such as {} '{}' and '{}'",
                table.names[c],
                table.cols[c].str_at(i)?,
                table.cols[c].str_at(j)?
            ))
        })
        .unwrap_or_default();
    let moved: usize = different_by.values().sum();
    let moved_clause = if moved > 0 {
        format!("; in {moved} of the pairs one other field differs outright")
    } else {
        String::new()
    };
    let claim = format!(
        "{extra} rows ({:.1}% of {n}) look like another row's record entered again with small differences: in {pairs} pairs of rows the fields agree or differ only slightly, most often in {}{example_clause}{moved_clause}. About {} such pairs would be expected by chance if the fields agreed independently of one another",
        100.0 * extra as f64 / n as f64,
        if varying_names.is_empty() {
            "text fields".to_string()
        } else {
            varying_names.join(" and ")
        },
        fmt_chance(chance),
    );
    let compared: Vec<&str> = fields.iter().map(|f| table.names[f.col].as_str()).collect();
    let named = |m: &BTreeMap<usize, usize>| -> BTreeMap<String, usize> {
        m.iter()
            .map(|(c, k)| (table.names[*c].clone(), *k))
            .collect()
    };
    findings.push(Finding::new(
        Pattern::NearDuplicateRows,
        BTreeMap::from([("columns".to_string(), json!(varying_names))]),
        claim,
        EvidenceBasis::Measured,
        near_duplicate_score(extra, n, chance),
        BTreeMap::from([
            ("n".to_string(), json!(n)),
            ("near_duplicates".to_string(), json!(extra)),
            ("pairs".to_string(), json!(pairs)),
            ("clusters".to_string(), json!(clusters)),
            ("compared_columns".to_string(), json!(compared)),
            ("varying_columns".to_string(), json!(varying_names)),
            ("similar_pairs_by_column".to_string(), json!(named(&similar_by))),
            ("different_pairs_by_column".to_string(), json!(named(&different_by))),
            ("similarity".to_string(), json!(FUZZY_SIMILARITY)),
            ("score_threshold".to_string(), json!(threshold)),
            ("candidate_pairs".to_string(), json!(ordered.len())),
            ("candidates_truncated".to_string(), json!(truncated)),
            ("expected_by_chance".to_string(), json!(chance)),
            (
                "chance_assumption".to_string(),
                json!("fields agree by chance independently of one another"),
            ),
            ("over_chance".to_string(), json!(over_chance(pairs, chance))),
        ]),
        Some(
            "check whether these are one entity recorded twice; counts and means per row then overstate those entities. The chance baseline assumes fields agree independently; fields that move together (a postcode and a surname) make chance agreement more common than it says"
                .into(),
        ),
        Method::new(
            "row_consistency",
            "record_linkage_score",
            "candidate pairs from single-field blocks (exact values, and four-character prefixes and suffixes of text); each field scored equal, similar (at most two edits and an edit similarity of at least 0.75) or different, weighted by the log ratio of its rate in duplicate pairs to its rate in random pairs; a pair is stated at a score of at least ln(10 n) with at most one field different and at least two not equal; chance baseline under independent fields (onceover v0.1)",
        ),
    ));
    Some(coverage)
}

fn fit_line(pairs: &[(f64, f64)]) -> Option<(f64, f64)> {
    let n = pairs.len() as f64;
    let (mx, my) = pairs
        .iter()
        .fold((0.0, 0.0), |(a, b), (x, y)| (a + x / n, b + y / n));
    let (mut sxx, mut sxy) = (0.0, 0.0);
    for (x, y) in pairs {
        sxx += (x - mx) * (x - mx);
        sxy += (x - mx) * (y - my);
    }
    (sxx > 0.0).then_some((sxy / sxx, my - sxy / sxx * mx))
}

/// Slope, intercept, largest ordinary residual, complete rows, and the
/// outlying rows with their robust z.
type LineOutliers = (f64, f64, f64, usize, Vec<(usize, f64)>);

/// Outlying rows for one tight pair.
fn residual_outliers(table: &TypedTable, a: usize, b: usize) -> Option<LineOutliers> {
    let rows: Vec<(usize, f64, f64)> = (0..table.n)
        .filter_map(|r| {
            let (x, y) = (table.cols[a].numeric_at(r)?, table.cols[b].numeric_at(r)?);
            (x.is_finite() && y.is_finite()).then_some((r, x, y))
        })
        .collect();
    if rows.len() < MIN_ROWS {
        return None;
    }
    // Fit, drop what is far from the first line, and fit again, so the
    // outliers being looked for don't pull the line towards themselves.
    let all: Vec<(f64, f64)> = rows.iter().map(|&(_, x, y)| (x, y)).collect();
    let (s0, i0) = fit_line(&all)?;
    let mut abs0: Vec<f64> = all.iter().map(|(x, y)| (y - s0 * x - i0).abs()).collect();
    abs0.sort_by(f64::total_cmp);
    let trim = 3.0 * 1.4826 * crate::dep::quantile_nearest_rank(&abs0, 0.5);
    let kept: Vec<(f64, f64)> = all
        .iter()
        .copied()
        .filter(|(x, y)| (y - s0 * x - i0).abs() <= trim)
        .collect();
    let (slope, intercept) = fit_line(&kept)?;
    let residual = |x: f64, y: f64| (y - slope * x - intercept).abs();
    let mut abs: Vec<f64> = all.iter().map(|(x, y)| residual(*x, *y)).collect();
    abs.sort_by(f64::total_cmp);
    let scale = 1.4826 * crate::dep::quantile_nearest_rank(&abs, 0.5);
    // Exact relations belong to the identity passes.
    if scale <= 1e-9 * (1.0 + intercept.abs()) {
        return None;
    }
    let mut flagged: Vec<(usize, f64)> = rows
        .iter()
        .map(|&(r, x, y)| (r, residual(x, y) / scale))
        .filter(|(_, z)| *z >= MIN_RESIDUAL_Z)
        .collect();
    let limit = MIN_OUTLIER_FLOOR.max((MAX_OUTLIER_SHARE * rows.len() as f64) as usize);
    if flagged.is_empty() || flagged.len() > limit {
        return None;
    }
    let smallest = flagged.iter().map(|f| f.1).fold(f64::INFINITY, f64::min);
    let ordinary = rows
        .iter()
        .map(|&(_, x, y)| residual(x, y) / scale)
        .filter(|z| *z < MIN_RESIDUAL_Z)
        .fold(0.0, f64::max);
    if ordinary > MAX_ORDINARY_OVER_FLAGGED * smallest {
        return None;
    }
    flagged.sort_by(|p, q| q.1.total_cmp(&p.1).then(p.0.cmp(&q.0)));
    Some((slope, intercept, ordinary * scale, rows.len(), flagged))
}

fn swapped_values(table: &TypedTable, findings: &mut Vec<Finding>, measures: &[usize]) {
    let sample = onceover_core::sample_rows(table, SWAP_SAMPLE_ROWS);
    // Each column's usual range is based on the middle 90%, so up to 5% of
    // swapped rows can't widen it.
    let bulk: Vec<Option<(f64, f64)>> = measures
        .iter()
        .map(|&c| {
            let mut v: Vec<f64> = sample
                .iter()
                .filter_map(|&r| table.cols[c].numeric_at(r as usize))
                .filter(|x| x.is_finite())
                .collect();
            if v.len() < MIN_ROWS {
                return None;
            }
            v.sort_by(f64::total_cmp);
            let (lo, hi) = (
                crate::dep::quantile_nearest_rank(&v, 0.05),
                crate::dep::quantile_nearest_rank(&v, 0.95),
            );
            let margin = RANGE_MARGIN * (hi - lo);
            (hi > lo).then_some((lo - margin, hi + margin))
        })
        .collect();
    let mut pairs: Vec<(usize, usize)> = Vec::new();
    for x in 0..measures.len() {
        for y in x + 1..measures.len() {
            if let (Some(a), Some(b)) = (bulk[x], bulk[y]) {
                if (a.1 < b.0 || b.1 < a.0) && pairs.len() < MAX_SWAP_PAIRS {
                    pairs.push((x, y));
                }
            }
        }
    }
    let inside = |v: f64, range: (f64, f64)| v >= range.0 && v <= range.1;
    let mut hits: Vec<Finding> = pairs
        .par_iter()
        .filter_map(|&(x, y)| {
            let (ca, cb) = (measures[x], measures[y]);
            let (ra, rb) = (bulk[x]?, bulk[y]?);
            let is_swap = |r: usize| -> Option<bool> {
                let (a, b) = (table.cols[ca].numeric_at(r)?, table.cols[cb].numeric_at(r)?);
                Some(inside(a, rb) && inside(b, ra))
            };
            // A pair with no swap in the sample costs no full scan.
            if !sample.iter().any(|&r| is_swap(r as usize) == Some(true)) {
                return None;
            }
            let rows: Vec<usize> = (0..table.n)
                .filter(|&r| is_swap(r) == Some(true))
                .collect();
            let (mut complete, mut a_moved, mut b_moved) = (0usize, 0usize, 0usize);
            for r in 0..table.n {
                let values = table.cols[ca].numeric_at(r).zip(table.cols[cb].numeric_at(r));
                if let Some((a, b)) = values {
                    complete += 1;
                    a_moved += usize::from(inside(a, rb));
                    b_moved += usize::from(inside(b, ra));
                }
            }
            // In a real swap the two moves coincide. A tail value of one
            // column can land in the other's range by chance, and then the
            // other column stays put.
            let coincide = rows.len() as f64 >= MIN_SWAP_COINCIDENCE * a_moved.max(b_moved) as f64;
            if rows.len() < MIN_SWAPPED_ROWS
                || rows.len() as f64 > MAX_SWAPPED_SHARE * complete as f64
                || !coincide
            {
                return None;
            }
            let (na, nb) = (&table.names[ca], &table.names[cb]);
            Some(Finding::new(
                Pattern::RowInconsistency,
                BTreeMap::from([("columns".to_string(), json!([na, nb]))]),
                format!(
                    "{na} and {nb} look swapped on {} of {complete} rows: each holds a value from the other's usual range",
                    rows.len()
                ),
                EvidenceBasis::Measured,
                0.82,
                BTreeMap::from([
                    ("kind".to_string(), json!("swapped_values")),
                    ("n".to_string(), json!(complete)),
                    ("swapped_rows".to_string(), json!(rows.len())),
                    ("rows".to_string(), json!(rows.iter().take(MAX_LISTED_ROWS).collect::<Vec<_>>())),
                    ("range_first".to_string(), json!([ra.0, ra.1])),
                    ("range_second".to_string(), json!([rb.0, rb.1])),
                ]),
                Some("check these rows at the source; two fields may have been entered in the wrong order".into()),
                Method::new(
                    "row_consistency",
                    "swapped_range_scan",
                    "rows where each of two columns with disjoint usual ranges falls in the other's range (onceover v0.1)",
                ),
            ))
        })
        .collect();
    findings.append(&mut hits);
}

/// Near duplicates, swapped values, and rows off a tight line.
pub fn profile_row_consistency(
    table: &TypedTable,
    deps: &[PairDep],
    excluded: &[usize],
    measures: &[usize],
) -> (Vec<Finding>, String) {
    let mut findings = Vec::new();
    let skipped = near_duplicates(table, &mut findings);
    let fuzzy = fuzzy_duplicates(table, &mut findings);
    swapped_values(table, &mut findings, measures);

    let mut tight: Vec<&PairDep> = deps
        .iter()
        .filter(|d| !excluded.contains(&d.a) && !excluded.contains(&d.b))
        .filter(|d| d.pearson.is_some_and(|p| p.abs() >= MIN_PAIR_R))
        .collect();
    tight.sort_by(|x, y| {
        let r = |d: &PairDep| d.pearson.unwrap_or(0.0).abs();
        r(y).total_cmp(&r(x))
            .then(x.a.cmp(&y.a))
            .then(x.b.cmp(&y.b))
    });
    tight.truncate(MAX_LINE_PAIRS);
    let examined = tight.len();
    let mut lines: Vec<Finding> = tight
        .par_iter()
        .filter_map(|d| {
            let (slope, intercept, band, n, flagged) = residual_outliers(table, d.a, d.b)?;
            let (x, y) = (&table.names[d.a], &table.names[d.b]);
            let listed: Vec<usize> = flagged.iter().take(MAX_LISTED_ROWS).map(|f| f.0).collect();
            Some(Finding::new(
                Pattern::RowInconsistency,
                BTreeMap::from([("columns".to_string(), json!([x, y]))]),
                format!(
                    "{} far from the line {y} = {:.4} * {x} {} {:.4}: the other {} rows stay within {:.4} of it",
                    if flagged.len() == 1 {
                        "1 row sits".to_string()
                    } else {
                        format!("{} rows sit", flagged.len())
                    },
                    slope,
                    if intercept < 0.0 { "-" } else { "+" },
                    intercept.abs(),
                    n - flagged.len(),
                    band,
                ),
                EvidenceBasis::Measured,
                0.78,
                BTreeMap::from([
                    ("kind".to_string(), json!("residual_outlier")),
                    ("n".to_string(), json!(n)),
                    ("x".to_string(), json!(x)),
                    ("y".to_string(), json!(y)),
                    ("slope".to_string(), json!(slope)),
                    ("intercept".to_string(), json!(intercept)),
                    ("outliers".to_string(), json!(flagged.len())),
                    ("rows".to_string(), json!(listed)),
                    ("ordinary_band".to_string(), json!(band)),
                ]),
                Some("each value may look ordinary alone; check these rows, where the pair disagrees".into()),
                Method::new(
                    "row_consistency",
                    "residual_scan",
                    "robust line fit over all complete rows, isolated residuals beyond 8 robust z (onceover v0.1)",
                ),
            ))
        })
        .collect();
    findings.append(&mut lines);

    let mut detail = format!(
        "{} statements; {} tight numeric pairs examined for rows off their line",
        findings.len(),
        examined
    );
    if let Some(note) = skipped {
        detail.push_str("; ");
        detail.push_str(&note);
    }
    if let Some(note) = fuzzy {
        detail.push_str("; ");
        detail.push_str(&note);
    }
    (findings, detail)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn score_uses_the_chance_baseline() {
        // Identical raw counts and table size: the statement whose
        // repeats chance cannot explain scores above the one chance
        // largely explains.
        let low_chance = near_duplicate_score(200, 5000, 0.01);
        let high_chance = near_duplicate_score(200, 5000, 25.0);
        assert!(low_chance > high_chance, "{low_chance} vs {high_chance}");
    }

    #[test]
    fn score_is_capped_once_chance_is_a_material_share() {
        // 812.8 expected of 48,842 rows is above the 1% floor, so
        // even a saturating share term cannot lift the score past
        // the cap.
        assert!(near_duplicate_score(6322, 48842, 812.8) <= CHANCE_CAPPED_SCORE);
        // The same count against a trivial baseline is not capped.
        assert!(near_duplicate_score(6322, 48842, 0.01) > CHANCE_CAPPED_SCORE);
    }

    #[test]
    fn titanic_numbers_state_the_baseline_and_cap_the_score() {
        // The issue's measured Titanic statement: 242 of 891 rows
        // repeat except `age`, against 17.7 pairs expected by
        // chance. The baseline is 2% of the table, so the claim
        // states it and the score is capped however large the
        // repeat share is (the raw-share formula gave 0.88).
        let claim = near_duplicate_claim(242, 891, "age", 17.7);
        assert!(claim.contains("17.7 expected by chance"), "{claim}");
        assert!(claim.contains("13.7x"), "{claim}");
        assert_eq!(near_duplicate_score(242, 891, 17.7), CHANCE_CAPPED_SCORE);
    }

    #[test]
    fn claim_states_the_baseline_only_when_it_is_non_trivial() {
        let stated = near_duplicate_claim(6322, 48842, "fnlwgt", 812.8);
        assert!(stated.contains("813 expected by chance"), "{stated}");
        assert!(stated.contains("7.8x"), "{stated}");
        let quiet = near_duplicate_claim(199, 53940, "price", 0.012);
        assert!(!quiet.contains("expected by chance"), "{quiet}");
        assert!(quiet.starts_with("199 rows repeat another row"), "{quiet}");
    }
}
