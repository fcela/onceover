//! Temporal, panel, and entity-fingerprint passes, sharing the once-computed
//! per-row axis ticks from `PreparedFrame`.

use onceover_core::TypedTable;
use onceover_report::{Category, PassInfo};

use super::helpers::entity_columns;
use super::setup::{PreparedFrame, ResolvedMetadata, ResolvedWeights};
use super::RunState;

pub(super) fn run_panel_coverage(
    state: &mut RunState<'_>,
    table: &TypedTable,
    prep: &PreparedFrame,
) {
    if state.check_deadline("panel_coverage") {
        return;
    }
    if state.enabled("panel_coverage") {
        let pc = crate::panel::panel_coverage(table, &prep.frame, state.cfg.hints.as_ref());
        let info = match pc.status {
            crate::panel::PanelCoverageStatus::Ran(d) => PassInfo::ran(d),
            crate::panel::PanelCoverageStatus::Capped(d) => PassInfo::capped(d),
            crate::panel::PanelCoverageStatus::Skipped(d) => PassInfo::skipped(d),
        };
        state.stamp("panel_coverage", info);
        state.findings.extend(pc.findings);
    }
}

pub(super) fn run_series_and_panels(
    state: &mut RunState<'_>,
    table: &TypedTable,
    prep: &PreparedFrame,
    meta: &ResolvedMetadata,
    weights: &ResolvedWeights,
) {
    let axis_name = prep.frame.info.axis.as_ref().map(|a| a.name.as_str());
    let ticks = prep.axis_ticks.as_deref();

    let columns_with_role = |role: &str| -> Vec<usize> {
        prep.frame
            .roles
            .iter()
            .enumerate()
            .filter(|(_, r)| r.as_deref() == Some(role))
            .map(|(i, _)| i)
            .collect()
    };

    // An integer period index (month 1..72) declared or inferred as
    // the axis carries no calendar ticks; the series pass reads its
    // integers as steps (issue #504).
    let step_ticks: Option<Vec<Option<i64>>> = match (ticks, &prep.frame.info.axis) {
        (None, Some(axis)) => axis
            .source_column
            .as_deref()
            .and_then(|src| table.names.iter().position(|n| n == src))
            .and_then(|i| integer_ticks(&table.cols[i])),
        _ => None,
    };
    let series_ticks = ticks.or(step_ticks.as_deref());

    // ---------- series ----------
    if !state.check_deadline("series") && state.enabled("series") {
        match (series_ticks, axis_name) {
            (Some(ticks), Some(axis_name)) => {
                let mut measures = columns_with_role("measure");
                let axis_measures: Vec<String> = measures
                    .iter()
                    .filter(|i| prep.axis_excluded.contains(i))
                    .map(|&i| table.names[i].clone())
                    .collect();
                measures.retain(|i| !prep.axis_excluded.contains(i));
                let input = onceover_mines::SeriesInput {
                    axis_name,
                    ticks,
                    measures,
                    dimensions: columns_with_role("dimension"),
                    entities: entity_columns(
                        table,
                        &prep.frame,
                        &prep.card_facts,
                        axis_name,
                        meta.declared_entity_idx,
                    ),
                    steps: step_ticks.is_some(),
                };
                let (mut f, mut detail) = onceover_mines::profile_series(table, &input);
                if !axis_measures.is_empty() {
                    detail.push_str(&format!(
                        "; the time axis column {} is not profiled as a measure \
                         (structural exclusion; a hints.roles entry for the column \
                         overrides it)",
                        axis_measures.join(", ")
                    ));
                }
                if state.enabled("date_gaps") {
                    f.retain(|finding| finding.category != Category::Gaps);
                }
                state.stamp("series", PassInfo::ran(detail));
                state.findings.append(&mut f);
            }
            _ => state.stamp(
                "series",
                PassInfo::skipped(
                    "no time axis to describe series along: no date or datetime axis, and no integer period column declared with hints.time"
                        .to_string(),
                ),
            ),
        }
    }

    // ---------- one-way flags ----------
    if !state.check_deadline("one_way_flags") && state.enabled("series") {
        match (ticks, axis_name) {
            (Some(ticks), Some(axis_name)) => {
                let input = onceover_mines::PanelInput {
                    axis_name,
                    ticks,
                    entities: entity_columns(
                        table,
                        &prep.frame,
                        &prep.card_facts,
                        axis_name,
                        meta.declared_entity_idx,
                    ),
                    measures: columns_with_role("measure"),
                };
                let (mut f, detail) = onceover_mines::panel_flags(table, &input);
                state.stamp("one_way_flags", PassInfo::ran(detail));
                state.findings.append(&mut f);
            }
            _ => state.stamp(
                "one_way_flags",
                PassInfo::skipped(
                    "no entity × time grain: the frame has no time axis with per-row ticks"
                        .to_string(),
                ),
            ),
        }
    }

    // ---------- panel dynamics ----------
    if !state.check_deadline("panel_dynamics") && state.enabled("series") {
        match (ticks, axis_name) {
            (Some(ticks), Some(axis_name)) => {
                let input = onceover_mines::PanelInput {
                    axis_name,
                    ticks,
                    entities: entity_columns(
                        table,
                        &prep.frame,
                        &prep.card_facts,
                        axis_name,
                        meta.declared_entity_idx,
                    ),
                    measures: columns_with_role("measure"),
                };
                let (mut f, detail) = onceover_mines::panel_dynamics(table, &input);
                state.stamp("panel_dynamics", PassInfo::ran(detail));
                state.findings.append(&mut f);
            }
            _ => state.stamp(
                "panel_dynamics",
                PassInfo::skipped(
                    "no entity × time grain: the frame has no time axis with per-row ticks"
                        .to_string(),
                ),
            ),
        }
    }

    // ---------- panel concentration ----------
    if !state.check_deadline("panel_concentration") && state.enabled("series") {
        match (ticks, axis_name) {
            (Some(ticks), Some(axis_name)) => {
                let input = onceover_mines::PanelInput {
                    axis_name,
                    ticks,
                    entities: entity_columns(
                        table,
                        &prep.frame,
                        &prep.card_facts,
                        axis_name,
                        meta.declared_entity_idx,
                    ),
                    measures: columns_with_role("measure"),
                };
                let (mut f, detail) = onceover_mines::panel_concentration(table, &input);
                state.stamp("panel_concentration", PassInfo::ran(detail));
                state.findings.append(&mut f);
            }
            _ => state.stamp(
                "panel_concentration",
                PassInfo::skipped(
                    "no entity × time grain: the frame has no time axis with per-row ticks"
                        .to_string(),
                ),
            ),
        }
    }

    // ---------- entity fingerprints (issue #448) ----------
    if !state.check_deadline("entity_fingerprints") && state.enabled("entity_fingerprints") {
        let axis_name_str = axis_name.unwrap_or("");
        let entity =
            meta.declared_entity_idx.or_else(|| {
                entity_columns(table, &prep.frame, &prep.card_facts, axis_name_str, None)
                    .into_iter()
                    .next()
                    .filter(|&i| {
                        prep.frame.info.grain.as_ref().is_some_and(|g| {
                            g.factorization.iter().any(|f| f.column == table.names[i])
                        })
                    })
            });
        let weight_series = weights.as_series();
        let info = match entity {
            Some(entity) => {
                let ordinals = &prep.declared_hints.level_order;
                let periods = prep
                    .declared_axis
                    .as_deref()
                    .and_then(|name| {
                        onceover_mines::axisbreaks::fingerprint_periods(table, name, ordinals)
                    })
                    .or_else(|| {
                        let axis = prep.frame.info.axis.as_ref()?;
                        if let Some(ticks) = ticks {
                            let keys = ticks
                                .iter()
                                .map(|tick| tick.map_or(f64::NAN, |t| t as f64))
                                .collect();
                            Some(onceover_mines::FingerprintPeriods::new(
                                axis.name.clone(),
                                keys,
                                |key| onceover_mines::panels::tick_label(key as i64),
                            ))
                        } else {
                            onceover_mines::axisbreaks::fingerprint_periods(
                                table,
                                axis.source_column.as_deref()?,
                                ordinals,
                            )
                        }
                    });
                let input = onceover_mines::FingerprintInput {
                    entity,
                    dimensions: prep
                        .frame
                        .roles
                        .iter()
                        .enumerate()
                        .filter(|(i, r)| {
                            *i != entity
                                && periods
                                    .as_ref()
                                    .is_none_or(|axis| table.names[*i] != axis.name)
                                && r.as_deref() == Some("dimension")
                        })
                        .map(|(i, _)| i)
                        .collect(),
                    periods,
                    deadline: state.pass_deadline,
                    weights: &weight_series,
                    hierarchies: state
                        .cfg
                        .hints
                        .as_ref()
                        .map_or(&[][..], |h| h.hierarchies.as_slice()),
                };
                let (mut f, detail, capped) = onceover_mines::entity_fingerprints(table, &input);
                state.findings.append(&mut f);
                let detail = format!("{detail}{}", weights.note);
                if capped {
                    PassInfo::capped(detail)
                } else {
                    PassInfo::ran(detail)
                }
            }
            None => PassInfo::skipped(
                "no entity: none declared (hints.entity) and the grain has no single non-axis factor"
                    .to_string(),
            ),
        };
        state.stamp("entity_fingerprints", info);
    }
}

pub(super) fn run_trajectory_slices(
    state: &mut RunState<'_>,
    table: &TypedTable,
    prep: &PreparedFrame,
    meta: &ResolvedMetadata,
) {
    use onceover_mines::trajectory_slices::{self, ID};

    if state.cfg.budget == crate::Budget::Quick {
        state.stamp(ID, PassInfo::skipped("quick tier"));
        return;
    }
    let hints = state.cfg.hints.as_ref();
    let resolve = |name: &str| table.names.iter().position(|column| column == name);
    let axis = hints
        .and_then(|h| h.ordered_axis.as_deref().or(h.time.as_deref()))
        .or_else(|| prep.frame.info.axis.as_ref().map(|axis| axis.name.as_str()));
    let Some((axis_name, axis)) = axis.and_then(|name| resolve(name).map(|col| (name, col))) else {
        state.stamp(ID, PassInfo::na("needs a time or ordered axis"));
        return;
    };
    let ordinal = prep
        .effective_level_order
        .get(axis_name)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let mut notes = Vec::new();
    let mut grains = Vec::new();
    if let Some(grains_hint) = hints
        .map(|h| &h.trajectory_entities)
        .filter(|h| !h.is_empty())
    {
        for keys in grains_hint {
            let grain = keys
                .iter()
                .map(|key| resolve(key))
                .collect::<Option<Vec<_>>>();
            if let Some(mut grain) =
                grain.filter(|grain| !grain.is_empty() && !grain.contains(&axis))
            {
                grain.sort_unstable_by(|&a, &b| table.names[a].cmp(&table.names[b]));
                if !grain.windows(2).any(|pair| pair[0] == pair[1]) {
                    if !grains.contains(&grain) {
                        grains.push(grain);
                    }
                    continue;
                }
            }
            notes.push(format!("unusable entity grain {keys:?}"));
        }
    } else if let Some(declared) = meta.declared_entity_idx.filter(|&c| c != axis) {
        grains.push(vec![declared]);
    } else {
        if let Some(grain) = &prep.frame.info.grain {
            let mut keys = grain
                .factorization
                .iter()
                .filter(|factor| factor.column != axis_name)
                .filter_map(|factor| resolve(&factor.column))
                .collect::<Vec<_>>();
            if grain
                .factorization
                .iter()
                .any(|factor| factor.column == axis_name)
                && !keys.is_empty()
            {
                keys.sort_unstable_by(|&a, &b| table.names[a].cmp(&table.names[b]));
                grains.push(keys);
            }
        }
        for col in entity_columns(table, &prep.frame, &prep.card_facts, axis_name, None) {
            if !grains.iter().any(|grain| grain.as_slice() == [col]) {
                grains.push(vec![col]);
            }
        }
    }

    let mut measures = Vec::new();
    if let Some(name) = state.cfg.target.as_deref() {
        if let Some(col) = resolve(name).filter(|&c| c != axis && table.cols[c].is_numeric()) {
            measures.push(col);
        } else {
            notes.push(format!(
                "target {name:?} is absent, is the axis, or is non-numeric"
            ));
        }
    } else {
        measures.extend(
            prep.frame
                .roles
                .iter()
                .enumerate()
                .filter_map(|(col, role)| {
                    (role.as_deref() == Some("measure")
                        && col != axis
                        && !prep.axis_excluded.contains(&col))
                    .then_some(col)
                }),
        );
        measures.sort_unstable_by(|&a, &b| table.names[a].cmp(&table.names[b]));
    }

    let mut descriptors = prep
        .frame
        .roles
        .iter()
        .enumerate()
        .filter_map(|(col, role)| {
            if col == axis
                || prep.scaffold_excluded.contains(&col)
                || meta.recorded_after_idx.contains(&col)
            {
                return None;
            }
            match role.as_deref() {
                Some("dimension" | "flag") => Some((col, true)),
                Some("measure") if table.cols[col].is_numeric() => Some((col, false)),
                _ => None,
            }
        })
        .collect::<Vec<_>>();
    descriptors.sort_unstable_by(|&(a, _), &(b, _)| table.names[a].cmp(&table.names[b]));
    let empty = Default::default();
    let aggregations = hints.map(|h| &h.trajectory_aggregation).unwrap_or(&empty);
    for name in aggregations
        .keys()
        .filter(|name| !resolve(name).is_some_and(|col| measures.contains(&col)))
    {
        notes.push(format!(
            "aggregation for {name:?} is outside the selected measures"
        ));
    }
    let (findings, mut info) = trajectory_slices::profile(
        table,
        &trajectory_slices::Input {
            axis,
            ordinal,
            grains: &grains,
            measures: &measures,
            descriptors: &descriptors,
            aggregations,
            deep: state.cfg.budget == crate::Budget::Deep,
            deadline: state.pass_deadline,
        },
    );
    for note in notes {
        info.detail.push_str("; ");
        info.detail.push_str(&note);
    }
    state.findings.extend(findings);
    state.stamp(ID, info);
}

/// An integer column's values as steps, when every non-null value is
/// a whole number (an integer column, or a float column holding only
/// whole numbers). `None` for any other column.
fn integer_ticks(col: &onceover_core::TypedCol) -> Option<Vec<Option<i64>>> {
    if !col.is_numeric() {
        return None;
    }
    let mut out = Vec::with_capacity(col.len());
    for r in 0..col.len() {
        match col.numeric_at(r) {
            Some(v) if v.is_finite() && v.fract() == 0.0 && v.abs() < 9.0e15 => {
                out.push(Some(v as i64))
            }
            Some(_) => return None,
            None => out.push(None),
        }
    }
    Some(out)
}
