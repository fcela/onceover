//! User-declared hints about a table's intended structure.
//!
//! Inference has limits: a monthly cadence cannot be inferred in days,
//! a panel's completeness cannot be tested without knowing the
//! dimensions and the axis, and a column that should be ordered but is
//! not is silent. Hints supply that knowledge. They are configuration,
//! not findings: the expectations pass checks the declared
//! structure it covers exactly and tags its evidence
//! `reference_source: "declared"`; the remaining keys are
//! instructions to the run or presentation, applied by the
//! pipeline.

use crate::finding::Finding;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// A declared cadence for gap checks: a fixed step in days (for date
/// columns, the spacing of expected periods; for integer columns, the
/// sequence step), or a named calendar cadence.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum Cadence {
    Days(i64),
    Named(String),
}

impl<'de> Deserialize<'de> for Cadence {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Repr {
            Days(i64),
            Named(String),
        }
        match Repr::deserialize(deserializer) {
            Ok(Repr::Days(d)) => Ok(Cadence::Days(d)),
            Ok(Repr::Named(s)) => Ok(Cadence::Named(s)),
            Err(_) => Err(serde::de::Error::custom(
                "cadence must be a day/step count (an integer), or one of \
                 \"daily\", \"business_day\", \"weekly\", \"monthly\"",
            )),
        }
    }
}

impl Cadence {
    /// The named calendar cadences, when this is one.
    pub fn named(&self) -> Option<&str> {
        match self {
            Cadence::Named(s) => Some(s.as_str()),
            Cadence::Days(_) => None,
        }
    }
    pub fn days(&self) -> Option<i64> {
        match self {
            Cadence::Days(d) => Some(*d),
            Cadence::Named(_) => None,
        }
    }
    pub fn is_valid_named(s: &str) -> bool {
        matches!(s, "daily" | "business_day" | "weekly" | "monthly")
    }
}

/// A declared group contrast: one subset of the rows, profiled
/// against the rest of the table by the group_contrast pass. The
/// group is either a boolean column's true rows (`value` omitted,
/// or the boolean to match) or the rows where `column` equals
/// `value` (a string, number, or boolean scalar). A group column
/// that does not exist, a value of a kind the column cannot hold,
/// an empty group, and a group covering every assigned row are
/// reported in the pass's coverage entry rather than raising an
/// error.
///
/// It is written as an object, `{"column": ..., "value": ...}`, as
/// a `[column, value]` pair, or as a bare column name for a boolean
/// (or 0/1) column (issue #570).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct GroupContrast {
    /// The column whose values define the group.
    pub column: String,
    /// The value that marks group membership; required for
    /// non-boolean columns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<serde_json::Value>,
}

/// The shapes `contrast` accepts, named in every parse error.
const CONTRAST_SHAPES: &str = "contrast takes a column name (a boolean or 0/1 column), a [column, value] pair, or {\"column\": <name>, \"value\": <scalar>}";

impl<'de> Deserialize<'de> for GroupContrast {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        use serde::de::Error;
        let v = serde_json::Value::deserialize(d)?;
        match v {
            serde_json::Value::String(column) => Ok(GroupContrast {
                column,
                value: None,
            }),
            serde_json::Value::Array(items) => match items.as_slice() {
                [serde_json::Value::String(c)] => Ok(GroupContrast {
                    column: c.clone(),
                    value: None,
                }),
                [serde_json::Value::String(c), x] => Ok(GroupContrast {
                    column: c.clone(),
                    value: Some(x.clone()),
                }),
                _ => Err(D::Error::custom(format!(
                    "invalid contrast {}: {CONTRAST_SHAPES}",
                    serde_json::Value::Array(items.clone())
                ))),
            },
            serde_json::Value::Object(map) => {
                if let Some(k) = map.keys().find(|k| *k != "column" && *k != "value") {
                    return Err(D::Error::custom(format!(
                        "unknown contrast field `{k}`: {CONTRAST_SHAPES}"
                    )));
                }
                let column = match map.get("column") {
                    Some(serde_json::Value::String(c)) => c.clone(),
                    _ => {
                        return Err(D::Error::custom(format!(
                            "contrast needs a column name: {CONTRAST_SHAPES}"
                        )))
                    }
                };
                // A value of the wrong kind is reported by the contrast
                // pass's coverage entry, not here.
                let value = match map.get("value") {
                    None | Some(serde_json::Value::Null) => None,
                    Some(x) => Some(x.clone()),
                };
                Ok(GroupContrast { column, value })
            }
            other => Err(D::Error::custom(format!(
                "invalid contrast {other}: {CONTRAST_SHAPES}"
            ))),
        }
    }
}

/// A declared meaning for one column: either one text for the
/// column as a whole, or one text per level of a categorical
/// column. A gloss cannot be checked against the data; it is
/// carried into the report's frame account and stated beside the
/// column in the prose of the pointed pass's findings. An entry
/// naming a column the table does not have is reported in the
/// report's `declarations` coverage entry rather than raising an
/// error.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Gloss {
    /// What the column means, in the caller's words.
    Text(String),
    /// What each level of the column means, keyed by the level's
    /// label as the profiler renders it.
    Levels(BTreeMap<String, String>),
}

impl Gloss {
    /// The column-level text, when the entry is a plain text.
    pub fn text(&self) -> Option<&str> {
        match self {
            Gloss::Text(s) => Some(s.as_str()),
            Gloss::Levels(_) => None,
        }
    }
    /// The declared meaning of one level, when the entry carries
    /// per-level texts.
    pub fn level(&self, label: &str) -> Option<&str> {
        match self {
            Gloss::Levels(m) => m.get(label).map(String::as_str),
            Gloss::Text(_) => None,
        }
    }
}

/// Reduce multiple finite observations of a measure in an entity-period cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrajectoryAggregation {
    Sum,
    Mean,
}

/// Declared structure for one table. Every field is optional; unknown
/// columns and unusable types are reported in a coverage entry (the
/// expectations pass's, or `column_exclusions` for the exclusion
/// list, which is applied before any pass runs) rather than raising
/// an error.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileHints {
    /// The time / ordering axis column.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time: Option<String>,
    /// A declared ordering axis for the ordered-axis battery
    /// (#273): any column whose values order the rows — a dose, an
    /// age, a sequence number — named when the profiler should scan
    /// for shape and break statements along it even though it is
    /// not a date, datetime, or year-like column. Takes precedence
    /// over automatic axis selection for that battery.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ordered_axis: Option<String>,
    /// Declared level orders for categorical columns, finest
    /// semantics only: a column named here becomes an ordered axis
    /// for shape statements, with positions given by the listed
    /// order. Alphabetical or frequency order is never inferred.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub level_order: BTreeMap<String, Vec<String>>,
    /// Columns the rows are claimed to be ordered by, in order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub order_by: Vec<String>,
    /// Columns expected to form a complete sequence.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub no_gaps: Vec<String>,
    /// Per-column cadence for gap checks.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub cadence: BTreeMap<String, Cadence>,
    /// Declared dimension columns (panel structure).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dimensions: Vec<String>,
    /// Declared measure columns.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub measures: Vec<String>,
    /// Declared weight columns: numeric columns whose values
    /// weight the rows for the hotspots pass. With weights
    /// declared, the pass also judges each cell it examines by
    /// the share of each weight its rows carry against the
    /// cell's share of rows, and states both shares naming the
    /// weight. A column can be both a measure and a weight.
    /// Entries that cannot be applied — a name that is not a
    /// column, a non-numeric column, a column carrying negative
    /// values, a zero total, or a constant column (whose shares
    /// restate row shares) — are not applied and are stated in
    /// the hotspots coverage entry rather than raising an error.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub weights: Vec<String>,
    /// Declared semantic roles, per column: one of the frame model's
    /// role vocabulary (identifier, row_number, timestamp, timestamp_part,
    /// dimension, flag, measure, text). An entry overrides the inferred
    /// role for that column; entries naming an unknown column or a
    /// role outside the vocabulary are ignored.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub roles: BTreeMap<String, String>,
    /// Declared hierarchies: each entry is one hierarchy's level
    /// columns, ordered finest to coarsest (each level determines
    /// the next). The expectations pass verifies every adjacent
    /// mapping exactly. A hierarchy that holds yields one structural
    /// statement, and the inferred restatements of the same chain
    /// group under it; a hierarchy that does not hold yields one
    /// deviation statement naming every broken mapping. Entries
    /// naming an unknown column, repeating a column, or holding
    /// fewer than two levels are reported in the expectations
    /// coverage entry rather than raising an error.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hierarchies: Vec<Vec<String>>,
    /// Columns to exclude from profiling entirely, by user
    /// declaration. An excluded column is removed before any pass
    /// runs: it gets no column card and no finding can name it.
    /// The report's `column_exclusions` coverage entry states the
    /// exclusion and its source (user-declared); names that are not
    /// columns of the table are ignored and stated there too.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exclude_columns: Vec<String>,
    /// Display labels, per column: where a label is declared, the
    /// report's prose — finding claims and interpretations — names
    /// the column by its label instead of its raw name. Substitution
    /// is scoped to each finding: a finding's prose uses a column's
    /// label only when the finding's own subject or specification
    /// names that column, so a column whose raw name is also an
    /// ordinary word is never replaced in prose that merely uses
    /// the word or talks about a different column. Labels are
    /// presentation, never identity: subjects, specifications,
    /// evidence metrics, and column cards keep the raw name, and
    /// finding ids (derived from the canonical statement, not the
    /// claim text) are unchanged. Unusable entries are not applied
    /// and are stated in the report's `labels` coverage entry rather
    /// than raising an error: a label for a column the table does
    /// not have, an empty label, and a colliding label — one that
    /// names a different column of the table, or one label declared
    /// for two columns. A colliding column keeps its raw name in
    /// prose. See `resolve_labels` and `labels_for_finding`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub labels: BTreeMap<String, String>,
    /// A declared group contrast: one subset of the rows profiled
    /// against the rest of the table by the group_contrast pass.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contrast: Option<GroupContrast>,
    /// Declared meanings, per column: what a column is, in the
    /// caller's words, optionally with one text per level of a
    /// categorical column. Metadata, not structure: a gloss cannot
    /// be checked against the data, so it is carried unchecked —
    /// recorded in the report's frame account, stated in the prose
    /// of findings whose subject is the column, and accounted for
    /// in the report's `declarations` coverage entry.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub gloss: BTreeMap<String, Gloss>,
    /// Declared units, per column: the unit the column's values
    /// are measured in ("percent", "euros", "days"). Carried
    /// unchecked like the gloss; statements about the column
    /// state the declared unit through the finding subject's
    /// `unit` field.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub units: BTreeMap<String, String>,
    /// The level of the designated target that counts as the
    /// event (a string, number, or boolean scalar, matching the
    /// target column's values as rendered). Partly checked: the
    /// named level must exist in the target column, and a name
    /// that does not is reported in the `declarations` coverage
    /// entry rather than raising an error. With an event declared,
    /// the outcome contrasts state each level's event rate against
    /// the pooled event rate; without one they take the weaker
    /// per-level form.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event: Option<serde_json::Value>,
    /// The frame's entity column for panel passes, declared when
    /// the caller's grain is the authority: the panel passes use
    /// it instead of the inferred entity. Checked to exist; a name
    /// that is not a column is reported in the `declarations`
    /// coverage entry. The `dimensions` key still declares the
    /// whole grid when the grid itself is the claim.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entity: Option<String>,
    /// Entity grains for trajectory slices. Each inner list is one key.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub trajectory_entities: Vec<Vec<String>>,
    /// Optional per-measure reduction for repeated entity-period cells.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub trajectory_aggregation: BTreeMap<String, TrajectoryAggregation>,
    /// Columns the caller declares are recorded after the outcome
    /// (or derived from it): the leakage screen's declared
    /// suspects. Checked to exist. A declared column that
    /// determines the target, or nearly does, is stated as a
    /// declared suspect, ahead of determiners found on strength
    /// alone; the declared columns are also excluded from the
    /// predictor pools of the model-failure and predictability
    /// screens, named in those passes' coverage entries.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recorded_after: Vec<String>,
    /// What the data is for, in the caller's words: one string.
    /// Carried unchecked into the frame account; selection and
    /// ranking read it only through the declared questions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purpose: Option<String>,
    /// The questions the data serves, in the caller's words.
    /// Carried unchecked into the frame account. Findings matched
    /// to a declared question — by the columns the question names
    /// — are admitted ahead of unmatched findings of equal score,
    /// and the report's `questions` coverage entry states, per
    /// declared question, how many findings answer it, including
    /// zero.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub questions: Vec<String>,
    /// Hint keys the caller supplied under their pre-0.8 names
    /// (`axis`, `ordinal`), recorded by the binding that accepted
    /// them so the pipeline can state the rename in coverage. Not
    /// part of the serialized form.
    #[serde(skip)]
    pub deprecated_keys: Vec<String>,
}

/// The keys accepted in a hints mapping, in `ProfileHints` field
/// order. The Python binding serves this list to callers (the
/// capability manifest and the unknown-key error both draw on the
/// vocabulary declared here), and the tests in this module pin it
/// to the struct: a fully populated hints value serializes to
/// exactly these keys, and each key deserializes on its own.
pub const HINT_KEYS: &[&str] = &[
    "time",
    "ordered_axis",
    "level_order",
    "order_by",
    "no_gaps",
    "cadence",
    "dimensions",
    "measures",
    "weights",
    "roles",
    "hierarchies",
    "exclude_columns",
    "labels",
    "contrast",
    "gloss",
    "units",
    "event",
    "entity",
    "trajectory_entities",
    "trajectory_aggregation",
    "recorded_after",
    "purpose",
    "questions",
];

impl ProfileHints {
    pub fn is_empty(&self) -> bool {
        self.time.is_none()
            && self.ordered_axis.is_none()
            && self.level_order.is_empty()
            && self.order_by.is_empty()
            && self.no_gaps.is_empty()
            && self.cadence.is_empty()
            && self.dimensions.is_empty()
            && self.measures.is_empty()
            && self.weights.is_empty()
            && self.roles.is_empty()
            && self.hierarchies.is_empty()
            && self.exclude_columns.is_empty()
            && self.labels.is_empty()
            && self.contrast.is_none()
            && self.gloss.is_empty()
            && self.units.is_empty()
            && self.event.is_none()
            && self.entity.is_none()
            && self.trajectory_entities.is_empty()
            && self.trajectory_aggregation.is_empty()
            && self.recorded_after.is_empty()
            && self.purpose.is_none()
            && self.questions.is_empty()
    }
}

/// The outcome of resolving declared labels against a table's
/// columns: the substitutions to apply to report prose, and one
/// note for every declared entry that was not applied. The caller
/// states the notes in the report's `labels` coverage entry, so a
/// rejected label is visible, never silent.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ResolvedLabels {
    /// Column name -> display label, for the entries that apply.
    pub applied: BTreeMap<String, String>,
    /// Why each remaining declared entry was not applied.
    pub notes: Vec<String>,
}

/// Resolve `ProfileHints::labels` against the table's column names.
///
/// An entry applies when its column exists, its label is non-empty,
/// and it does not collide. A label collides when it names a
/// different column of the table (prose would then state one
/// column's facts under another column's name) or when the same
/// label is declared for two columns (prose could no longer tell
/// them apart). Colliding entries fall back to the raw name; the
/// collision is reported in the notes, following the hints
/// convention that unusable declarations are stated in coverage
/// rather than raised.
pub fn resolve_labels(declared: &BTreeMap<String, String>, columns: &[String]) -> ResolvedLabels {
    let column_set: std::collections::BTreeSet<&str> = columns.iter().map(String::as_str).collect();
    let mut notes: Vec<String> = Vec::new();
    let mut candidates: BTreeMap<String, String> = BTreeMap::new();
    for (name, label) in declared {
        if !column_set.contains(name.as_str()) {
            notes.push(format!(
                "label for '{name}' ignored: not a column of the table"
            ));
        } else if label.trim().is_empty() {
            notes.push(format!("label for '{name}' ignored: the label is empty"));
        } else {
            candidates.insert(name.clone(), label.clone());
        }
    }
    // Collisions, over the surviving entries: a label that is the
    // name of a different column, or a label shared by two entries.
    let mut label_counts: BTreeMap<String, usize> = BTreeMap::new();
    for label in candidates.values() {
        *label_counts.entry(label.clone()).or_default() += 1;
    }
    let mut applied: BTreeMap<String, String> = BTreeMap::new();
    for (name, label) in candidates {
        if label != name && column_set.contains(label.as_str()) {
            notes.push(format!(
                "label for '{name}' collides with the column '{label}' and was not applied"
            ));
        } else if label_counts[label.as_str()] > 1 {
            notes.push(format!(
                "label '{label}' is declared for more than one column and was not applied to '{name}' (colliding labels)"
            ));
        } else {
            applied.insert(name, label);
        }
    }
    ResolvedLabels { applied, notes }
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Replace one raw column name in prose text, but only where the
/// name stands as its own token: an occurrence extends a longer
/// identifier — and is left alone — when the character beside it
/// and the name's own edge character are both word characters, so
/// replacing `rev` never touches `revenue`.
fn replace_tokens(text: &str, name: &str, replacement: &str) -> String {
    if name.is_empty() {
        return text.to_string();
    }
    let name_first = name.chars().next().unwrap();
    let name_last = name.chars().next_back().unwrap();
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(pos) = rest.find(name) {
        let end = pos + name.len();
        let left_extends = rest[..pos]
            .chars()
            .next_back()
            .is_some_and(|c| is_word_char(c) && is_word_char(name_first));
        let right_extends = rest[end..]
            .chars()
            .next()
            .is_some_and(|c| is_word_char(c) && is_word_char(name_last));
        if left_extends || right_extends {
            // Not a standalone token: copy through the match's
            // first character and keep scanning from there.
            let adv = name_first.len_utf8();
            out.push_str(&rest[..pos + adv]);
            rest = &rest[pos + adv..];
        } else {
            out.push_str(&rest[..pos]);
            out.push_str(replacement);
            rest = &rest[end..];
        }
    }
    out.push_str(rest);
    out
}

/// Rewrite report prose (a claim or an interpretation) so labelled
/// columns appear under their labels. Longer names are substituted
/// first, through private-use placeholders, so a label's own text is
/// never rescanned: a label that happens to contain another
/// column's raw name keeps that text verbatim.
pub fn substitute_labels(text: &str, labels: &BTreeMap<String, String>) -> String {
    if labels.is_empty() || text.is_empty() {
        return text.to_string();
    }
    let mut entries: Vec<(&String, &String)> = labels.iter().collect();
    entries.sort_by(|a, b| b.0.len().cmp(&a.0.len()).then_with(|| a.0.cmp(b.0)));
    let mut out = text.to_string();
    for (i, (name, _)) in entries.iter().enumerate() {
        out = replace_tokens(&out, name, &format!("\u{E000}{i}\u{E001}"));
    }
    for (i, (_, label)) in entries.iter().enumerate() {
        let marker = format!("\u{E000}{i}\u{E001}");
        out = out.replace(marker.as_str(), label.as_str());
    }
    out
}

/// Collect the strings carried in a specification definition value,
/// at any depth: alongside prose and numbers that name nothing, a
/// definition names columns in string values — a condition column,
/// the index, attribute, and measure columns of a pivot, and the
/// like.
fn definition_strings(value: &serde_json::Value, out: &mut Vec<String>) {
    match value {
        serde_json::Value::String(s) => out.push(s.clone()),
        serde_json::Value::Array(items) => {
            for item in items {
                definition_strings(item, out);
            }
        }
        serde_json::Value::Object(map) => {
            for item in map.values() {
                definition_strings(item, out);
            }
        }
        _ => {}
    }
}

/// The subset of the resolved labels one finding's prose may use:
/// the labels of the columns the finding's own statement names —
/// the subject's columns, inputs, and target, and the columns the
/// specification names, through its predicates' columns and through
/// the column names carried in its definition's string values.
///
/// Substitution is scoped per finding because a token match alone
/// cannot tell a mention from a word: a column whose raw name is
/// also an ordinary word — count, total, rows — would otherwise be
/// replaced in prose that merely uses the word, or that talks about
/// a different column.
pub fn labels_for_finding(
    applied: &BTreeMap<String, String>,
    finding: &Finding,
) -> BTreeMap<String, String> {
    if applied.is_empty() {
        return BTreeMap::new();
    }
    let mut named: BTreeSet<&str> = BTreeSet::new();
    named.extend(finding.subject.columns.iter().map(String::as_str));
    named.extend(finding.subject.inputs.iter().map(String::as_str));
    if let Some(target) = &finding.subject.target {
        named.insert(target.as_str());
    }
    let spec = &finding.specification;
    for predicate in spec.conditions.iter().chain(spec.outcome.iter()) {
        named.insert(predicate.column.as_str());
    }
    let mut strings: Vec<String> = Vec::new();
    for value in spec.definition.values() {
        definition_strings(value, &mut strings);
    }
    for s in &strings {
        if applied.contains_key(s) {
            named.insert(s.as_str());
        }
    }
    applied
        .iter()
        .filter(|(name, _)| named.contains(name.as_str()))
        .map(|(name, label)| (name.clone(), label.clone()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn declared(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect()
    }

    fn columns(names: &[&str]) -> Vec<String> {
        names.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn hint_keys_match_the_struct_fields() {
        // A fully populated hints value serializes to exactly the
        // declared vocabulary: no field missing from HINT_KEYS, no
        // key in HINT_KEYS that is not a field.
        let full = ProfileHints {
            time: Some("d".into()),
            ordered_axis: Some("dose".into()),
            level_order: BTreeMap::from([("g".into(), vec!["a".into()])]),
            order_by: vec!["d".into()],
            no_gaps: vec!["d".into()],
            cadence: BTreeMap::from([("d".into(), Cadence::Days(1))]),
            dimensions: vec!["r".into()],
            measures: vec!["v".into()],
            weights: vec!["w".into()],
            roles: BTreeMap::from([("v".into(), "measure".into())]),
            hierarchies: vec![vec!["a".into(), "b".into()]],
            exclude_columns: vec!["x".into()],
            labels: BTreeMap::from([("v".into(), "value".into())]),
            contrast: Some(GroupContrast {
                column: "r".into(),
                value: None,
            }),
            gloss: BTreeMap::from([("v".into(), Gloss::Text("the value".into()))]),
            units: BTreeMap::from([("v".into(), "euros".into())]),
            event: Some(json!("yes")),
            entity: Some("r".into()),
            trajectory_entities: vec![vec!["r".into()]],
            trajectory_aggregation: BTreeMap::from([("v".into(), TrajectoryAggregation::Sum)]),
            recorded_after: vec!["z".into()],
            purpose: Some("deciding".into()),
            questions: vec!["what drives v?".into()],
            deprecated_keys: Vec::new(),
        };
        let value = serde_json::to_value(&full).unwrap();
        let keys: BTreeSet<&str> = value
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        let declared: BTreeSet<&str> = HINT_KEYS.iter().copied().collect();
        assert_eq!(keys, declared);
    }

    #[test]
    fn each_hint_key_deserializes_on_its_own() {
        let samples: Vec<(&str, serde_json::Value)> = vec![
            ("time", json!("d")),
            ("ordered_axis", json!("dose")),
            ("level_order", json!({"g": ["a", "b"]})),
            ("order_by", json!(["d"])),
            ("no_gaps", json!(["d"])),
            ("cadence", json!({"d": 1})),
            ("dimensions", json!(["r"])),
            ("measures", json!(["v"])),
            ("weights", json!(["w"])),
            ("roles", json!({"v": "measure"})),
            ("hierarchies", json!([["a", "b"]])),
            ("exclude_columns", json!(["x"])),
            ("labels", json!({"v": "value"})),
            ("contrast", json!({"column": "r"})),
            ("gloss", json!({"v": "the value"})),
            ("units", json!({"v": "euros"})),
            ("event", json!("yes")),
            ("entity", json!("r")),
            ("trajectory_entities", json!([["r"]])),
            ("trajectory_aggregation", json!({"v": "sum"})),
            ("recorded_after", json!(["z"])),
            ("purpose", json!("deciding")),
            ("questions", json!(["what drives v?"])),
        ];
        assert_eq!(samples.len(), HINT_KEYS.len());
        for (key, value) in samples {
            assert!(HINT_KEYS.contains(&key), "{key} not in HINT_KEYS");
            let parsed: Result<ProfileHints, _> = serde_json::from_value(json!({ key: value }));
            assert!(parsed.is_ok(), "{key}: {:?}", parsed.err());
        }
    }

    #[test]
    fn unknown_hint_key_is_rejected_and_names_the_vocabulary() {
        let err = serde_json::from_value::<ProfileHints>(json!({"bogus": 1}))
            .unwrap_err()
            .to_string();
        assert!(err.contains("bogus"), "{err}");
        for key in HINT_KEYS {
            assert!(err.contains(key), "error does not name {key}: {err}");
        }
    }

    #[test]
    fn unknown_contrast_field_is_rejected() {
        let err =
            serde_json::from_value::<ProfileHints>(json!({"contrast": {"column": "r", "valu": 1}}))
                .unwrap_err()
                .to_string();
        assert!(err.contains("valu"), "{err}");
    }

    #[test]
    fn cadence_rejects_other_shapes_with_the_accepted_ones() {
        let err = serde_json::from_value::<ProfileHints>(json!({"cadence": {"d": [1]}}))
            .unwrap_err()
            .to_string();
        assert!(err.contains("cadence must be"), "{err}");
        assert!(err.contains("business_day"), "{err}");
        let ok: ProfileHints =
            serde_json::from_value(json!({"cadence": {"d": "weekly", "e": 7}})).unwrap();
        assert_eq!(ok.cadence["d"], Cadence::Named("weekly".into()));
        assert_eq!(ok.cadence["e"], Cadence::Days(7));
    }

    #[test]
    fn emptiness_covers_every_hint_key() {
        // Every key in the vocabulary must register in is_empty:
        // a caller who declares only one key has provided hints,
        // and the pipeline states "no hints provided" from this
        // check. The axis and level-order keys were the two the
        // check missed.
        assert!(ProfileHints::default().is_empty());
        let axis_only = ProfileHints {
            ordered_axis: Some("dose".to_string()),
            ..Default::default()
        };
        assert!(!axis_only.is_empty());
        let order_only = ProfileHints {
            level_order: BTreeMap::from([(
                "grade".to_string(),
                vec!["low".to_string(), "high".to_string()],
            )]),
            ..Default::default()
        };
        assert!(!order_only.is_empty());
        let weights_only = ProfileHints {
            weights: vec!["w".to_string()],
            ..Default::default()
        };
        assert!(!weights_only.is_empty());
        let questions_only = ProfileHints {
            questions: vec!["what drives v?".to_string()],
            ..Default::default()
        };
        assert!(!questions_only.is_empty());
        let event_only = ProfileHints {
            event: Some(json!(1)),
            ..Default::default()
        };
        assert!(!event_only.is_empty());
    }

    #[test]
    fn gloss_reads_text_and_per_level_entries() {
        let parsed: ProfileHints = serde_json::from_value(json!({
            "gloss": {
                "v": "the value",
                "g": {"a": "first kind", "b": "second kind"}
            }
        }))
        .unwrap();
        assert_eq!(parsed.gloss["v"].text(), Some("the value"));
        assert_eq!(parsed.gloss["v"].level("a"), None);
        assert_eq!(parsed.gloss["g"].text(), None);
        assert_eq!(parsed.gloss["g"].level("b"), Some("second kind"));
        assert_eq!(parsed.gloss["g"].level("nope"), None);
    }

    #[test]
    fn resolve_applies_plain_labels() {
        let r = resolve_labels(
            &declared(&[
                ("acc_cnt", "accepted count"),
                ("gen_cnt", "generated count"),
            ]),
            &columns(&["acc_cnt", "gen_cnt"]),
        );
        assert_eq!(r.applied.len(), 2);
        assert!(r.notes.is_empty(), "{:?}", r.notes);
    }

    #[test]
    fn resolve_ignores_unknown_columns_and_empty_labels() {
        let r = resolve_labels(
            &declared(&[("nope", "nothing"), ("acc_cnt", "  ")]),
            &columns(&["acc_cnt"]),
        );
        assert!(r.applied.is_empty());
        assert_eq!(r.notes.len(), 2, "{:?}", r.notes);
        assert!(r.notes.iter().any(|n| n.contains("nope")));
        assert!(r.notes.iter().any(|n| n.contains("acc_cnt")));
    }

    #[test]
    fn resolve_falls_back_on_collisions() {
        // A label that names another column.
        let r = resolve_labels(
            &declared(&[("acc_cnt", "gen_cnt")]),
            &columns(&["acc_cnt", "gen_cnt"]),
        );
        assert!(r.applied.is_empty());
        assert!(r.notes[0].contains("collides"), "{}", r.notes[0]);
        // One label declared for two columns: neither applies.
        let r = resolve_labels(
            &declared(&[("acc_cnt", "count"), ("gen_cnt", "count")]),
            &columns(&["acc_cnt", "gen_cnt"]),
        );
        assert!(r.applied.is_empty());
        assert_eq!(r.notes.len(), 2, "{:?}", r.notes);
        // A column's own name as its label is not a collision.
        let r = resolve_labels(
            &declared(&[("acc_cnt", "acc_cnt")]),
            &columns(&["acc_cnt", "gen_cnt"]),
        );
        assert_eq!(r.applied.len(), 1);
        assert!(r.notes.is_empty(), "{:?}", r.notes);
    }

    #[test]
    fn substitute_replaces_standalone_tokens_only() {
        let labels = declared(&[("rev", "revenue (labelled)")]);
        // `rev` alone is replaced; the longer identifier `revenue`
        // and the word `previous` are untouched.
        assert_eq!(
            substitute_labels("rev <= revenue on 10 rows; previous rev noted", &labels),
            "revenue (labelled) <= revenue on 10 rows; previous revenue (labelled) noted"
        );
    }

    #[test]
    fn substitute_prefers_longer_names_and_never_rescans_labels() {
        let labels = declared(&[("rev", "R"), ("rev_total", "rev plus tax")]);
        // rev_total is substituted first; its label contains the raw
        // name `rev` and that text survives verbatim.
        assert_eq!(
            substitute_labels("rev_total = rev + tax", &labels),
            "rev plus tax = R + tax"
        );
    }

    #[test]
    fn substitute_handles_edges_and_punctuation() {
        let labels = declared(&[("acc_cnt", "accepted count")]);
        assert_eq!(
            substitute_labels("acc_cnt: the column 'acc_cnt' (acc_cnt).", &labels),
            "accepted count: the column 'accepted count' (accepted count)."
        );
        assert_eq!(substitute_labels("", &labels), "");
        assert_eq!(
            substitute_labels("no names here", &BTreeMap::new()),
            "no names here"
        );
    }

    use crate::finding::{
        Category, Evidence, EvidenceBasis, Method, Predicate, Specification, Subject,
    };
    use serde_json::json;

    fn statement(subject: Subject, spec: Specification, claim: &str) -> Finding {
        Finding::from_statement(
            Category::ConditionalRules,
            Some("if_then".into()),
            subject,
            spec,
            claim.into(),
            Evidence::new(
                Method::new("test", "test", "test"),
                EvidenceBasis::Measured,
                BTreeMap::new(),
            ),
            0.5,
            None,
        )
    }

    #[test]
    fn labels_scope_to_the_subjects_columns() {
        let applied = declared(&[("price", "unit price"), ("total", "grand total")]);
        // The claim is about price; it also uses the word `total`
        // generically. Only the price label may be substituted.
        let f = statement(
            Subject::columns(["price".to_string()]),
            Specification::default(),
            "price rose in spring; the total covers all rows",
        );
        let scoped = labels_for_finding(&applied, &f);
        assert_eq!(scoped, declared(&[("price", "unit price")]));
        assert_eq!(
            substitute_labels(&f.claim, &scoped),
            "unit price rose in spring; the total covers all rows"
        );
    }

    #[test]
    fn labels_scope_includes_inputs_and_target() {
        let applied = declared(&[
            ("x", "input label"),
            ("y", "outcome label"),
            ("z", "other label"),
        ]);
        let f = statement(
            Subject::dependency(vec!["x".to_string()], "y".to_string()),
            Specification::default(),
            "y follows x",
        );
        let scoped = labels_for_finding(&applied, &f);
        assert_eq!(scoped.len(), 2, "{scoped:?}");
        assert!(scoped.contains_key("x") && scoped.contains_key("y"));
    }

    #[test]
    fn labels_scope_includes_specification_columns() {
        let applied = declared(&[("amount", "the amount"), ("region", "sales region")]);
        // Named by a condition predicate, not by the subject.
        let spec = Specification {
            conditions: vec![Predicate::equal("region", json!("north"))],
            ..Default::default()
        };
        let f = statement(
            Subject::columns(["amount".to_string()]),
            spec,
            "within region = north, amount reaches 9",
        );
        let scoped = labels_for_finding(&applied, &f);
        assert!(scoped.contains_key("region"), "{scoped:?}");
        assert_eq!(
            substitute_labels(&f.claim, &scoped),
            "within sales region = north, the amount reaches 9"
        );
        // Named in a definition value (a condition column), not by
        // the subject and not by a predicate.
        let mut spec = Specification::default();
        spec.definition
            .insert("condition_column".into(), json!("region"));
        let f = statement(
            Subject::columns(["amount".to_string()]),
            spec,
            "within region = north, amount reaches 9",
        );
        let scoped = labels_for_finding(&applied, &f);
        assert_eq!(
            substitute_labels(&f.claim, &scoped),
            "within sales region = north, the amount reaches 9"
        );
    }

    #[test]
    fn labels_scope_empty_when_no_labelled_column_is_named() {
        let applied = declared(&[("total", "grand total")]);
        let f = statement(
            Subject::columns(["price".to_string()]),
            Specification::default(),
            "the total is computed over price",
        );
        let scoped = labels_for_finding(&applied, &f);
        assert!(scoped.is_empty(), "{scoped:?}");
        assert_eq!(substitute_labels(&f.claim, &scoped), f.claim);
    }
}
