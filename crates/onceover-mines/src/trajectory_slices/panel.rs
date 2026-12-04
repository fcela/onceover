use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use onceover_core::{TypedCol, TypedTable, VKey};
use onceover_report::TrajectoryAggregation;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::deadline::Deadline;

pub(super) fn key(col: &TypedCol, row: usize) -> Option<VKey> {
    match col {
        TypedCol::I64 { vals } => vals.at(row).map(VKey::I),
        TypedCol::U64 { vals } => vals.at(row).map(VKey::U),
        TypedCol::F64 { vals } => vals
            .at(row)
            .filter(|x| x.is_finite())
            .map(|x| VKey::F(if x == 0.0 { 0 } else { x.to_bits() })),
        TypedCol::Decimal { vals, scale } => vals[row].map(|x| VKey::D(x, *scale)),
        TypedCol::Date { vals } => vals[row].map(|x| VKey::I(i64::from(x))),
        TypedCol::Datetime { vals, .. } => vals[row].map(VKey::I),
        TypedCol::Bool { vals } => vals[row].map(VKey::B),
        _ => col.str_at(row).map(|s| VKey::S(s.into())),
    }
}

pub(super) fn key_json(value: &VKey) -> Value {
    match value {
        VKey::I(x) => json!(x),
        VKey::U(x) => json!(x),
        VKey::F(x) => json!(f64::from_bits(*x)),
        VKey::B(x) => json!(x),
        VKey::S(x) => json!(&**x),
        VKey::D(_, _) => json!(value.display()),
    }
}

// A stringified typed value is replayed exactly, including adjacent
// floating-point and large integer ticks.
pub(super) fn period_token(value: &VKey) -> String {
    key_json(value).to_string()
}

#[derive(Clone)]
pub(super) struct Grid {
    pub keys: Vec<VKey>,
    pub labels: Vec<String>,
    pub rows: Vec<Option<usize>>,
    pub calendar: bool,
}

impl Grid {
    pub fn build(col: &TypedCol, n: usize, ordinal: &[String], deadline: Deadline) -> Option<Self> {
        let mut observed = BTreeMap::new();
        let mut row_keys = Vec::with_capacity(n);
        for row in 0..n {
            if row % 1024 == 0 && deadline.exceeded() {
                return None;
            }
            let value = key(col, row);
            if let Some(value) = &value {
                observed.entry(value.clone()).or_insert(row);
            }
            row_keys.push(value);
        }
        let ordered: Vec<_> = if col.is_numeric()
            || matches!(col, TypedCol::Date { .. } | TypedCol::Datetime { .. })
        {
            observed.keys().cloned().collect()
        } else {
            ordinal
                .iter()
                .map(|level| VKey::S(level.as_str().into()))
                .filter(|level| observed.contains_key(level))
                .collect()
        };
        let keys = ordered;
        let labels = keys
            .iter()
            .map(|value| match (col, value) {
                (TypedCol::Date { .. }, VKey::I(days)) => onceover_core::dateutil::iso_date(*days),
                (TypedCol::Datetime { .. }, _) => col
                    .datetime_micros(observed[value])
                    .map(onceover_core::dateutil::iso_datetime)
                    .unwrap_or_else(|| value.display()),
                (_, VKey::F(bits)) => f64::from_bits(*bits).to_string(),
                _ => value.display(),
            })
            .collect();
        let indexes: BTreeMap<_, _> = keys.iter().enumerate().map(|(i, k)| (k, i)).collect();
        let rows = row_keys
            .iter()
            .map(|v| v.as_ref().and_then(|k| indexes.get(k).copied()))
            .collect();
        Some(Self {
            keys,
            labels,
            rows,
            calendar: matches!(col, TypedCol::Date { .. } | TypedCol::Datetime { .. }),
        })
    }

    /// A period with no finite values can tell us about coverage, but cannot
    /// contribute a coordinate to any curve of this measure.
    pub fn with_observations(
        &self,
        measure: &TypedCol,
        deadline: Deadline,
    ) -> Option<Cow<'_, Self>> {
        let mut observed = vec![false; self.keys.len()];
        for (row, period) in self.rows.iter().enumerate() {
            if row % 1024 == 0 && deadline.exceeded() {
                return None;
            }
            if let Some(period) = period {
                observed[*period] |= measure.numeric_at(row).is_some_and(f64::is_finite);
            }
        }
        if observed.iter().all(|&seen| seen) {
            return Some(Cow::Borrowed(self));
        }
        let mut labels = Vec::new();
        let mut keys = Vec::new();
        let mapping: Vec<_> = observed
            .into_iter()
            .enumerate()
            .map(|(i, seen)| {
                seen.then(|| {
                    let new = keys.len();
                    keys.push(self.keys[i].clone());
                    labels.push(self.labels[i].clone());
                    new
                })
            })
            .collect();
        let rows = self
            .rows
            .iter()
            .map(|old| old.and_then(|i| mapping[i]))
            .collect();
        Some(Cow::Owned(Self {
            keys,
            labels,
            rows,
            calendar: self.calendar,
        }))
    }
}

pub(super) type EntityRows = BTreeMap<Vec<VKey>, Vec<usize>>;

pub(super) fn groups(
    table: &TypedTable,
    grain: &[usize],
    deadline: Deadline,
) -> Option<EntityRows> {
    let mut groups = BTreeMap::<_, Vec<usize>>::new();
    for row in 0..table.n {
        if row % 1024 == 0 && deadline.exceeded() {
            return None;
        }
        if let Some(entity) = grain
            .iter()
            .map(|&i| key(&table.cols[i], row))
            .collect::<Option<Vec<_>>>()
        {
            groups.entry(entity).or_default().push(row);
        }
    }
    Some(groups)
}

#[derive(Default)]
pub(super) struct Omitted {
    pub incomplete: usize,
    pub repeated: usize,
}

pub(super) fn curve(
    rows: &[usize],
    measure: &TypedCol,
    bins: &[Option<usize>],
    n_periods: usize,
    aggregation: Option<TrajectoryAggregation>,
    omitted: &mut Omitted,
) -> Option<Vec<f64>> {
    if rows.len() < n_periods {
        omitted.incomplete += 1;
        return None;
    }
    let mut cells = vec![Vec::new(); n_periods];
    for &row in rows {
        if let (Some(period), Some(value)) =
            (bins[row], measure.numeric_at(row).filter(|x| x.is_finite()))
        {
            cells[period].push(value);
        }
    }
    if aggregation.is_none() && cells.iter().any(|cell| cell.len() > 1) {
        omitted.repeated += 1;
        return None;
    }
    let values = cells
        .into_iter()
        .map(|mut cell| {
            if cell.len() == 1 {
                return cell.first().copied();
            }
            let aggregation = aggregation?;
            if cell.is_empty() {
                return None;
            }
            // Sorting keeps aggregation reproducible after an input-row shuffle.
            cell.sort_unstable_by(f64::total_cmp);
            let scale = cell.iter().map(|v| v.abs()).fold(0.0, f64::max);
            if scale == 0.0 {
                return Some(0.0);
            }
            let sum: f64 = cell.iter().map(|v| v / scale).sum();
            let value = match aggregation {
                TrajectoryAggregation::Sum => sum * scale,
                TrajectoryAggregation::Mean => (sum / cell.len() as f64) * scale,
            };
            value.is_finite().then_some(value)
        })
        .collect::<Option<Vec<_>>>();
    if values.is_none() {
        omitted.incomplete += 1;
    }
    values
}

pub(super) fn stable(col: &TypedCol, rows: &[usize]) -> Option<VKey> {
    let mut values = rows.iter().filter_map(|&row| key(col, row));
    let first = values.next()?;
    values.all(|value| value == first).then_some(first)
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub(super) enum Condition {
    In { column: String, values: Vec<Value> },
    Le { column: String, value: Value },
    Gt { column: String, value: Value },
}

impl Condition {
    pub fn column(&self) -> &str {
        match self {
            Self::In { column, .. } | Self::Le { column, .. } | Self::Gt { column, .. } => column,
        }
    }

    pub fn matches(&self, value: &VKey) -> bool {
        match self {
            Self::In { values, .. } => values.contains(&key_json(value)),
            Self::Le { value: cutoff, .. } => {
                number_order(value, cutoff).is_some_and(Ordering::is_le)
            }
            Self::Gt { value: cutoff, .. } => {
                number_order(value, cutoff).is_some_and(Ordering::is_gt)
            }
        }
    }

    pub fn text(&self) -> String {
        match self {
            Self::In { column, values } if values.len() == 1 => format!("{column} = {}", values[0]),
            Self::In { column, values } => format!(
                "{column} in {{{}}}",
                values
                    .iter()
                    .map(Value::to_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Self::Le { column, value } => format!("{column} ≤ {value}"),
            Self::Gt { column, value } => format!("{column} > {value}"),
        }
    }
}

fn number_order(value: &VKey, cutoff: &Value) -> Option<Ordering> {
    match value {
        VKey::I(value) => Some(value.cmp(&cutoff.as_i64()?)),
        VKey::U(value) => Some(value.cmp(&cutoff.as_u64()?)),
        VKey::F(bits) => f64::from_bits(*bits).partial_cmp(&cutoff.as_f64()?),
        VKey::D(value, scale) => {
            let bound = cutoff.as_str()?;
            let (whole, fraction) = bound.split_once('.').unwrap_or((bound, ""));
            if fraction.len() != *scale {
                return None;
            }
            let integer = format!("{whole}{fraction}").parse::<i128>().ok()?;
            Some(value.cmp(&integer))
        }
        _ => None,
    }
}

/// Replay membership on complete trajectories from the supplied panel.
pub fn matching_rows(table: &TypedTable, definition: &Value) -> Result<Vec<usize>, String> {
    let decode = |name: &str| {
        definition
            .get(name)
            .cloned()
            .ok_or_else(|| format!("missing trajectory definition field {name}"))
    };
    let resolve = |name: &str| {
        table
            .names
            .iter()
            .position(|col| col == name)
            .ok_or_else(|| format!("trajectory replay requires column {name:?}"))
    };
    let axis = decode("axis")?;
    let axis = resolve(axis.as_str().ok_or("invalid trajectory axis")?)?;
    let measure = decode("measure")?;
    let measure = resolve(measure.as_str().ok_or("invalid trajectory measure")?)?;
    let grains: Vec<String> =
        serde_json::from_value(decode("entity_grain")?).map_err(|e| e.to_string())?;
    let grain = grains
        .iter()
        .map(|name| resolve(name))
        .collect::<Result<Vec<_>, _>>()?;
    let aggregation = serde_json::from_value(decode("aggregation")?).map_err(|e| e.to_string())?;
    let rule: Vec<Condition> =
        serde_json::from_value(decode("rule")?).map_err(|e| e.to_string())?;
    let rule = rule
        .iter()
        .map(|cond| Ok((cond, resolve(cond.column())?)))
        .collect::<Result<Vec<_>, String>>()?;
    let periods: Vec<String> =
        serde_json::from_value(decode("axis_values")?).map_err(|e| e.to_string())?;
    let index: BTreeMap<_, _> = periods
        .iter()
        .enumerate()
        .map(|(i, v)| (v.as_str(), i))
        .collect();
    let bins = (0..table.n)
        .map(|row| {
            let v = key(&table.cols[axis], row)?;
            index.get(period_token(&v).as_str()).copied()
        })
        .collect::<Vec<_>>();
    let mut selected = BTreeSet::new();
    let mut omitted = Omitted::default();
    for rows in groups(table, &grain, Deadline::none())
        .expect("no replay deadline")
        .values()
    {
        if rule
            .iter()
            .all(|(cond, col)| stable(&table.cols[*col], rows).is_some_and(|v| cond.matches(&v)))
            && curve(
                rows,
                &table.cols[measure],
                &bins,
                periods.len(),
                aggregation,
                &mut omitted,
            )
            .is_some()
        {
            selected.extend(rows.iter().copied().filter(|&row| {
                bins[row].is_some()
                    && table.cols[measure]
                        .numeric_at(row)
                        .is_some_and(f64::is_finite)
            }));
        }
    }
    Ok(selected.into_iter().collect())
}
