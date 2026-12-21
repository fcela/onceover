//! onceover-mines: the model-based and statistical mining passes —
//! predictability screening (in-house histogram GBM), Kohavi decision
//! tables, PRISM rules, pairwise dependence (Pearson/Spearman/Chatterjee
//! ξ), local linear regimes, nominal associations, arithmetic identities,
//! and date/sequence intelligence.

pub mod association;
pub mod axisbreaks;
pub mod breaks;
pub mod changeforest;
pub mod circular;
pub mod contrast;
pub mod dates;
pub mod deadline;
pub mod dep;
pub mod disc;
pub mod distribution_slices;
pub mod drift;
pub mod dtable;
pub mod encode;
pub mod expectations;
pub mod fan_spread;
pub mod fingerprints;
mod fingerprints_drift;
mod fingerprints_peers;
pub mod followup;
pub mod gbm;
pub mod group_confounding;
pub mod hotspots;
pub mod hstat;
pub mod ident;
pub mod joint_tails;
pub mod leakage;
pub mod levels;
pub mod missingness;
pub mod modelfail;
pub mod nonresponse;
pub mod outcome;
pub mod outcome_selection;
pub mod panels;
pub mod partition_scagnostics;
pub mod partitions;
pub mod periods;
pub mod prevalent_spells;
pub mod prism;
pub mod reclassification;
pub mod regimes;
pub mod rows;
mod screen;
mod seasonal;
pub mod series;
pub mod shape_questions;
pub mod shapes;
pub mod shared_trend;
pub mod simpson;
pub mod slices;
pub mod slope_stability;
pub mod surprises;
pub mod tail_index;
pub mod targets;
pub mod trajectory_slices;
pub mod views;
pub mod within_entity;
pub use targets::TargetProfile;
pub use views::{views_pass, ViewsConfig, ViewsOutcome};

pub use association::{association_rules, pair_associations, AssociationConfig};
pub use axisbreaks::{
    declared_ordered_axis_usable, profile_ordered_axis, AxisBatteryConfig, AxisBatteryOutcome,
    AxisBatteryStatus,
};
pub use breaks::{profile_breaks, BreaksConfig};
pub use changeforest::{
    changeforest_pass, ChangeforestConfig, ChangeforestInput, ChangeforestOutcome,
    ChangeforestStatus,
};
pub use contrast::{group_contrast, ContrastOutcome};
pub use dates::{analyze_temporal, DatesOutcome};
pub use deadline::Deadline;
pub use dep::PairDep;
pub use disc::{profile_discontinuities, DiscConfig, DiscOutcome};
pub use drift::{profile_drift, DriftConfig};
pub use dtable::{decision_tables, DtableConfig};
pub use encode::{encode, EncodeConfig, EncodedMatrix};
pub use fingerprints::{entity_fingerprints, FingerprintInput};
pub use fingerprints_drift::FingerprintPeriods;
pub use followup::incomplete_followup;
pub use gbm::{
    screen as screen_predictability, screen_missing_indicator, IndicatorScreen, ModelBasis,
    ScreenConfig, ScreenOutcome, TargetResult,
};
pub use hotspots::{hotspots, HotspotConfig, HotspotsOutcome, WeightSeries};
pub use hstat::{profile_interactions, HConfig};
pub use ident::identities;
pub use ident::multiterm_identities;
pub use leakage::{determining_columns, screen_leakage, screen_leakage_with_entity};
pub use levels::{profile_level_contrasts, LevelContrastInput, LevelsOutcome};
pub use missingness::{profile_missingness, MissingnessAxis};
pub use modelfail::{screen_model_failures, ModelFailureConfig};
pub use nonresponse::observed_by_flag;
pub use outcome::{
    event_label_of, outcome_account, outcome_contrasts, target_event_label,
    target_event_label_with_role, OutcomeDecl,
};
pub use panels::{panel_concentration, panel_dynamics, panel_flags, PanelInput};
pub use partitions::{ordered_partitions, PartitionsConfig, PartitionsOutcome, PartitionsStatus};
pub use periods::{period_associations, PeriodsOutcome, PeriodsStatus};
pub use prism::{prism_rules, PrismConfig};
pub use regimes::{profile_regimes, RegimesConfig};
pub use rows::profile_row_consistency;
pub use series::{profile_series, SeriesInput};
pub use shapes::{
    profile_target_shapes, shape_diagnostics, ShapeDiagnostics, ShapesConfig, ShapesOutcome,
};
pub use slices::{profile_slice_shifts, SliceConfig, SliceOutcome, SliceStatus};
pub use surprises::{profile_surprises, SurpriseConfig, SurpriseOutcome};
pub use within_entity::within_entity;

/// Compact float display (for class labels).
pub fn fmt_float(v: f64) -> String {
    let v = if v == 0.0 { 0.0 } else { v };
    if v == v.trunc() && v.abs() < 1e15 {
        format!("{}", v as i64)
    } else {
        let s = format!("{:.6}", v);
        let trimmed = s.trim_end_matches('0').trim_end_matches('.');
        if trimmed == "-0" {
            "0".to_string()
        } else {
            trimmed.to_string()
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn positional_rows_deterministic_and_bounded() {
        assert_eq!(onceover_core::positional_rows(10, 100).len(), 10);
        let s = onceover_core::positional_rows(1_000_000, 20_000);
        assert!(s.len() <= 20_000);
        assert!(s.windows(2).all(|w| w[0] < w[1]));
        assert_eq!(s, onceover_core::positional_rows(1_000_000, 20_000));
    }
}
