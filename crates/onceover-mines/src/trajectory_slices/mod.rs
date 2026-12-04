//! Bounded, entity-level search for distributional shifts across aligned panels.

mod panel;
mod permutation;
mod statistics;

use std::collections::{BTreeMap, BTreeSet};

use onceover_core::{TypedTable, VKey};
use onceover_report::{
    Category, Evidence, EvidenceBasis, Method, PassInfo, Sampling, Specification, Subject,
    TrajectoryAggregation, Validation,
};
use serde_json::json;

use crate::deadline::Deadline;
use crate::slices::{bits_and, bits_for};

use panel::{Condition, Grid, Omitted};
use statistics::{Contrast, Split};

pub use panel::matching_rows;

pub const ID: &str = "trajectory_slices";
const MIN_PERIODS: usize = 6;
const MISSING: &str = "finite, complete entity trajectories on the selected grid; entities with missing or changing rule attributes excluded from both groups";

pub struct Input<'a> {
    pub axis: usize,
    pub ordinal: &'a [String],
    pub grains: &'a [Vec<usize>],
    pub measures: &'a [usize],
    /// (column, categorical rule); numeric dimension and flag codes can be categorical.
    pub descriptors: &'a [(usize, bool)],
    pub aggregations: &'a BTreeMap<String, TrajectoryAggregation>,
    pub deep: bool,
    pub deadline: Deadline,
}

#[derive(Clone, Copy)]
struct Limits {
    rows: usize,

    measures: usize,
    grains: usize,
    descriptors: usize,
    conditions: usize,

    work: usize,
    draws: usize,
}

impl Limits {
    fn new(deep: bool) -> Self {
        if deep {
            Self {
                rows: 2_000_000,

                measures: 6,
                grains: 6,
                descriptors: 24,
                conditions: 192,

                work: 340_000_000,
                draws: 4095,
            }
        } else {
            Self {
                rows: 500_000,

                measures: 3,
                grains: 3,
                descriptors: 12,
                conditions: 96,

                work: 120_000_000,
                draws: 2047,
            }
        }
    }
}

#[derive(Default)]
struct Coverage {
    capped: bool,
    work: usize,
    rules: usize,
    families: usize,
    comparisons: usize,
    jobs: Vec<String>,
}

impl Coverage {
    fn spend(&mut self, cost: usize, limits: &Limits, deadline: Deadline) -> bool {
        if self.work.saturating_add(cost) > limits.work || deadline.exceeded() {
            self.capped = true;
            return false;
        }
        self.work += cost;
        true
    }
}

struct Candidate {
    rule: Condition,
    known: Vec<u64>,
    inside: Vec<u64>,
}

impl Candidate {
    fn intersect(&self, other: &Self) -> (Vec<u64>, Vec<u64>) {
        (
            bits_and(&self.known, &other.known),
            bits_and(&self.inside, &other.inside),
        )
    }

    fn rule_with(&self, other: &Self) -> Vec<Condition> {
        if std::ptr::eq(self, other) {
            vec![self.rule.clone()]
        } else {
            vec![self.rule.clone(), other.rule.clone()]
        }
    }
}

fn rule_pairs(candidates: &[Candidate]) -> impl Iterator<Item = (&Candidate, &Candidate)> {
    candidates
        .iter()
        .map(|a| (a, a))
        .chain(candidates.iter().enumerate().flat_map(|(i, a)| {
            candidates[i + 1..]
                .iter()
                .filter(move |b| a.rule.column() != b.rule.column())
                .map(move |b| (a, b))
        }))
}

type Attributes = Vec<(usize, bool, Vec<Option<VKey>>)>;

fn predicates(
    table: &TypedTable,
    attrs: &Attributes,
    n: usize,
    floor: usize,
    limits: &Limits,
    coverage: &mut Coverage,
) -> Vec<Candidate> {
    let mut result = Vec::new();
    for &(col, categorical, ref values) in attrs {
        let name = &table.names[col];
        let known = bits_for(values.len(), |i| values[i].is_some());
        let push = |result: &mut Vec<Candidate>, rule: Condition| {
            let inside = bits_for(values.len(), |i| {
                values[i].as_ref().is_some_and(|v| rule.matches(v))
            });
            let split = membership(&inside, &known, 0..n);
            if split.supported(floor) {
                result.push(Candidate {
                    rule,
                    known: known.clone(),
                    inside,
                });
            }
        };
        if categorical {
            let counts = values[..n]
                .iter()
                .flatten()
                .fold(BTreeMap::new(), |mut counts, value| {
                    *counts.entry(value).or_insert(0) += 1;
                    counts
                });
            if counts.len() > 16 {
                coverage.capped = true;
                continue;
            }
            let levels: Vec<_> = counts
                .into_iter()
                .filter(|(_, n)| *n >= 3)
                .map(|(v, _)| panel::key_json(v))
                .collect();
            for value in &levels {
                push(
                    &mut result,
                    Condition::In {
                        column: name.clone(),
                        values: vec![value.clone()],
                    },
                );
            }
            // Try unions even when either level alone lacks split support.
            for i in 0..levels.len() {
                for j in i + 1..levels.len() {
                    push(
                        &mut result,
                        Condition::In {
                            column: name.clone(),
                            values: vec![levels[i].clone(), levels[j].clone()],
                        },
                    );
                }
            }
        } else {
            let mut numeric = values[..n].iter().flatten().collect::<Vec<_>>();
            numeric.sort_unstable();
            let cuts: BTreeSet<_> = [1, 2, 4, 6, 7]
                .into_iter()
                .filter_map(|q| numeric.get(numeric.len().saturating_sub(1) * q / 8))
                .collect();
            for cut in cuts {
                let value = panel::key_json(cut);
                push(
                    &mut result,
                    Condition::Le {
                        column: name.clone(),
                        value: value.clone(),
                    },
                );
                push(
                    &mut result,
                    Condition::Gt {
                        column: name.clone(),
                        value,
                    },
                );
            }
        }
    }
    coverage.capped |= result.len() > limits.conditions;
    result.truncate(limits.conditions);
    result
}

fn membership(inside: &[u64], known: &[u64], indices: std::ops::Range<usize>) -> Split {
    let mut split = Split {
        inside: Vec::new(),
        outside: Vec::new(),
    };
    for i in indices {
        let bit = 1_u64 << (i % 64);
        if known[i / 64] & bit != 0 {
            if inside[i / 64] & bit != 0 {
                split.inside.push(i);
            } else {
                split.outside.push(i);
            }
        }
    }
    split
}

struct Draft {
    finding: onceover_report::Finding,
    joint_p: f64,
}

struct Job<'a> {
    table: &'a TypedTable<'a>,
    grid: &'a Grid,
    axis: usize,
    grain: &'a [usize],
    measure: usize,
    aggregation: Option<TrajectoryAggregation>,
    population_rows: usize,
}

fn explanation<'a>(
    contrasts: impl Iterator<Item = &'a Contrast>,
    train: &Split,
) -> Option<&'a Contrast> {
    contrasts
        .filter_map(|contrast| {
            let effect = contrast.effect(train)?;
            // A small preference for a recurring or dynamic summary when it is
            // nearly as informative as one of the individual periods.
            let preference = match contrast.kind {
                "quarter_end_share" => 1.45,
                "successive_persistence" | "upper_tail_change" => 1.08,
                "period_window" => 1.0,
                _ => 1.03,
            };
            (effect >= 0.10).then_some((effect * preference, contrast))
        })
        .max_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, contrast)| contrast)
}

fn rule_text(rule: &[Condition]) -> String {
    rule.iter()
        .map(Condition::text)
        .collect::<Vec<_>>()
        .join(" and ")
}

fn comparison_scope(job: &Job, split: &Split) -> String {
    let first = &job.grid.labels[0];
    let last = job.grid.labels.last().unwrap();
    format!(
        "({} vs {} {} entities; {first} to {last})",
        split.inside.len(),
        split.outside.len(),
        grain_label(job),
    )
}

#[allow(clippy::too_many_arguments)]
fn comparison_finding(
    job: &Job,
    rule: &[Condition],
    split: &Split,
    view: &str,
    bandwidth: f64,
    scale: f64,
    mmd: f64,
    result: serde_json::Value,
    exact: bool,
    family: usize,
) -> onceover_report::Finding {
    let names = &job.table.names;
    let measure = &names[job.measure];
    let axis = &names[job.axis];
    let entity = job
        .grain
        .iter()
        .map(|&col| names[col].clone())
        .collect::<Vec<_>>();
    let mut columns = vec![measure.clone(), axis.clone()];
    columns.extend(entity.iter().cloned());
    columns.extend(rule.iter().map(|c| c.column().to_owned()));
    let spec = Specification {
        form: Some("trajectory_distribution_shift".into()),
        definition: BTreeMap::from([
            ("measure".into(), json!(measure)),
            ("axis".into(), json!(axis)),
            (
                "axis_values".into(),
                json!(job
                    .grid
                    .keys
                    .iter()
                    .map(panel::period_token)
                    .collect::<Vec<_>>()),
            ),
            ("entity_grain".into(), json!(entity)),
            ("aggregation".into(), json!(job.aggregation)),
            ("rule".into(), json!(rule)),
            ("missing_values".into(), json!(MISSING)),
        ]),
        ..Specification::default()
    };
    let metrics = BTreeMap::from([
        ("measure".into(), json!(measure)),
        ("axis".into(), json!(axis)),
        ("entity_grain".into(), json!(entity)),
        ("periods".into(), json!(job.grid.labels)),
        ("view".into(), json!(view)),
        ("bandwidth_scaled".into(), json!(bandwidth)),
        ("value_scale".into(), json!(scale)),
        ("full_panel".into(), result),
        ("confirmation_family".into(), json!(family)),
    ]);
    let algorithm = if exact {
        "trajectory_exact_kernel_mmd"
    } else {
        "trajectory_rff_mmd"
    };
    let mut evidence = Evidence::new(
        Method::new(
            ID,
            algorithm,
            "Gaussian MMD and permutation of the maximum score across eligible rules and views",
        ),
        EvidenceBasis::Estimated,
        metrics,
    );
    evidence.scope.sampling = Sampling::Full;
    evidence.scope.population_rows = Some(job.population_rows);
    evidence.scope.missing_values = MISSING.into();
    evidence.validation = Validation {
        method: "entity_full_panel_max_permutation".into(),
        used_for_selection: true,
        ..Validation::default()
    };
    onceover_report::Finding::from_statement(
        Category::Associations, Some("trajectory_slice".into()), Subject::columns(columns), spec,
        format!("{measure} trajectories differ within {} versus the rest {}", rule_text(rule), comparison_scope(job, split)),
        evidence,
        0.52 + 0.43 * mmd.min(1.0),
        Some("The comparison weights entities equally and assumes exchangeable entities in the eligible panel.".into()),
    )
}

fn add_descriptive_contrast(
    finding: &mut onceover_report::Finding,
    scale: f64,
    rule: &[Condition],
    split: &Split,
    job: &Job,
    (contrast, (a, b)): (&Contrast, (f64, f64)),
) {
    let (a_text, b_text) = (
        contrast.display_value(a, scale),
        contrast.display_value(b, scale),
    );
    if a_text == b_text {
        return;
    }
    let unit = if contrast.proportion { 1.0 } else { scale };
    finding.evidence[0].metrics.insert(
        "descriptive_contrast".into(),
        json!({
            "kind": contrast.kind, "description": contrast.label, "inside_mean": a * unit,
            "outside_mean": b * unit, "unit": if contrast.proportion { "share" } else { "measure" },
        }),
    );
    let measure = &job.table.names[job.measure];
    finding.claim = format!(
        "for {measure}, {} is {a_text} within {} versus {b_text} in the rest {}",
        contrast.label,
        rule_text(rule),
        comparison_scope(job, split),
    );
}

#[allow(clippy::too_many_arguments)]
fn run_job(
    job: &Job,
    groups: &panel::EntityRows,
    descriptors: &[(usize, bool)],
    limits: &Limits,
    coverage: &mut Coverage,
    deadline: Deadline,
    drafts: &mut Vec<Draft>,
) {
    let mut omitted = Omitted::default();
    let mut eligible = Vec::new();
    for rows in groups.values() {
        if deadline.exceeded() {
            coverage.capped = true;
            return;
        }
        if let Some(curve) = panel::curve(
            rows,
            &job.table.cols[job.measure],
            &job.grid.rows,
            job.grid.keys.len(),
            job.aggregation,
            &mut omitted,
        ) {
            eligible.push((rows, curve));
        }
    }
    let n = eligible.len();
    coverage.jobs.push(format!(
        "{} by {}: {n} eligible of {} entities ({} incomplete, {} repeated cells)",
        job.table.names[job.measure],
        grain_label(job),
        groups.len(),
        omitted.incomplete,
        omitted.repeated,
    ));
    if n < 2 * permutation::MIN_SIDE {
        return;
    }
    let mut curves: Vec<_> = eligible
        .iter_mut()
        .map(|(_, curve)| std::mem::take(curve))
        .collect();
    let scale = curves.iter().flatten().map(|v| v.abs()).fold(0.0, f64::max);
    if scale == 0.0 {
        return;
    }
    for v in curves.iter_mut().flatten() {
        *v /= scale;
    }
    let mut attrs = Vec::new();
    for &(col, categorical) in descriptors {
        if col == job.measure || job.grain.contains(&col) {
            continue;
        }
        if attrs.len() >= limits.descriptors {
            coverage.capped = true;
            break;
        }
        if !coverage.spend(eligible.len(), limits, deadline) {
            return;
        }
        let values = eligible
            .iter()
            .map(|(rows, _)| panel::stable(&job.table.cols[col], rows))
            .collect::<Vec<_>>();
        let needed = 2 * permutation::MIN_SIDE;
        if values.iter().flatten().take(needed).count() == needed {
            attrs.push((col, categorical, values));
        }
    }
    let candidates = predicates(
        job.table,
        &attrs,
        n,
        permutation::MIN_SIDE,
        limits,
        coverage,
    );
    permutation::run(
        job,
        curves,
        scale,
        &candidates,
        limits,
        coverage,
        deadline,
        drafts,
    );
}

fn grain_label(job: &Job) -> String {
    job.grain
        .iter()
        .map(|&i| job.table.names[i].as_str())
        .collect::<Vec<_>>()
        .join(" × ")
}

pub fn profile(table: &TypedTable, input: &Input) -> (Vec<onceover_report::Finding>, PassInfo) {
    let limits = Limits::new(input.deep);
    if table.n > limits.rows {
        return (
            Vec::new(),
            PassInfo::capped(format!(
                "{} input rows exceed the {}-row panel assembly bound",
                table.n, limits.rows
            )),
        );
    }
    let Some(grid) = Grid::build(
        &table.cols[input.axis],
        table.n,
        input.ordinal,
        input.deadline,
    ) else {
        return (
            Vec::new(),
            PassInfo::capped("deadline reached during axis assembly"),
        );
    };
    if grid.keys.len() < MIN_PERIODS {
        return (
            Vec::new(),
            PassInfo::na(format!(
                "only {} ordered periods; need at least {MIN_PERIODS}",
                grid.keys.len()
            )),
        );
    }
    if input.grains.is_empty() || input.measures.is_empty() {
        return (
            Vec::new(),
            PassInfo::na("needs an entity grain and a numeric measure"),
        );
    }
    let mut drafts = Vec::new();
    let mut coverage = Coverage {
        capped: input.grains.len() > limits.grains || input.measures.len() > limits.measures,
        ..Coverage::default()
    };
    let mut measure_grids = Vec::new();
    for &measure in input.measures.iter().take(limits.measures) {
        let Some(observed) = grid.with_observations(&table.cols[measure], input.deadline) else {
            coverage.capped = true;
            break;
        };
        let omitted = grid.keys.len() - observed.keys.len();
        if omitted > 0 {
            coverage.jobs.push(format!(
                "{} omitted {omitted} axis period(s) with no finite measure values",
                table.names[measure]
            ));
        }
        if observed.keys.len() >= MIN_PERIODS {
            measure_grids.push((measure, observed));
        }
    }
    let mut jobs_left = input.grains.len().min(limits.grains) * measure_grids.len();
    'grains: for grain in input.grains.iter().take(limits.grains) {
        let Some(groups) = panel::groups(table, grain, input.deadline) else {
            coverage.capped = true;
            break;
        };
        for (measure, observed) in &measure_grids {
            if input.deadline.exceeded() || coverage.work >= limits.work {
                coverage.capped = true;
                break 'grains;
            }
            let job = Job {
                table,
                grid: observed,
                axis: input.axis,
                grain,
                measure: *measure,
                aggregation: input.aggregations.get(&table.names[*measure]).copied(),
                population_rows: table.n,
            };
            let job_limits = Limits {
                work: coverage.work + (limits.work - coverage.work) / jobs_left,
                ..limits
            };
            jobs_left -= 1;
            run_job(
                &job,
                &groups,
                input.descriptors,
                &job_limits,
                &mut coverage,
                input.deadline,
                &mut drafts,
            );
        }
    }
    let mut findings = Vec::new();
    for mut draft in drafts {
        let adjusted = (draft.joint_p * coverage.families as f64).min(1.0);
        if adjusted > 0.05 {
            continue;
        }
        let metrics = &mut draft.finding.evidence[0].metrics;
        if coverage.families > 1 {
            metrics.insert("correction_families".into(), json!(coverage.families));
        }
        metrics.get_mut("full_panel").unwrap()["p_adjusted"] = json!(adjusted);
        findings.push(draft.finding);
    }
    let detail = format!(
        "{} periods ({} to {}); {} candidate rules examined; {} rule × view comparisons tested across {} of {} grain × measure jobs; {} findings; {} of {} work units used. {}",
        grid.keys.len(), grid.labels[0], grid.labels.last().unwrap(), coverage.rules,
        coverage.comparisons, coverage.families, input.grains.len() * input.measures.len(),
        findings.len(), coverage.work, limits.work, coverage.jobs.join("; "),
    );
    let info = if coverage.capped {
        PassInfo::capped(detail)
    } else if coverage.comparisons == 0 {
        PassInfo::na(detail)
    } else {
        PassInfo::ran(detail)
    };
    (findings, info)
}
