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
/// String columns that must differ (each only slightly) in a pair.
/// One differing column is the leave-one-column-out pass's case.
const FUZZY_MIN_DIFFERING: usize = 2;
/// Blocks larger than this are skipped: their rows share values
/// that do not identify a record.
const FUZZY_MAX_BLOCK: usize = 50;
/// Random row pairs drawn to estimate how often two rows' strings
/// are equal or similar by chance.
const FUZZY_CHANCE_SAMPLE: usize = 4000;
/// Characters compared per string.
const FUZZY_MAX_CHARS: usize = 64;

/// One minus the Levenshtein distance over the longer length, on
/// lowercased, trimmed strings of at most `FUZZY_MAX_CHARS`.
fn similarity(a: &str, b: &str) -> f64 {
    let a: Vec<char> = a
        .trim()
        .to_lowercase()
        .chars()
        .take(FUZZY_MAX_CHARS)
        .collect();
    let b: Vec<char> = b
        .trim()
        .to_lowercase()
        .chars()
        .take(FUZZY_MAX_CHARS)
        .collect();
    if a == b {
        return 1.0;
    }
    let longer = a.len().max(b.len());
    if longer == 0 {
        return 1.0;
    }
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur = vec![0usize; b.len() + 1];
    for (i, ca) in a.iter().enumerate() {
        cur[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            cur[j + 1] = (prev[j + 1] + 1).min(cur[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    1.0 - prev[b.len()] as f64 / longer as f64
}

/// How two rows' values in one string column compare: equal, one
/// slightly misspelt, or different.
#[derive(PartialEq)]
enum Agreement {
    Equal,
    Similar,
    Different,
}

fn agreement(col: &TypedCol, i: usize, j: usize) -> Agreement {
    match (col.str_at(i), col.str_at(j)) {
        (None, None) => Agreement::Equal,
        (Some(a), Some(b)) if a.trim().eq_ignore_ascii_case(b.trim()) => Agreement::Equal,
        (Some(a), Some(b)) if similarity(a, b) >= FUZZY_SIMILARITY => Agreement::Similar,
        _ => Agreement::Different,
    }
}

fn find_root(parent: &mut [usize], mut x: usize) -> usize {
    while parent[x] != x {
        parent[x] = parent[parent[x]];
        x = parent[x];
    }
    x
}

/// Rows that repeat another row's record with small spelling
/// differences in several text fields at once (issue #515): a
/// customer entered twice with a typo in the name and another in the
/// email. The leave-one-column-out pass sees only rows that differ
/// in one column.
///
/// Columns unique on every row (surrogate ids) are left out. The
/// other non-text columns form a block key, which must resolve the
/// rows (at least half of them distinct), so a block holds rows
/// that agree exactly on every non-text field. Within each block of
/// at most `FUZZY_MAX_BLOCK` rows, a pair counts when every text
/// column is equal or similar (similarity at least
/// `FUZZY_SIMILARITY`) and at least `FUZZY_MIN_DIFFERING` of them
/// differ. Pairs are joined into clusters, and the rows beyond one
/// per cluster are the duplicates. The chance baseline is the pairs
/// expected to share a block under independence of the block
/// columns, times the probability, estimated on random row pairs,
/// that every text column is equal or similar by chance.
fn fuzzy_duplicates(table: &TypedTable, findings: &mut Vec<Finding>) {
    let n = table.n;
    if n < MIN_ROWS {
        return;
    }
    let is_text = |c: &TypedCol| matches!(c, TypedCol::Str { .. } | TypedCol::StrOwned { .. });
    let unique: Vec<bool> = table
        .cols
        .iter()
        .enumerate()
        .map(|(c, col)| {
            col.null_count() == 0
                && distinct_count((0..n).map(|r| value_hash(col, r, salt_of(c))).collect()) == n
        })
        .collect();
    let text: Vec<usize> = (0..table.cols.len())
        .filter(|&c| is_text(&table.cols[c]) && !unique[c])
        .collect();
    let block: Vec<usize> = (0..table.cols.len())
        .filter(|&c| hashable(&table.cols[c]) && !is_text(&table.cols[c]) && !unique[c])
        .collect();
    if text.len() < FUZZY_MIN_DIFFERING || block.is_empty() {
        return;
    }
    let keys: Vec<u64> = (0..n)
        .map(|r| {
            block.iter().fold(0u64, |acc, &c| {
                acc.wrapping_add(value_hash(&table.cols[c], r, salt_of(c)))
            })
        })
        .collect();
    if (distinct_count(keys.clone()) as f64) < MIN_DISTINCT_WITHOUT * n as f64 {
        return;
    }
    let mut blocks: std::collections::HashMap<u64, Vec<usize>> = std::collections::HashMap::new();
    for (r, k) in keys.iter().enumerate() {
        blocks.entry(*k).or_default().push(r);
    }
    let mut parent: Vec<usize> = (0..n).collect();
    let mut pairs = 0usize;
    let mut differing: BTreeMap<usize, usize> = BTreeMap::new();
    let mut example: Option<(usize, usize, usize)> = None;
    let mut groups: Vec<&Vec<usize>> = blocks.values().filter(|b| b.len() >= 2).collect();
    groups.sort_by_key(|b| b[0]);
    for rows in groups {
        if rows.len() > FUZZY_MAX_BLOCK {
            continue;
        }
        for (a, &i) in rows.iter().enumerate() {
            for &j in &rows[a + 1..] {
                let mut similar: Vec<usize> = Vec::new();
                let mut ok = true;
                for &c in &text {
                    match agreement(&table.cols[c], i, j) {
                        Agreement::Equal => {}
                        Agreement::Similar => similar.push(c),
                        Agreement::Different => {
                            ok = false;
                            break;
                        }
                    }
                }
                if !ok || similar.len() < FUZZY_MIN_DIFFERING {
                    continue;
                }
                pairs += 1;
                for &c in &similar {
                    *differing.entry(c).or_default() += 1;
                }
                if example.is_none() {
                    example = Some((i, j, similar[0]));
                }
                let (ri, rj) = (find_root(&mut parent, i), find_root(&mut parent, j));
                if ri != rj {
                    parent[ri.max(rj)] = ri.min(rj);
                }
            }
        }
    }
    if pairs == 0 {
        return;
    }
    let mut sizes: std::collections::HashMap<usize, usize> = std::collections::HashMap::new();
    for r in 0..n {
        *sizes.entry(find_root(&mut parent, r)).or_default() += 1;
    }
    let clusters = sizes.values().filter(|&&s| s >= 2).count();
    let extra: usize = sizes.values().filter(|&&s| s >= 2).map(|s| s - 1).sum();
    let bar = MIN_NEAR_DUPLICATE_ROWS.max((MIN_NEAR_DUPLICATE_SHARE * n as f64) as usize);
    if extra < bar {
        return;
    }
    // Chance: pairs sharing a block under independence, times the
    // probability that random rows' text columns all agree or nearly so.
    let probs: Vec<(usize, f64)> = block
        .iter()
        .map(|&c| (c, collision_probability(table, c)))
        .collect();
    let block_pairs = chance_pairs(table, usize::MAX, &probs);
    let mut state: u64 = 0x2545_F491_4F6C_DD1D;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % n as u64) as usize
    };
    let mut close = 0usize;
    let mut drawn = 0usize;
    for _ in 0..FUZZY_CHANCE_SAMPLE {
        let (i, j) = (next(), next());
        if i == j {
            continue;
        }
        drawn += 1;
        if text
            .iter()
            .all(|&c| agreement(&table.cols[c], i, j) != Agreement::Different)
        {
            close += 1;
        }
    }
    let p_close = (close as f64 + 1.0) / (drawn as f64 + 1.0);
    let chance = block_pairs * p_close;
    if (pairs as f64) <= MIN_OVER_CHANCE * chance {
        return;
    }
    let block_names: Vec<&str> = block.iter().map(|&c| table.names[c].as_str()).collect();
    let text_names: Vec<&str> = differing.keys().map(|&c| table.names[c].as_str()).collect();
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
    let claim = format!(
        "{extra} rows ({:.1}% of {n}) look like another row's record entered again with small spelling differences: each agrees exactly with another row on {} and differs only slightly in {}{example_clause} ({pairs} such pairs; {} expected by chance)",
        100.0 * extra as f64 / n as f64,
        block_names.join(", "),
        text_names.join(" and "),
        fmt_chance(chance),
    );
    let mut columns: Vec<&str> = block_names.clone();
    columns.extend(text_names.iter().copied());
    findings.push(Finding::new(
        Pattern::NearDuplicateRows,
        BTreeMap::from([("columns".to_string(), json!(columns))]),
        claim,
        EvidenceBasis::Measured,
        near_duplicate_score(extra, n, chance),
        BTreeMap::from([
            ("n".to_string(), json!(n)),
            ("near_duplicates".to_string(), json!(extra)),
            ("pairs".to_string(), json!(pairs)),
            ("clusters".to_string(), json!(clusters)),
            ("exact_columns".to_string(), json!(block_names)),
            ("varying_columns".to_string(), json!(text_names)),
            ("similarity".to_string(), json!(FUZZY_SIMILARITY)),
            ("expected_by_chance".to_string(), json!(chance)),
            ("over_chance".to_string(), json!(over_chance(pairs, chance))),
        ]),
        Some(
            "check whether these are one entity recorded twice; counts and means per row then overstate those entities"
                .into(),
        ),
        Method::new(
            "row_consistency",
            "blocked_text_similarity",
            "rows blocked on exact agreement of the non-text, non-unique columns, text columns compared by edit similarity, against a chance baseline from random row pairs (onceover v0.1)",
        ),
    ));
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
    (sxx > 0.0).then(|| (sxy / sxx, my - sxy / sxx * mx))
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
    fuzzy_duplicates(table, &mut findings);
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
