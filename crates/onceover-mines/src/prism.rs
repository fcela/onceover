//! PRISM (Cendrowska 1987) rule induction for the most predictable
//! categorical targets: compact modular covering rules with precision and
//! support — the quoteable "how is this column determined".
//!
//! Hot path uses precomputed bitset masks: candidate evaluation is a few
//! hundred word-ANDs instead of row scans.

use onceover_report::{Method, Pattern};
use std::collections::BTreeMap;

use onceover_report::{EvidenceBasis, Finding};
use serde_json::json;

use crate::encode::{EncodedMatrix, MISSING};
use crate::gbm::TargetResult;

/// A target whose majority class holds at least 90% of rows is
/// searched only when its model's error is at most this share of the
/// minority share.
const RARE_MAX_ERROR_SHARE: f64 = 0.35;
/// Precision a rule needs on such a target.
const RARE_MIN_PRECISION: f64 = 0.95;

/// One rule condition on an encoded feature: a single bin, or, on a
/// numeric feature, every bin up to an edge or above it. Threshold
/// conditions let a rule state a cutoff ("pre1 <= 33.0") that a
/// single bin would split into several smaller rules (issue #499).
#[derive(Clone, Copy, PartialEq)]
enum Cond {
    Bin(u8),
    AtMost(u8),
    Above(u8),
}

pub struct PrismConfig {
    pub max_rules_per_class: usize,
    pub max_conditions: usize,
    pub min_support: usize,
    pub min_precision: f64,
    /// Features used for rules: top-K by GBM gain.
    pub max_features: usize,
    pub min_target_accuracy: f64,
    pub max_classes: usize,
}

impl Default for PrismConfig {
    fn default() -> Self {
        PrismConfig {
            max_rules_per_class: 3,
            max_conditions: 4,
            min_support: 20,
            min_precision: 0.8,
            max_features: 12,
            min_target_accuracy: 0.9,
            max_classes: 10,
        }
    }
}

/// Bitset over enc.n positions.
struct Mask {
    words: Vec<u64>,
}

impl Mask {
    fn new(n: usize) -> Mask {
        Mask {
            words: vec![0; n.div_ceil(64)],
        }
    }
    fn set(&mut self, i: usize) {
        self.words[i / 64] |= 1u64 << (i % 64);
    }
    fn count(&self) -> u32 {
        self.words.iter().map(|w| w.count_ones()).sum()
    }
    fn and(&self, other: &Mask) -> Mask {
        Mask {
            words: self
                .words
                .iter()
                .zip(other.words.iter())
                .map(|(a, b)| a & b)
                .collect(),
        }
    }
    fn and_not(&self, other: &Mask) -> Mask {
        Mask {
            words: self
                .words
                .iter()
                .zip(other.words.iter())
                .map(|(a, b)| a & !b)
                .collect(),
        }
    }
}

/// Whether a screened target is searched for rules: a categorical
/// target the screen predicts at `min_target_accuracy` with at most
/// `max_classes` classes, whose majority class holds under 90% of
/// rows, or more when the target model's error is at most
/// `RARE_MAX_ERROR_SHARE` of the minority share (a rare class set by
/// a rule on other columns, issue #499).
pub fn prism_eligible(res: &TargetResult, cfg: &PrismConfig) -> bool {
    res.is_categorical
        && res.metric >= cfg.min_target_accuracy
        && res
            .cat_ids
            .as_ref()
            .is_some_and(|(_, labels)| labels.len() <= cfg.max_classes)
        && (res.baseline < 0.9 || 1.0 - res.metric <= RARE_MAX_ERROR_SHARE * (1.0 - res.baseline))
}

fn cond_predicates(enc: &EncodedMatrix, f: usize, cond: Cond) -> Vec<onceover_report::Predicate> {
    use onceover_report::{Operator, Predicate};
    let edge = |k: u8, operator: Operator| {
        let transform = matches!(
            enc.feat_dtypes.get(f).map(String::as_str),
            Some("date" | "datetime")
        )
        .then(|| "day_index".to_string());
        vec![Predicate {
            column: enc.feat_names[f].clone(),
            operator,
            value: json!(enc.edges[f][k as usize]),
            transform,
        }]
    };
    match cond {
        Cond::Bin(code) => enc.predicates(f, code),
        Cond::AtMost(k) => edge(k, Operator::Le),
        Cond::Above(k) => edge(k, Operator::Gt),
    }
}

fn cond_label(enc: &EncodedMatrix, f: usize, cond: Cond) -> String {
    let name = &enc.feat_names[f];
    match cond {
        Cond::Bin(code) if enc.feat_nominal[f] => format!("{name} = {}", enc.bin_label(f, code)),
        Cond::Bin(code) => format!("{name} {}", enc.bin_label(f, code)),
        Cond::AtMost(k) => format!("{name} <= {}", crate::fmt_float(enc.edges[f][k as usize])),
        Cond::Above(k) => format!("{name} > {}", crate::fmt_float(enc.edges[f][k as usize])),
    }
}

pub fn prism_rules(
    enc: &EncodedMatrix,
    targets: &[&TargetResult],
    cfg: &PrismConfig,
) -> (Vec<Finding>, String) {
    let mut findings = Vec::new();
    let mut searched = 0;

    for res in targets {
        let Some((ids, labels)) = res.cat_ids.as_ref() else {
            continue;
        };
        // A near-majority target usually has nothing to explain; PRISM
        // on it only finds lucky high-precision pockets (precision-first
        // guard). The exception is a rare class the target model
        // separates almost perfectly (see `prism_eligible`); its rules
        // must reach `RARE_MIN_PRECISION`.
        if !prism_eligible(res, cfg) {
            continue;
        }
        // Threshold conditions and widening apply to rare-class
        // targets only: elsewhere bins state the rules as before, and
        // the extra candidates would make the chosen rule depend more
        // on the model's driver order.
        let rare = res.baseline >= 0.9;
        let min_precision = if rare {
            cfg.min_precision.max(RARE_MIN_PRECISION)
        } else {
            cfg.min_precision
        };
        searched += 1;

        // Feature pool: the screen's driver shortlist when it
        // produced one, else its top by GBM gain; the target's own
        // column is never a condition (in either path —
        // self-conditions are trivial rules).
        let own_feat: Option<usize> = enc.feat_cols.iter().position(|&c| c == res.col);
        let pool_source: &Vec<(String, f64)> = if res.drivers.is_empty() {
            &res.top_features
        } else {
            &res.drivers
        };
        let mut feat_pool: Vec<usize> = pool_source
            .iter()
            .filter_map(|(n, _)| enc.feat_names.iter().position(|f| f == n))
            .filter(|&f| Some(f) != own_feat)
            .collect();
        if feat_pool.len() < 2 {
            feat_pool = (0..enc.bins.len())
                .filter(|&f| Some(f) != own_feat)
                .collect();
        }
        feat_pool.truncate(cfg.max_features);
        if feat_pool.is_empty() {
            continue;
        }

        let positions: Vec<u32> = (0..enc.n)
            .filter(|&j| ids[j] != MISSING)
            .map(|j| j as u32)
            .collect();

        // Precompute masks: one per (feature, code) over `positions`,
        // plus one per class.
        let n_pos = positions.len();
        let mut masks: Vec<Vec<(Cond, Mask)>> = Vec::with_capacity(feat_pool.len());
        for &f in &feat_pool {
            let mut by_code: Vec<Mask> = Vec::new();
            for _ in 0..256 {
                by_code.push(Mask::new(n_pos));
            }
            for (i, &p) in positions.iter().enumerate() {
                let c = enc.bins[f][p as usize] as usize;
                if c != 255 {
                    by_code[c].set(i);
                }
            }
            let mut conds: Vec<(Cond, Mask)> = Vec::new();
            // Thresholds on a numeric feature: bins up to edge k, and
            // above it.
            if rare && !enc.feat_nominal[f] {
                for k in 0..enc.edges[f].len().min(255) {
                    let mut at_most = Mask::new(n_pos);
                    let mut above = Mask::new(n_pos);
                    for (i, &p) in positions.iter().enumerate() {
                        let c = enc.bins[f][p as usize] as usize;
                        if c == 255 {
                            continue;
                        }
                        if c <= k {
                            at_most.set(i);
                        } else {
                            above.set(i);
                        }
                    }
                    conds.push((Cond::AtMost(k as u8), at_most));
                    conds.push((Cond::Above(k as u8), above));
                }
            }
            for (code, m) in by_code.into_iter().enumerate() {
                if m.count() > 0 {
                    conds.push((Cond::Bin(code as u8), m));
                }
            }
            masks.push(conds);
        }
        let mut class_masks: Vec<Mask> = Vec::with_capacity(labels.len());
        for _ in 0..labels.len() {
            class_masks.push(Mask::new(n_pos));
        }
        for (i, &p) in positions.iter().enumerate() {
            class_masks[ids[p as usize] as usize].set(i);
        }

        // Classes by frequency (deterministic).
        let mut class_counts = vec![0u32; labels.len()];
        for &p in &positions {
            class_counts[ids[p as usize] as usize] += 1;
        }
        let mut class_order: Vec<usize> = (0..labels.len()).collect();
        class_order.sort_by(|&a, &b| class_counts[b].cmp(&class_counts[a]).then(a.cmp(&b)));
        class_order.truncate(5);

        let majority = class_order.first().copied();
        for &class in &class_order {
            if (class_counts[class] as usize) < cfg.min_support {
                continue;
            }
            // On a rare-class target only the rare classes are
            // explained: rules for the majority class restate its
            // baseline.
            if rare && Some(class) == majority {
                continue;
            }
            let mut covered = Mask::new(n_pos);
            for _ in 0..cfg.max_rules_per_class {
                // Uncovered positives for this class.
                let uncovered_pos = class_masks[class].and_not(&covered);
                let remaining_count = uncovered_pos.count();
                if (remaining_count as usize) < cfg.min_support {
                    break;
                }

                // Grow a rule via bitset ANDs.
                let mut conds: Vec<(usize, Cond)> = Vec::new(); // (feat pool idx, condition)
                let mut cur = Mask::new(n_pos);
                for w in cur.words.iter_mut() {
                    *w = u64::MAX;
                }
                let mut acc = 0.0f64;
                let mut support = 0usize;
                for _ in 0..cfg.max_conditions {
                    let mut best: Option<(f64, u32, usize, usize)> = None; // (acc, cov, feat_i, cond_i)
                    for (fi, &_f) in feat_pool.iter().enumerate() {
                        if conds.iter().any(|(cf, _)| *cf == fi) {
                            continue;
                        }
                        for (ci, (_, cm)) in masks[fi].iter().enumerate() {
                            let m = cur.and(cm);
                            let hits = m.count();
                            if hits == 0 {
                                continue;
                            }
                            let pos_hits = m.and(&uncovered_pos).count();
                            // Further conditions can only remove positives. A tiny
                            // pure pocket must not displace an emittable rule.
                            if (pos_hits as usize) < cfg.min_support {
                                continue;
                            }
                            let a = pos_hits as f64 / hits as f64;
                            // Ties go to the column name, so the rule does not
                            // depend on the order of the columns.
                            let better = match best {
                                Some((ba, bc, bfi, _)) => {
                                    a > ba + 1e-9
                                        || (a > ba - 1e-9 && pos_hits > bc)
                                        || (a > ba - 1e-9
                                            && pos_hits == bc
                                            && enc.feat_names[feat_pool[fi]]
                                                < enc.feat_names[feat_pool[bfi]])
                                }
                                None => true,
                            };
                            if better {
                                best = Some((a, pos_hits, fi, ci));
                            }
                        }
                    }
                    let Some((a, cov, fi, ci)) = best else {
                        break;
                    };
                    if conds.is_empty() && a < 0.05 {
                        break;
                    }
                    if !conds.is_empty() && a <= acc + 1e-9 {
                        break;
                    }
                    conds.push((fi, masks[fi][ci].0));
                    let m = cur.and(&masks[fi][ci].1);
                    cur = m;
                    acc = a;
                    support = cov as usize;
                    if acc >= 1.0 - 1e-9 {
                        break;
                    }
                }
                // Widen each condition on a numeric feature to the
                // threshold on the same feature that covers the most
                // positives at no loss of precision: greedy growth picks
                // the purest bin or the purest threshold before the other
                // conditions narrow the rows, and a cutoff rule
                // ("pre1 <= 33") would otherwise come out as several
                // smaller rules.
                for slot in 0..conds.len() {
                    let fi = conds[slot].0;
                    if !rare || enc.feat_nominal[feat_pool[fi]] {
                        continue;
                    }
                    let mut rest = Mask::new(n_pos);
                    for w in rest.words.iter_mut() {
                        *w = u64::MAX;
                    }
                    for (other, &(ofi, oc)) in conds.iter().enumerate() {
                        if other != slot {
                            let m = masks[ofi]
                                .iter()
                                .find(|(c, _)| *c == oc)
                                .expect("condition mask");
                            rest = rest.and(&m.1);
                        }
                    }
                    let mut best_widen: Option<(u32, Cond, Mask)> = None;
                    for (c, m) in &masks[fi] {
                        if matches!(c, Cond::Bin(_)) {
                            continue;
                        }
                        let candidate = rest.and(m);
                        let hits = candidate.count();
                        if hits == 0 {
                            continue;
                        }
                        let pos = candidate.and(&uncovered_pos).count();
                        let a = pos as f64 / hits as f64;
                        if a + 1e-9 >= acc
                            && pos as usize > support
                            && best_widen.as_ref().is_none_or(|(bp, _, _)| pos > *bp)
                        {
                            best_widen = Some((pos, *c, candidate));
                        }
                    }
                    if let Some((pos, c, m)) = best_widen {
                        conds[slot] = (fi, c);
                        support = pos as usize;
                        cur = m;
                    }
                }
                if conds.is_empty() || acc < min_precision || support < cfg.min_support {
                    break;
                }

                // Emit the rule.
                let cond_strs: Vec<String> = conds
                    .iter()
                    .map(|(fi, c)| cond_label(enc, feat_pool[*fi], *c))
                    .collect();
                findings.push(
                    Finding::new(
                        Pattern::ConditionalRule,
                        BTreeMap::from([
                            ("column".into(), json!(res.name)),
                            ("class".into(), json!(labels[class])),
                        ]),
                        format!(
                            "{} = '{}' when {} (precision {:.2}, support {})",
                            res.name,
                            labels[class],
                            cond_strs.join(" and "),
                            acc,
                            support
                        ),
                        EvidenceBasis::Estimated,
                        0.55 + 0.25 * acc,
                        BTreeMap::from([
                            ("conditions".into(), json!(cond_strs)),
                            ("discovery_score".into(), json!(acc)),
                            ("newly_covered_positives".into(), json!(support)),
                            ("rows_used".into(), json!(enc.n)),
                            ("rare_class".into(), json!(rare)),
                        ]),
                        None,
                        Method::new(
                            "covering_rules",
                            "prism_covering",
                            "PRISM covering algorithm (Cendrowska 1987; onceover v0.1)",
                        ),
                    )
                    .with_rule(
                        conds
                            .iter()
                            .flat_map(|(fi, c)| cond_predicates(enc, feat_pool[*fi], *c))
                            .collect(),
                        onceover_report::Predicate::equal(
                            res.name.clone(),
                            enc.literal(own_feat.expect("encoded target"), &labels[class]),
                        ),
                    ),
                );
                // Mark covered positives.
                for (i, &p) in positions.iter().enumerate() {
                    if ids[p as usize] as usize == class
                        && cur.words[i / 64] & (1u64 << (i % 64)) != 0
                    {
                        covered.set(i);
                    }
                }
            }
        }
    }
    let coverage = format!("{searched} targets eligible, {} rules", findings.len());
    (findings, coverage)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encode::{encode, EncodeConfig};
    use onceover_core::extract;
    use polars::df;

    #[test]
    fn tiny_pure_pockets_do_not_displace_supported_noisy_rules() {
        let n = 200;
        let signal: Vec<_> = (0..n).map(|i| if i < 100 { "a" } else { "b" }).collect();
        let source_ids: Vec<u8> = (0..n)
            .map(|i| ((i >= 100) ^ (i % 100 >= 90)) as u8)
            .collect();
        // Each class has a pure five-row pocket, versus a 90%-precise
        // hundred-row signal. Precision alone prefers the unusable pockets.
        let pocket: Vec<_> = (0..n)
            .map(|i| match i {
                0..5 => "rare_a",
                100..105 => "rare_b",
                _ => "common",
            })
            .collect();
        let df = df! {
            "signal" => signal,
            "pocket" => pocket,
            "target" => source_ids.iter().map(|&v| i64::from(v)).collect::<Vec<_>>(),
        }
        .unwrap();
        let (enc, _) = encode(&extract(&df), &EncodeConfig::default());
        // External labels follow the encoded row order, which is
        // content-keyed rather than original row order.
        let ids: Vec<u8> = enc.rows.iter().map(|&r| source_ids[r as usize]).collect();
        let target = TargetResult {
            col: 2,
            name: "target".into(),
            is_categorical: true,
            metric: 0.9,
            baseline: 0.5,
            n_train: 160,
            n_holdout: 40,
            rounds: 1,
            inputs: Vec::new(),
            top_features: vec![],
            drivers: Vec::new(),
            reduced_metric: None,
            reduced_rounds: None,
            cat_ids: Some((ids, vec!["0".into(), "1".into()])),
        };
        let cfg = PrismConfig {
            max_rules_per_class: 1,
            ..Default::default()
        };
        let (rules, _) = prism_rules(&enc, &[&target], &cfg);
        assert_eq!(rules.len(), 2);
        for rule in &rules {
            assert_eq!(rule.metrics()["newly_covered_positives"], json!(90));
            assert_eq!(rule.metrics()["discovery_score"], json!(0.9));
            let conditions = rule.metrics()["conditions"].as_array().unwrap();
            assert_eq!(conditions.len(), 1);
            assert!(conditions[0].as_str().unwrap().starts_with("signal = "));
        }
    }
}
