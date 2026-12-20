use super::*;
use serde_json::json;

fn evidence(id: &str) -> Evidence {
    Evidence::new(
        Method::new(id, "test_method", "test"),
        EvidenceBasis::Measured,
        BTreeMap::from([
            ("conditional_rate".into(), json!(0.95)),
            ("baseline_rate".into(), json!(0.3)),
            ("joint_count".into(), json!(95)),
            ("n".into(), json!(100)),
        ]),
    )
}
fn rule(id: &str, condition: Predicate, outcome: Predicate) -> Finding {
    Finding::from_statement(
        Category::ConditionalRules,
        Some("if_then".into()),
        Subject::default(),
        Specification::default(),
        "conditional statement".into(),
        evidence(id),
        0.5,
        None,
    )
    .with_rule(vec![condition], outcome)
}

fn fd_finding(detector_score: f64) -> Finding {
    Finding::new(
        Pattern::FunctionalDependency,
        BTreeMap::from([
            ("lhs".into(), json!(["order_id"])),
            ("rhs".into(), json!("region")),
        ]),
        "order_id → region".into(),
        EvidenceBasis::Measured,
        detector_score,
        BTreeMap::from([
            ("violations".into(), json!(0)),
            ("n_used".into(), json!(100)),
        ]),
        None,
        Method::new("functional_dependencies", "value_mapping", "test"),
    )
}

fn key_finding(duplicates: Option<u64>) -> Finding {
    let mut metrics = BTreeMap::from([("distinct".into(), json!(100)), ("n".into(), json!(100))]);
    if let Some(d) = duplicates {
        metrics.insert("duplicates".into(), json!(d));
    }
    Finding::new(
        Pattern::Uniqueness,
        BTreeMap::from([("column".into(), json!("order_id"))]),
        "order_id uniquely identifies rows".into(),
        EvidenceBasis::Measured,
        0.95,
        metrics,
        None,
        Method::new("keys", "uniqueness", "test"),
    )
}

#[test]
fn detector_score_is_preserved_and_blended() {
    let selected = finalize_ledger(vec![fd_finding(0.85)]);
    assert_eq!(selected.len(), 1);
    let f = &selected[0];
    assert_eq!(f.detector_interestingness, Some(0.85));
    // Ledger evidence score for this finding is 0.9214; the selection
    // score is the mean of the detector's 0.85 and that value.
    assert!(
        (f.interestingness - 0.8857).abs() < 0.001,
        "{}",
        f.interestingness
    );
    assert!(!f.metrics().contains_key("triviality"));
}

#[test]
fn fd_implied_by_exact_key_is_demoted_and_tagged() {
    let selected = finalize_ledger(vec![key_finding(None), fd_finding(0.85)]);
    let fd = selected
        .iter()
        .find(|f| f.category == Category::Dependencies)
        .unwrap();
    assert_eq!(fd.detector_interestingness, Some(0.85));
    // Same blend as the untriggered case, multiplied by 0.6.
    assert!(
        (fd.interestingness - 0.5314).abs() < 0.001,
        "{}",
        fd.interestingness
    );
    assert_eq!(fd.metrics()["triviality"], json!("implied_by_unique_key"));
    assert_eq!(fd.metrics()["triviality_factor"], json!(0.6));
    let key = selected
        .iter()
        .find(|f| f.category == Category::Uniqueness)
        .unwrap();
    assert!(!key.metrics().contains_key("triviality"));
}

#[test]
fn producer_declared_demotion_is_applied_and_consolidated() {
    let mut fd = fd_finding(0.85);
    fd.evidence[0]
        .metrics
        .insert("triviality".into(), json!("declared_reason"));
    fd.evidence[0]
        .metrics
        .insert("triviality_factor".into(), json!(0.6));
    let selected = finalize_ledger(vec![fd]);
    let f = &selected[0];
    // Same blend as the untriggered case, multiplied by the declared 0.6.
    assert!(
        (f.interestingness - 0.5314).abs() < 0.001,
        "{}",
        f.interestingness
    );
    assert_eq!(f.metrics()["triviality"], json!("declared_reason"));
    assert_eq!(f.metrics()["triviality_factor"], json!(0.6));
}

#[test]
fn declared_and_key_implied_demotions_multiply() {
    let mut fd = fd_finding(0.85);
    fd.evidence[0]
        .metrics
        .insert("triviality".into(), json!("declared_reason"));
    fd.evidence[0]
        .metrics
        .insert("triviality_factor".into(), json!(0.6));
    let selected = finalize_ledger(vec![key_finding(None), fd]);
    let fd = selected
        .iter()
        .find(|f| f.category == Category::Dependencies)
        .unwrap();
    // 0.8857 blend x 0.6 declared x 0.6 key-implied.
    assert!(
        (fd.interestingness - 0.3189).abs() < 0.001,
        "{}",
        fd.interestingness
    );
    assert_eq!(
        fd.metrics()["triviality"],
        json!("declared_reason+implied_by_unique_key")
    );
    assert_eq!(fd.metrics()["triviality_factor"], json!(0.36));
}

#[test]
fn dirty_key_does_not_imply_fd() {
    let selected = finalize_ledger(vec![key_finding(Some(3)), fd_finding(0.85)]);
    let fd = selected
        .iter()
        .find(|f| f.category == Category::Dependencies)
        .unwrap();
    assert!(
        (fd.interestingness - 0.8857).abs() < 0.001,
        "{}",
        fd.interestingness
    );
    assert!(!fd.metrics().contains_key("triviality"));
}

#[test]
fn equivalent_rules_merge_evidence_without_pooling_counts() {
    let a = rule(
        "prism",
        Predicate::equal("segment", json!("premium")),
        Predicate::equal("shipping", json!("expedite")),
    );
    let mut b = a.clone();
    b.evidence[0] = evidence("association_rules");
    b.evidence[0].scope.sampling = Sampling::Sample;
    b.evidence[0]
        .metrics
        .insert("joint_count".into(), json!(80));
    let selected = finalize_ledger(vec![a, b]);
    assert_eq!(selected.len(), 1);
    assert_eq!(selected[0].evidence.len(), 2);
    assert_eq!(selected[0].detectors().len(), 2);
    assert!(selected[0]
        .evidence
        .iter()
        .any(|e| e.metrics["joint_count"] == json!(80)));
    assert!(selected[0]
        .evidence
        .iter()
        .any(|e| e.metrics["joint_count"] == json!(95)));
}

#[test]
fn different_directions_conditions_types_and_domains_stay_distinct() {
    let a = rule(
        "a",
        Predicate::equal("x", json!("1")),
        Predicate::equal("y", json!(true)),
    );
    let b = rule(
        "b",
        Predicate::equal("y", json!(true)),
        Predicate::equal("x", json!("1")),
    );
    let c = rule(
        "c",
        Predicate::equal("x", json!(1)),
        Predicate::equal("y", json!(true)),
    );
    let d = rule(
        "d",
        Predicate {
            column: "x".into(),
            operator: Operator::Gt,
            value: json!(1),
            transform: None,
        },
        Predicate::equal("y", json!(true)),
    );
    assert_eq!(
        select_findings(
            vec![a, b, c, d],
            &SelectionPolicy {
                rules_per_outcome: 10,
                ..Default::default()
            }
        )
        .len(),
        4
    );
}

#[test]
fn canonical_predicate_order_and_ids_do_not_depend_on_rank_or_method() {
    let mut a = rule(
        "a",
        Predicate::equal("x", json!(1)),
        Predicate::equal("y", json!("yes")),
    );
    a = a.with_rule(
        vec![
            Predicate::equal("x", json!(1)),
            Predicate::equal("z", json!(2)),
        ],
        Predicate::equal("y", json!("yes")),
    );
    let mut b = a.clone();
    b.specification.conditions.reverse();
    b.evidence[0].method.detector = "b".into();
    let left = finalize_ledger(vec![a.clone()]);
    let merged = finalize_ledger(vec![b, a]);
    assert_eq!(left[0].id, merged[0].id);
    assert_eq!(merged.len(), 1);
}

#[test]
fn rule_limits_apply_to_statements_across_methods() {
    let rules = (0..6)
        .map(|i| {
            rule(
                if i % 2 == 0 { "one" } else { "two" },
                Predicate::equal("x", json!(i)),
                Predicate::equal("y", json!("yes")),
            )
        })
        .collect();
    let selected = select_findings(
        rules,
        &SelectionPolicy {
            max_rules: 1,
            ..Default::default()
        },
    );
    assert_eq!(selected.len(), 1);
}

#[test]
fn connected_groups_do_not_add_redundancy_findings() {
    let a = Finding::from_statement(
        Category::Associations,
        Some("statistical".into()),
        Subject::columns(["a".into(), "b".into()]),
        Specification::default(),
        "association".into(),
        evidence("measure"),
        0.5,
        None,
    );
    let b = Finding::from_statement(
        Category::Dependencies,
        Some("predictive".into()),
        Subject::dependency(vec!["b".into()], "c".into()),
        Specification::default(),
        "prediction".into(),
        evidence("model"),
        0.5,
        None,
    );
    let findings = finalize_ledger(vec![a, b]);
    let groups = group_findings(&findings);
    assert_eq!(findings.len(), 2);
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].columns, ["a", "b", "c"]);
    assert_eq!(groups[0].finding_ids.len(), 2);
}

#[test]
fn sampling_estimation_and_validation_are_independent_fields() {
    let mut e = evidence("model");
    e.basis = EvidenceBasis::Estimated;
    e.scope.sampling = Sampling::Full;
    e.validation = Validation {
        method: "cross_validation".into(),
        folds: Some(5),
        used_for_selection: true,
        ..Default::default()
    };
    let js = serde_json::to_value(&e).unwrap();
    assert_eq!(js["basis"], "estimated");
    assert_eq!(js["scope"]["sampling"], "full");
    assert_eq!(js["validation"]["method"], "cross_validation");
}

#[test]
fn markdown_cells_escape_pipes_backslashes_and_newlines() {
    assert_eq!(md_cell("a|b"), "a\\|b");
    assert_eq!(md_cell("a\\b"), "a\\\\b");
    assert_eq!(md_cell("line\nbreak"), "line<br>break");
    assert_eq!(md_cell("line\r\nbreak"), "line <br>break");
}

#[test]
fn markdown_places_evidence_and_result_tables_beside_findings() {
    let mut finding = rule(
        "detector",
        Predicate::equal("segment", json!("premium")),
        Predicate::equal("shipping", json!("expedite")),
    );
    finding.evidence[0].metrics.insert(
        "periods".into(),
        json!([
            {"label": "2020", "n": 200, "pearson": 1.0},
            {"label": "2021", "n": 200, "pearson": -1.0},
        ]),
    );
    let findings = finalize_ledger(vec![finding]);
    let report = ProfileReport {
        schema_version: SCHEMA_VERSION.into(),
        frame: None,
        source: None,
        overview: Overview {
            n_rows: 100,
            n_columns: 2,
            headline: "test".into(),
            dtype_counts: BTreeMap::new(),
            role_counts: BTreeMap::new(),
            top_findings: vec![],
        },
        columns: BTreeMap::new(),
        groups: group_findings(&findings),
        findings,
        grouped_findings: vec![],
        selection: Default::default(),
        coverage: BTreeMap::new(),
        associations: Vec::new(),
    };
    let md = report.to_markdown();
    let claim_at = md.find("conditional statement").unwrap();
    let evidence_at = md
        .find("- evidence: detector (test_method), direct_comparison, 100 rows evaluated")
        .unwrap();
    assert!(claim_at < evidence_at, "{md}");
    assert!(
        md.contains("metrics: baseline_rate=0.3, conditional_rate=0.95, joint_count=95, n=100"),
        "{md}"
    );
    assert!(md.contains("| label | n | pearson |"), "{md}");
    assert!(md.contains("| 2021 | 200 | -1 |"), "{md}");
}

#[test]
fn report_schema_roundtrips_and_renders() {
    let finding = rule(
        "detector",
        Predicate::equal("segment", json!("premium")),
        Predicate::equal("shipping", json!("expedite")),
    );
    let findings = finalize_ledger(vec![finding]);
    let report = ProfileReport {
        schema_version: SCHEMA_VERSION.into(),
        frame: None,
        source: None,
        overview: Overview {
            n_rows: 100,
            n_columns: 2,
            headline: "test".into(),
            dtype_counts: BTreeMap::new(),
            role_counts: BTreeMap::new(),
            top_findings: vec![],
        },
        columns: BTreeMap::new(),
        groups: group_findings(&findings),
        findings,
        grouped_findings: vec![],
        selection: Default::default(),
        coverage: BTreeMap::new(),
        associations: Vec::new(),
    };
    let back: ProfileReport = serde_json::from_str(&report.to_json()).unwrap();
    assert_eq!(back, report);
    let js = serde_json::to_value(&report).unwrap();
    let f = &js["findings"][0];
    assert_eq!(f["category"], "conditional_rules");
    assert_eq!(f["type"], "if_then");
    assert!(f.get("kind").is_none());
    assert!(f.get("confidence").is_none());
    assert!(f["evidence"].is_array());
    assert!(report.to_markdown().contains("conditional_rules"));
}

#[test]
fn ordered_partition_finding_validates_and_survives_selection() {
    // Regression: the Changes validation allowlist is a hard-coded
    // set of type strings; a new Changes type that is missing from
    // it is silently dropped by selection.
    let finding = Finding::new(
        Pattern::OrderedPartition,
        BTreeMap::from([
            ("y".into(), json!("nv_unemployment_rate")),
            ("time_column".into(), json!("date")),
            ("model".into(), json!("level + linear trend")),
        ]),
        "nv_unemployment_rate follows 3 level+trend regimes along date".into(),
        EvidenceBasis::Measured,
        0.8,
        BTreeMap::from([
            ("response".into(), json!("nv_unemployment_rate")),
            ("relative_gain".into(), json!(0.62)),
            ("n".into(), json!(609)),
        ]),
        None,
        Method::new("ordered_partitions", "mob_level_trend", "test"),
    );
    assert_eq!(finding.finding_type.as_deref(), Some("ordered_partition"));
    assert_eq!(finding.category, Category::Changes);
    assert!(finding.validate().is_ok(), "{:?}", finding.validate());
    let selected = finalize_ledger(vec![finding]);
    assert_eq!(selected.len(), 1);
    assert_eq!(
        selected[0].finding_type.as_deref(),
        Some("ordered_partition")
    );
}

#[test]
fn facets_derive_the_stated_category_for_every_pattern() {
    // The pattern-to-category table survives as a test expectation,
    // not as a second mechanism: a finding's category is derived
    // from its facets (Facets::derive_category) with the pattern's
    // names_target flag, under the canonical construction
    // Finding::new uses (empty metrics, empty specification,
    // two-column subject).
    use crate::finding::Pattern::*;
    let expected: &[(Pattern, Category)] = &[
        (MissingValues, Category::Missingness),
        (SentinelValues, Category::Missingness),
        (PredictableMissingness, Category::Missingness),
        (IncompleteFollowup, Category::Missingness),
        (ValueConcentration, Category::Concentration),
        (ModalShare, Category::Concentration),
        (SpikeCells, Category::Concentration),
        (Hotspot, Category::Concentration),
        (OutcomeDistribution, Category::Concentration),
        (ConcentrationOverTime, Category::Concentration),
        (OutlierEntity, Category::Concentration),
        (EntitySpecialists, Category::Concentration),
        (EntityGroups, Category::Associations),
        (EntityContinuum, Category::Associations),
        (EntityMisfits, Category::Anomalies),
        (CategoricalRole, Category::ColumnRoles),
        (IdentifierRole, Category::ColumnRoles),
        (LongFormat, Category::ColumnRoles),
        (DuplicateEncoding, Category::ColumnRoles),
        (Uniqueness, Category::Uniqueness),
        (Duplicates, Category::Duplicates),
        (NearDuplicateRows, Category::Duplicates),
        (FormatVariation, Category::Formats),
        (Heaping, Category::Formats),
        (DigitPreference, Category::Formats),
        (BenfordDeviation, Category::Formats),
        (BoundaryMass, Category::Formats),
        (ContentAnomaly, Category::Formats),
        (FunctionalDependency, Category::Dependencies),
        (AffineDependency, Category::Dependencies),
        (ArithmeticIdentity, Category::Dependencies),
        (PredictiveDependency, Category::Dependencies),
        (PiecewiseDependency, Category::Dependencies),
        (LeakageSignature, Category::Dependencies),
        (OrderConstraint, Category::Dependencies),
        (OrderViolation, Category::Dependencies),
        (ModelFailure, Category::Dependencies),
        (OutcomeContrast, Category::Dependencies),
        (ConditionalRule, Category::ConditionalRules),
        (StatisticalAssociation, Category::Associations),
        (PeriodAssociation, Category::Associations),
        (GroupContrast, Category::Associations),
        (ConditionedAssociation, Category::Associations),
        (PartitionedShape, Category::Associations),
        (LevelContrast, Category::Associations),
        (SliceShift, Category::Associations),
        (TrajectorySlice, Category::Associations),
        (AxisShape, Category::Associations),
        (Gap, Category::Gaps),
        (SequenceGap, Category::Gaps),
        (MissingCombinations, Category::Gaps),
        (PartialPeriod, Category::Gaps),
        (RowInconsistency, Category::Anomalies),
        (IntervalVariation, Category::Anomalies),
        (ExtremeValue, Category::Anomalies),
        (CategoricalOutlier, Category::Anomalies),
        (ColumnOrdering, Category::Ordering),
        (ResidualShift, Category::Changes),
        (LevelShift, Category::Changes),
        (TrendChange, Category::Changes),
        (VarianceChange, Category::Changes),
        (TransientExcursion, Category::Changes),
        (StepDiscontinuity, Category::Changes),
        (DistributionShift, Category::Changes),
        (DistributionChange, Category::Changes),
        (SlopeBreak, Category::Changes),
        (RegimeContrast, Category::Changes),
        (SpikeContrast, Category::Changes),
        (OrderedPartition, Category::Changes),
        (SeriesStructure, Category::Changes),
        (OneWayFlag, Category::Changes),
        (EntryBlock, Category::Changes),
        (ExitBlock, Category::Changes),
        (FirstActivity, Category::Changes),
    ];
    assert_eq!(expected.len(), Pattern::ALL.len());
    for (pattern, category) in expected {
        let facets = Facets::for_pattern(
            *pattern,
            &Specification::default(),
            &Details::new(),
            &Subject::columns(vec!["a".to_string(), "b".to_string()]),
        );
        assert_eq!(
            facets.derive_category(pattern.names_target()),
            *category,
            "pattern {pattern:?}"
        );
    }
}

#[test]
fn conditional_rule_and_dependency_differ_only_in_conditionality() {
    let subject = Subject::columns(["a".to_string(), "b".to_string()]);
    let fd = Facets::for_pattern(
        Pattern::FunctionalDependency,
        &Specification::default(),
        &Details::new(),
        &subject,
    );
    let rule = Facets::for_pattern(
        Pattern::ConditionalRule,
        &Specification::default(),
        &Details::new(),
        &subject,
    );
    assert_eq!(fd.scope, rule.scope);
    assert_eq!(fd.object, rule.object);
    assert_eq!(fd.support, rule.support);
    assert_eq!(fd.temporality, rule.temporality);
    assert_eq!(fd.status, rule.status);
    assert_ne!(fd.conditionality, rule.conditionality);
}

fn fd_on(lhs: &str, rhs: &str, detector_score: f64) -> Finding {
    Finding::new(
        Pattern::FunctionalDependency,
        BTreeMap::from([("lhs".into(), json!([lhs])), ("rhs".into(), json!(rhs))]),
        format!("{lhs} → {rhs}"),
        EvidenceBasis::Measured,
        detector_score,
        BTreeMap::from([
            ("violations".into(), json!(0)),
            ("n_used".into(), json!(100)),
        ]),
        None,
        Method::new("functional_dependencies", "value_mapping", "test"),
    )
}

#[test]
fn per_detector_cap_limits_and_counts_statements() {
    // Four distinct functional dependencies plus one key finding;
    // a cap of 2 on functional_dependencies selects the two
    // highest-ranked and counts the other two as capped. The key
    // finding's detector is uncapped and is always selected.
    let findings = vec![
        fd_on("a", "w", 0.95),
        fd_on("b", "x", 0.90),
        fd_on("c", "y", 0.85),
        fd_on("d", "z", 0.80),
        key_finding(None),
    ];
    let policy = SelectionPolicy {
        max_findings_per_detector: BTreeMap::from([("functional_dependencies".to_string(), 2)]),
        ..Default::default()
    };
    let outcome = select_findings_counted(findings, &policy);
    assert_eq!(outcome.selected.len(), 3);
    assert_eq!(
        outcome
            .selected
            .iter()
            .filter(|f| f.category == Category::Dependencies)
            .count(),
        2
    );
    assert_eq!(outcome.capped.get("functional_dependencies"), Some(&2));
    assert_eq!(outcome.capped.len(), 1);
}

#[test]
fn per_detector_cap_is_disclosed_when_the_global_cap_fills_first() {
    // The two strongest FDs fill the per-detector cap; two key
    // findings then fill the global cap before the remaining FDs
    // are reached. The unreached FDs are past the per-detector
    // cap and not selected, so the cap count must still disclose
    // them: whether the disclosure appears cannot depend on where
    // other detectors' findings rank.
    let key_on = |column: &str| {
        Finding::new(
            Pattern::Uniqueness,
            BTreeMap::from([("column".into(), json!(column))]),
            format!("{column} uniquely identifies rows"),
            EvidenceBasis::Measured,
            0.95,
            BTreeMap::from([("distinct".into(), json!(100)), ("n".into(), json!(100))]),
            None,
            Method::new("keys", "uniqueness", "test"),
        )
    };
    let findings = vec![
        fd_on("a", "w", 0.99),
        fd_on("b", "x", 0.98),
        key_on("k1"),
        key_on("k2"),
        fd_on("c", "y", 0.85),
        fd_on("d", "z", 0.80),
    ];
    let policy = SelectionPolicy {
        max_findings: 4,
        max_findings_per_detector: BTreeMap::from([("functional_dependencies".to_string(), 2)]),
        ..Default::default()
    };
    let outcome = select_findings_counted(findings, &policy);
    assert_eq!(outcome.selected.len(), 4);
    assert_eq!(outcome.capped.get("functional_dependencies"), Some(&2));

    // The fill case: the global cap fills while the detector is
    // still below its own cap. Of the two unreached FDs, the
    // first would have filled the cap and only the second is
    // past it.
    let key_on = |column: &str| {
        Finding::new(
            Pattern::Uniqueness,
            BTreeMap::from([("column".into(), json!(column))]),
            format!("{column} uniquely identifies rows"),
            EvidenceBasis::Measured,
            0.95,
            BTreeMap::from([("distinct".into(), json!(100)), ("n".into(), json!(100))]),
            None,
            Method::new("keys", "uniqueness", "test"),
        )
    };
    let findings = vec![
        fd_on("a", "w", 0.99),
        key_on("k1"),
        key_on("k2"),
        key_on("k3"),
        fd_on("b", "x", 0.90),
        fd_on("c", "y", 0.85),
    ];
    let outcome = select_findings_counted(findings, &policy);
    assert_eq!(outcome.selected.len(), 4);
    assert_eq!(outcome.capped.get("functional_dependencies"), Some(&1));
}

fn exact_fd(lhs: &[&str], rhs: &str, score: f64) -> Finding {
    fd_with_violations(lhs, rhs, score, 0)
}

fn fd_with_violations(lhs: &[&str], rhs: &str, score: f64, violations: u64) -> Finding {
    let mut subject = Subject {
        columns: lhs
            .iter()
            .map(|s| s.to_string())
            .chain([rhs.to_string()])
            .collect(),
        inputs: lhs.iter().map(|s| s.to_string()).collect(),
        target: Some(rhs.to_string()),
        unit: None,
    };
    subject.canonicalize();
    Finding::from_statement(
        Category::Dependencies,
        Some("functional".into()),
        subject,
        Specification {
            form: Some("value_mapping".into()),
            ..Default::default()
        },
        format!("{} determines {}", lhs.join(", "), rhs),
        Evidence::new(
            Method::new("functional_dependencies", "value_mapping", "test"),
            EvidenceBasis::Measured,
            BTreeMap::from([
                ("violations".into(), json!(violations)),
                ("n_used".into(), json!(100)),
            ]),
        ),
        score,
        None,
    )
}

fn bijection(a: &str, b: &str, score: f64) -> Finding {
    let mut subject = Subject {
        columns: vec![a.to_string(), b.to_string()],
        ..Default::default()
    };
    subject.canonicalize();
    Finding::from_statement(
        Category::ColumnRoles,
        Some("duplicate_encoding".into()),
        subject,
        Specification {
            form: Some("duplicate_encoding".into()),
            ..Default::default()
        },
        format!("{a} and {b} encode the same values"),
        Evidence::new(
            Method::new("duplicate_encodings", "duplicate_encoding", "test"),
            EvidenceBasis::Measured,
            BTreeMap::from([
                ("exact".into(), json!(true)),
                ("violations_ab".into(), json!(0)),
                ("violations_ba".into(), json!(0)),
            ]),
        ),
        score,
        None,
    )
}

fn identity(form: &str, inputs: &[&str], target: &str, score: f64) -> Finding {
    let coefficients: Vec<f64> = match form {
        "difference" => inputs
            .iter()
            .enumerate()
            .map(|(i, _)| if i == 0 { 1.0 } else { -1.0 })
            .collect(),
        _ => vec![1.0; inputs.len()],
    };
    identity_with_coefficients(form, inputs, target, score, coefficients)
}

fn identity_with_coefficients(
    form: &str,
    inputs: &[&str],
    target: &str,
    score: f64,
    coefficients: Vec<f64>,
) -> Finding {
    let mut subject = Subject {
        columns: inputs
            .iter()
            .map(|s| s.to_string())
            .chain([target.to_string()])
            .collect(),
        inputs: inputs.iter().map(|s| s.to_string()).collect(),
        target: Some(target.to_string()),
        unit: None,
    };
    subject.canonicalize();
    let claim = format!("identity over {}", subject.columns.join(", "));
    Finding::from_statement(
        Category::Dependencies,
        Some("arithmetic_identity".into()),
        subject,
        Specification {
            form: Some(form.into()),
            ..Default::default()
        },
        claim,
        Evidence::new(
            Method::new("identities", "multiterm_scan", "test"),
            EvidenceBasis::Measured,
            BTreeMap::from([
                ("violations".into(), json!(0)),
                ("form".into(), json!(form)),
                ("terms".into(), json!(inputs)),
                ("coefficients".into(), json!(coefficients)),
                ("n".into(), json!(100)),
            ]),
        ),
        score,
        None,
    )
}

#[test]
fn bijection_family_groups_both_fd_directions() {
    // The FDs outrank the encoding statement, so the family is
    // triggered by its first member; the lead is admitted there.
    // A predictive statement over the same columns is not an exact
    // restatement and is never absorbed.
    let predictive = Finding::from_statement(
        Category::Dependencies,
        Some("predictive".into()),
        Subject {
            columns: vec!["a".into(), "b".into()],
            inputs: vec!["a".into()],
            target: Some("b".into()),
            unit: None,
        },
        Specification::default(),
        "a predicts b".into(),
        Evidence::new(
            Method::new("gbm", "hist_gradient_boosting", "test"),
            EvidenceBasis::Measured,
            BTreeMap::from([("n".into(), json!(100))]),
        ),
        0.9,
        None,
    );
    let outcome = select_findings_counted(
        vec![
            exact_fd(&["a"], "b", 0.95),
            exact_fd(&["b"], "a", 0.94),
            bijection("a", "b", 0.80),
            predictive,
        ],
        &SelectionPolicy::default(),
    );
    assert_eq!(outcome.families, 1);
    assert_eq!(outcome.grouped.len(), 2);
    let lead = outcome
        .selected
        .iter()
        .find(|f| f.finding_type.as_deref() == Some("duplicate_encoding"))
        .expect("the encoding statement leads");
    assert_eq!(lead.grouped_members.len(), 2);
    for member in &outcome.grouped {
        assert_eq!(member.grouped_under.as_deref(), Some(lead.id.as_str()));
        assert!(lead.grouped_members.contains(&member.id));
        assert_eq!(member.finding_type.as_deref(), Some("functional"));
    }
    let predictive = outcome
        .selected
        .iter()
        .find(|f| f.finding_type.as_deref() == Some("predictive"))
        .expect("the prediction stays selected on its own");
    assert!(predictive.grouped_members.is_empty());
    assert_eq!(outcome.selected.len(), 2);
}

fn rollup(finer: &str, coarser: &str, score: f64) -> Finding {
    let mut subject = Subject {
        columns: vec![finer.to_string(), coarser.to_string()],
        ..Default::default()
    };
    subject.canonicalize();
    Finding::from_statement(
        Category::ColumnRoles,
        Some("duplicate_encoding".into()),
        subject,
        Specification {
            form: Some("rollup".into()),
            ..Default::default()
        },
        format!("{finer} rolls up to {coarser}"),
        Evidence::new(
            Method::new("duplicate_encodings", "rollup", "test"),
            EvidenceBasis::Measured,
            BTreeMap::from([
                ("finer".into(), json!(finer)),
                ("coarser".into(), json!(coarser)),
                ("exceptions".into(), json!(0)),
                ("n_used".into(), json!(100)),
            ]),
        ),
        score,
        None,
    )
}

fn declared_hierarchy(levels: &[&str], violations: u64, score: f64) -> Finding {
    let mut subject = Subject {
        columns: levels.iter().map(|s| s.to_string()).collect(),
        ..Default::default()
    };
    subject.canonicalize();
    Finding::from_statement(
        Category::ColumnRoles,
        Some("duplicate_encoding".into()),
        subject,
        Specification {
            form: Some("hierarchy".into()),
            ..Default::default()
        },
        format!("declared hierarchy: {}", levels.join(" -> ")),
        Evidence::new(
            Method::new("expectations", "declared_hierarchy", "test"),
            EvidenceBasis::Measured,
            BTreeMap::from([
                ("reference_source".into(), json!("declared")),
                ("violations".into(), json!(violations)),
                (
                    "hierarchy_levels".into(),
                    json!(levels.iter().map(|s| s.to_string()).collect::<Vec<_>>()),
                ),
                ("n_used".into(), json!(100)),
            ]),
        ),
        score,
        None,
    )
}

#[test]
fn hierarchy_chain_groups_pairwise_statements() {
    // unit -> team -> division -> company, stated pair by pair:
    // the adjacent FDs, two skip-level FDs, and the adjacent
    // rollups. One constructed lead states the chain; every
    // pairwise statement groups under it.
    let outcome = select_findings_counted(
        vec![
            exact_fd(&["unit"], "team", 0.95),
            exact_fd(&["team"], "division", 0.94),
            exact_fd(&["division"], "company", 0.93),
            exact_fd(&["unit"], "division", 0.92),
            exact_fd(&["unit"], "company", 0.91),
            rollup("unit", "team", 0.90),
            rollup("team", "division", 0.89),
            rollup("division", "company", 0.88),
        ],
        &SelectionPolicy::default(),
    );
    assert_eq!(outcome.families, 1);
    assert_eq!(outcome.selected.len(), 1);
    assert_eq!(outcome.grouped.len(), 8);
    let lead = &outcome.selected[0];
    assert_eq!(lead.specification.form.as_deref(), Some("hierarchy"));
    assert_eq!(
        lead.subject.columns,
        vec!["company", "division", "team", "unit"]
    );
    assert!(lead.validate().is_ok(), "{:?}", lead.validate());
    assert!(
        lead.claim
            .contains("unit → team → division → company form one hierarchy"),
        "{}",
        lead.claim
    );
    let metrics = lead.metrics();
    assert_eq!(
        metrics["hierarchy_levels"],
        json!([["unit"], ["team"], ["division"], ["company"]])
    );
    let mappings = metrics["hierarchy_mappings"].as_array().unwrap();
    assert_eq!(mappings.len(), 3);
    assert_eq!(mappings[0]["finer"], json!(["unit"]));
    assert_eq!(mappings[0]["coarser"], json!(["team"]));
    assert_eq!(mappings[0]["rows_evaluated"], json!(100));
    let relations = metrics["member_relations"].as_array().unwrap();
    assert_eq!(relations.len(), 8);
    assert_eq!(lead.grouped_members.len(), 8);
    for member in &outcome.grouped {
        assert_eq!(member.grouped_under.as_deref(), Some(lead.id.as_str()));
    }
}

#[test]
fn two_independent_chains_stay_two_families() {
    let outcome = select_findings_counted(
        vec![
            exact_fd(&["a1"], "a2", 0.95),
            exact_fd(&["a2"], "a3", 0.94),
            exact_fd(&["a3"], "a4", 0.93),
            exact_fd(&["b1"], "b2", 0.92),
            exact_fd(&["b2"], "b3", 0.91),
            exact_fd(&["b3"], "b4", 0.90),
        ],
        &SelectionPolicy::default(),
    );
    assert_eq!(outcome.families, 2);
    assert_eq!(outcome.selected.len(), 2);
    assert_eq!(outcome.grouped.len(), 6);
    for lead in &outcome.selected {
        assert_eq!(lead.specification.form.as_deref(), Some("hierarchy"));
    }
}

#[test]
fn branching_structure_is_not_a_chain() {
    // a and b both roll up to c, and c determines d: a and b are
    // incomparable, so the component is a merge, not a chain, and
    // no statement is grouped.
    let outcome = select_findings_counted(
        vec![
            exact_fd(&["a"], "c", 0.95),
            exact_fd(&["b"], "c", 0.94),
            exact_fd(&["c"], "d", 0.93),
        ],
        &SelectionPolicy::default(),
    );
    assert_eq!(outcome.families, 0);
    assert!(outcome.grouped.is_empty());
    assert_eq!(outcome.selected.len(), 3);
}

#[test]
fn equivalence_class_inside_a_chain_is_one_level() {
    // a and b determine each other (one level stated twice), then
    // b -> c -> d: the chain's first level is the class {a, b}.
    let outcome = select_findings_counted(
        vec![
            exact_fd(&["a"], "b", 0.95),
            exact_fd(&["b"], "a", 0.94),
            exact_fd(&["b"], "c", 0.93),
            exact_fd(&["c"], "d", 0.92),
        ],
        &SelectionPolicy::default(),
    );
    assert_eq!(outcome.families, 1);
    assert_eq!(outcome.selected.len(), 1);
    assert_eq!(outcome.grouped.len(), 4);
    let lead = &outcome.selected[0];
    assert_eq!(
        lead.metrics()["hierarchy_levels"],
        json!([["a", "b"], ["c"], ["d"]])
    );
    assert!(lead.claim.contains("a + b → c → d"), "{}", lead.claim);
}

#[test]
fn pure_equivalence_structure_collapses() {
    // Three columns pairwise determining each other: one grouping
    // stated six times.
    let outcome = select_findings_counted(
        vec![
            exact_fd(&["a"], "b", 0.95),
            exact_fd(&["b"], "a", 0.94),
            exact_fd(&["b"], "c", 0.93),
            exact_fd(&["c"], "b", 0.92),
            exact_fd(&["a"], "c", 0.91),
            exact_fd(&["c"], "a", 0.90),
        ],
        &SelectionPolicy::default(),
    );
    assert_eq!(outcome.families, 1);
    assert_eq!(outcome.selected.len(), 1);
    assert_eq!(outcome.grouped.len(), 6);
    let lead = &outcome.selected[0];
    assert_eq!(lead.metrics()["hierarchy_levels"], json!([["a", "b", "c"]]));
    assert!(
        lead.claim.contains("encode the same grouping one-to-one"),
        "{}",
        lead.claim
    );
}

#[test]
fn declared_hierarchy_leads_its_restatements() {
    // The declared statement outranks nothing here — the FDs score
    // higher — but the family still forms under the declared lead
    // when its first member is reached.
    let outcome = select_findings_counted(
        vec![
            exact_fd(&["unit"], "team", 0.95),
            exact_fd(&["team"], "division", 0.94),
            rollup("unit", "team", 0.90),
            declared_hierarchy(&["unit", "team", "division"], 0, 0.80),
        ],
        &SelectionPolicy::default(),
    );
    assert_eq!(outcome.families, 1);
    assert_eq!(outcome.selected.len(), 1);
    assert_eq!(outcome.grouped.len(), 3);
    let lead = &outcome.selected[0];
    assert_eq!(
        lead.evidence[0].method.detector, "expectations",
        "the declared statement leads"
    );
    assert_eq!(lead.grouped_members.len(), 3);
}

#[test]
fn broken_declared_hierarchy_does_not_lead() {
    // The declaration records violations, so it cannot lead; the
    // inferred chain still forms over the exact statements, and
    // the deviation statement competes on its own.
    let outcome = select_findings_counted(
        vec![
            exact_fd(&["unit"], "team", 0.95),
            exact_fd(&["team"], "division", 0.94),
            rollup("unit", "team", 0.90),
            declared_hierarchy(&["unit", "team", "division"], 3, 0.85),
        ],
        &SelectionPolicy::default(),
    );
    assert_eq!(outcome.families, 1);
    assert_eq!(outcome.grouped.len(), 3);
    let lead = outcome
        .selected
        .iter()
        .find(|f| f.specification.form.as_deref() == Some("hierarchy"))
        .expect("the constructed chain lead is selected");
    assert!(
        lead.metrics().get("reference_source").is_none(),
        "the lead is the constructed one, not the declaration"
    );
    assert!(
        outcome
            .selected
            .iter()
            .any(|f| f.evidence[0].method.detector == "expectations"),
        "the deviation statement stays selected on its own"
    );
}

#[test]
fn cap_blocked_chain_lead_leaves_members_independent() {
    // The constructed lead inherits the rollup's detector for cap
    // attribution; capping that detector at zero turns the lead
    // away. The family does not form, the FDs are selected on
    // their own, and the capped count names only the detector's
    // own statements (the three rollups), not the lead.
    let policy = SelectionPolicy {
        max_findings_per_detector: BTreeMap::from([("duplicate_encodings".to_string(), 0)]),
        ..Default::default()
    };
    let outcome = select_findings_counted(
        vec![
            exact_fd(&["unit"], "team", 0.95),
            exact_fd(&["team"], "division", 0.94),
            exact_fd(&["division"], "company", 0.93),
            rollup("unit", "team", 0.90),
            rollup("team", "division", 0.89),
            rollup("division", "company", 0.88),
        ],
        &policy,
    );
    assert_eq!(outcome.families, 0);
    assert!(outcome.grouped.is_empty());
    assert_eq!(outcome.selected.len(), 3);
    assert_eq!(outcome.capped.get("duplicate_encodings"), Some(&3));
}

#[test]
fn identity_family_groups_rotations_and_fds() {
    // cnt = casual + registered, its subtraction rotation, and the
    // three FDs over the same columns: one family, the sum leads.
    let outcome = select_findings_counted(
        vec![
            identity("sum", &["casual", "registered"], "cnt", 0.90),
            identity("difference", &["cnt", "registered"], "casual", 0.89),
            exact_fd(&["casual", "registered"], "cnt", 0.88),
            exact_fd(&["cnt", "registered"], "casual", 0.87),
            exact_fd(&["cnt", "casual"], "registered", 0.86),
        ],
        &SelectionPolicy::default(),
    );
    assert_eq!(outcome.families, 1);
    assert_eq!(outcome.selected.len(), 1);
    assert_eq!(outcome.grouped.len(), 4);
    let lead = &outcome.selected[0];
    assert_eq!(lead.specification.form.as_deref(), Some("sum"));
    assert_eq!(lead.grouped_members.len(), 4);
    for member in &outcome.grouped {
        assert_eq!(member.grouped_under.as_deref(), Some(lead.id.as_str()));
    }
}

#[test]
fn family_members_ranked_past_the_cap_still_group() {
    // The identity leads and is selected first; unrelated
    // statements fill the remaining slots; the family's FD
    // members rank below all of them. Grouped members spend no
    // selection slot, so they are grouped even though the cap
    // is already full when the walk reaches them. (Regression:
    // the walk used to stop at the cap, and the members
    // vanished from the report while their lead stood in it —
    // the bike-sharing corpus family's three directions under
    // its selected identity lead.)
    let policy = SelectionPolicy {
        max_findings: 3,
        ..Default::default()
    };
    let mut findings = vec![identity("sum", &["casual", "registered"], "cnt", 0.99)];
    for i in 0..4 {
        let lhs = format!("f{i}");
        let rhs = format!("g{i}");
        findings.push(exact_fd(&[&lhs], &rhs, 0.95 - i as f64 * 0.01));
    }
    findings.push(exact_fd(&["casual", "registered"], "cnt", 0.60));
    findings.push(exact_fd(&["cnt", "registered"], "casual", 0.59));
    findings.push(exact_fd(&["cnt", "casual"], "registered", 0.58));
    let outcome = select_findings_counted(findings, &policy);
    assert_eq!(outcome.selected.len(), 3);
    assert_eq!(outcome.families, 1);
    assert_eq!(outcome.grouped.len(), 3);
    let lead = outcome
        .selected
        .iter()
        .find(|f| f.specification.form.as_deref() == Some("sum"))
        .expect("the identity leads and is selected");
    assert_eq!(lead.grouped_members.len(), 3);
    for member in &outcome.grouped {
        assert_eq!(member.grouped_under.as_deref(), Some(lead.id.as_str()));
        assert!(lead.grouped_members.contains(&member.id));
    }
}

#[test]
fn linear_combination_rotations_group_with_the_sum() {
    // The scan reports the sum in one direction and fitted linear
    // combinations in the rotated directions (b = -a + c,
    // a = -b + c, coefficients [intercept, ...]). The coefficient
    // vectors are proportional, so all three are one family and
    // the sum leads.
    let outcome = select_findings_counted(
        vec![
            identity("sum", &["a", "b"], "c", 0.90),
            identity_with_coefficients(
                "linear_combination",
                &["a", "c"],
                "b",
                0.89,
                vec![0.0, -1.0, 1.0],
            ),
            identity_with_coefficients(
                "linear_combination",
                &["b", "c"],
                "a",
                0.88,
                vec![0.0, -1.0, 1.0],
            ),
        ],
        &SelectionPolicy::default(),
    );
    assert_eq!(outcome.families, 1);
    assert_eq!(outcome.selected.len(), 1);
    assert_eq!(
        outcome.selected[0].specification.form.as_deref(),
        Some("sum")
    );
    assert_eq!(outcome.grouped.len(), 2);
}

#[test]
fn distinct_relations_over_one_column_set_do_not_merge() {
    // c = a + b and c = 2a + b over the same columns are different
    // relations; their coefficient vectors are not proportional,
    // so neither groups under the other.
    let outcome = select_findings_counted(
        vec![
            identity("sum", &["a", "b"], "c", 0.90),
            identity_with_coefficients(
                "linear_combination",
                &["a", "b"],
                "c",
                0.89,
                vec![0.0, 2.0, 1.0],
            ),
        ],
        &SelectionPolicy::default(),
    );
    assert_eq!(outcome.families, 0);
    assert!(outcome.grouped.is_empty());
    assert_eq!(outcome.selected.len(), 2);
}

#[test]
fn fd_rotation_cluster_forms_a_family_without_an_identity() {
    // The FD signature of an exact relation: every column is the
    // target of an FD on the rest.
    let outcome = select_findings_counted(
        vec![
            exact_fd(&["casual", "registered"], "cnt", 0.90),
            exact_fd(&["cnt", "registered"], "casual", 0.89),
            exact_fd(&["cnt", "casual"], "registered", 0.88),
        ],
        &SelectionPolicy::default(),
    );
    assert_eq!(outcome.families, 1);
    assert_eq!(outcome.selected.len(), 1);
    assert_eq!(outcome.grouped.len(), 2);
}

#[test]
fn partial_fd_cluster_does_not_group() {
    // Two of the three rotation directions: neither FD implies
    // the other, so both stay independent statements.
    let outcome = select_findings_counted(
        vec![
            exact_fd(&["casual", "registered"], "cnt", 0.90),
            exact_fd(&["cnt", "registered"], "casual", 0.89),
        ],
        &SelectionPolicy::default(),
    );
    assert_eq!(outcome.families, 0);
    assert!(outcome.grouped.is_empty());
    assert_eq!(outcome.selected.len(), 2);
}

#[test]
fn inexact_or_scoped_statements_do_not_group() {
    // An FD with violations is not exact; a conditional FD is
    // scoped. The bijection is left without exact members, so no
    // family forms and every statement competes on its own.
    let mut conditional = exact_fd(&["b"], "a", 0.93);
    conditional.specification.conditions = vec![Predicate::equal("segment", json!("premium"))];
    let outcome = select_findings_counted(
        vec![
            fd_with_violations(&["a"], "b", 0.95, 3),
            conditional,
            bijection("a", "b", 0.80),
        ],
        &SelectionPolicy::default(),
    );
    assert_eq!(outcome.families, 0);
    assert!(outcome.grouped.is_empty());
    assert_eq!(outcome.selected.len(), 3);
}

#[test]
fn cap_blocked_lead_leaves_members_independent() {
    // The lead's detector is capped at zero: the family does not
    // form, the lead is counted as capped, and the FDs are
    // selected on their own merits.
    let policy = SelectionPolicy {
        max_findings_per_detector: BTreeMap::from([("duplicate_encodings".to_string(), 0)]),
        ..Default::default()
    };
    let outcome = select_findings_counted(
        vec![
            exact_fd(&["a"], "b", 0.95),
            exact_fd(&["b"], "a", 0.94),
            bijection("a", "b", 0.80),
        ],
        &policy,
    );
    assert_eq!(outcome.families, 0);
    assert!(outcome.grouped.is_empty());
    assert_eq!(outcome.selected.len(), 2);
    assert_eq!(outcome.capped.get("duplicate_encodings"), Some(&1));
}

#[test]
fn default_policy_caps_the_char_heavy_detectors() {
    let policy = SelectionPolicy::default();
    assert_eq!(
        policy
            .max_findings_per_detector
            .get("functional_dependencies"),
        Some(&25)
    );
    assert_eq!(
        policy.max_findings_per_detector.get("predictability"),
        Some(&20)
    );
    // The 2026-11-04 battery added discontinuities at 25: its
    // statements outscore every other change detector on panels and
    // took 81 of 100 slots on state-unemployment.
    assert_eq!(
        policy.max_findings_per_detector.get("discontinuities"),
        Some(&25)
    );
    assert_eq!(
        policy.max_findings_per_detector.get("missingness"),
        Some(&20)
    );
    assert_eq!(policy.max_findings_per_detector.get("series"), Some(&20));
    // Issue #271 caps breaks and row clusters too, but only under cap
    // pressure: they live in `pressure_detector_caps`, not in
    // this standing map (see
    // `default_policy_carries_the_group_cap_reserve_and_extended_detector_caps`).
    assert_eq!(policy.max_findings_per_detector.len(), 6);
}

#[test]
fn selection_orders_by_report_band_before_score() {
    // Frame-model step 2: the finding list is ordered account
    // first, then relations, then deviations — a high-scoring
    // change never outranks the account it deviates from.
    let change = Finding::new(
        Pattern::StepDiscontinuity,
        BTreeMap::from([
            ("column".into(), json!("value")),
            ("time_column".into(), json!("date")),
        ]),
        "value steps at 2024-06".into(),
        EvidenceBasis::Measured,
        0.99,
        BTreeMap::from([("n".into(), json!(100))]),
        None,
        Method::new("breaks", "step_discontinuity", "test"),
    );
    assert_eq!(change.category, Category::Changes);
    let missing = Finding::new(
        Pattern::MissingValues,
        BTreeMap::from([("column".into(), json!("value"))]),
        "value is missing in 12% of rows".into(),
        EvidenceBasis::Measured,
        0.4,
        BTreeMap::from([("n".into(), json!(100))]),
        None,
        Method::new("column_profile", "missing_values", "test"),
    );
    let selected = finalize_ledger(vec![change, fd_finding(0.5), missing, key_finding(None)]);
    let order: Vec<Category> = selected.iter().map(|f| f.category).collect();
    assert_eq!(
        order,
        vec![
            Category::Uniqueness,   // band 0: the account's key statement
            Category::Missingness,  // band 1: completeness
            Category::Dependencies, // band 2: relations
            Category::Changes,      // band 4: deviations, despite the top detector score
        ]
    );
}

#[test]
fn duplicate_that_barely_beats_chance_leaves_band_1() {
    // 6,322 observed against 812.8 expected by chance (7.8x, and
    // the baseline is 1.7% of the table): the statement is not
    // worth band-1 placement.
    let barely = Finding::new(
        Pattern::NearDuplicateRows,
        BTreeMap::from([("columns".into(), json!(["fnlwgt"]))]),
        "6322 rows repeat another row on every column except fnlwgt".into(),
        EvidenceBasis::Measured,
        0.7,
        BTreeMap::from([
            ("n".into(), json!(48842)),
            ("near_duplicates".into(), json!(6322)),
            ("expected_by_chance".into(), json!(812.8)),
            ("over_chance".into(), json!(7.8)),
        ]),
        None,
        Method::new("row_consistency", "leave_one_column_out_hash", "test"),
    );
    assert_eq!(barely.category, Category::Duplicates);
    assert_eq!(report_band(&barely), 3);
    // The same count against a trivial baseline keeps band 1.
    let clear = Finding::new(
        Pattern::NearDuplicateRows,
        BTreeMap::from([("columns".into(), json!(["price"]))]),
        "199 rows repeat another row on every column except price".into(),
        EvidenceBasis::Measured,
        0.7,
        BTreeMap::from([
            ("n".into(), json!(53940)),
            ("near_duplicates".into(), json!(199)),
            ("expected_by_chance".into(), json!(0.012)),
            ("over_chance".into(), json!(199.0)),
        ]),
        None,
        Method::new("row_consistency", "leave_one_column_out_hash", "test"),
    );
    assert_eq!(report_band(&clear), 1);
    // The issue's measured Titanic statement: 242 observed against
    // 17.7 expected (13.7x, and the baseline is 2% of the table)
    // also leaves band 1.
    let titanic = Finding::new(
        Pattern::NearDuplicateRows,
        BTreeMap::from([("columns".into(), json!(["age"]))]),
        "242 rows repeat another row on every column except age".into(),
        EvidenceBasis::Measured,
        0.7,
        BTreeMap::from([
            ("n".into(), json!(891)),
            ("near_duplicates".into(), json!(242)),
            ("expected_by_chance".into(), json!(17.7)),
            ("over_chance".into(), json!(13.7)),
        ]),
        None,
        Method::new("row_consistency", "leave_one_column_out_hash", "test"),
    );
    assert_eq!(report_band(&titanic), 3);
}

#[test]
fn frame_scope_findings_lead_the_report() {
    // A frame-scope statement (the account's grain / near-key
    // findings) is band 0 whatever its category.
    let mut near_key = Finding::new(
        Pattern::Duplicates,
        BTreeMap::from([("columns".into(), json!(["date_time"]))]),
        "the time axis does not identify rows".into(),
        EvidenceBasis::Measured,
        0.75,
        BTreeMap::from([("n".into(), json!(100))]),
        None,
        Method::new("keys", "near_key_axis", "test"),
    );
    let mut facets = near_key.facets;
    facets.scope = Scope::Frame;
    near_key = near_key.with_facets(facets);
    assert_eq!(report_band(&near_key), 0);
    let selected = finalize_ledger(vec![fd_finding(0.9), near_key]);
    assert_eq!(selected[0].category, Category::Duplicates);
    assert_eq!(selected[1].category, Category::Dependencies);
}

// ---------- statement classes and rationed selection (issue #271) ----------

fn classed(category: Category, typ: &str, col: &str, score: f64) -> Finding {
    Finding::from_statement(
        category,
        Some(typ.into()),
        Subject {
            columns: vec![col.into()],
            ..Subject::default()
        },
        Specification::default(),
        format!("statement about {col}"),
        evidence("survey_detector"),
        score,
        None,
    )
}

#[test]
fn statement_class_first_matching_rule_decides() {
    // Account: frame scope, whatever the category.
    let mut f = classed(Category::Missingness, "missing_values", "a", 0.5);
    let mut facets = f.facets;
    facets.scope = Scope::Frame;
    f = f.with_facets(facets);
    assert_eq!(statement_class(&f), StatementClass::Account);
    // Account: the uniqueness category.
    let f = classed(Category::Uniqueness, "unique_key", "a", 0.5);
    assert_eq!(statement_class(&f), StatementClass::Account);
    // Structure: duplicate_encoding by type, whatever the category.
    let f = classed(Category::Anomalies, "duplicate_encoding", "a", 0.5);
    assert_eq!(statement_class(&f), StatementClass::Structure);
    // Structure: the relation categories.
    let f = classed(Category::Dependencies, "functional", "a", 0.5);
    assert_eq!(statement_class(&f), StatementClass::Structure);
    let f = classed(Category::Associations, "statistical", "a", 0.5);
    assert_eq!(statement_class(&f), StatementClass::Structure);
    // Structure: a conditioned statement of any other category.
    let mut f = classed(Category::Missingness, "missing_values", "a", 0.5);
    let mut facets = f.facets;
    facets.conditionality = Conditionality::SegmentConditioned;
    f = f.with_facets(facets);
    assert_eq!(statement_class(&f), StatementClass::Structure);
    // Shape: changes, and extreme values in intervals.
    let f = classed(Category::Changes, "level_shift", "a", 0.5);
    assert_eq!(statement_class(&f), StatementClass::Shape);
    let f = classed(Category::Anomalies, "extreme_value", "a", 0.5);
    assert_eq!(statement_class(&f), StatementClass::Shape);
    // Hygiene: everything else.
    let f = classed(Category::Anomalies, "value_range", "a", 0.5);
    assert_eq!(statement_class(&f), StatementClass::Hygiene);
    let f = classed(Category::Missingness, "missing_values", "a", 0.5);
    assert_eq!(statement_class(&f), StatementClass::Hygiene);
}

fn fd_col(col: &str, score: f64) -> Finding {
    Finding::new(
        Pattern::FunctionalDependency,
        BTreeMap::from([
            ("lhs".into(), json!([col])),
            ("rhs".into(), json!("region")),
        ]),
        format!("{col} determines region"),
        EvidenceBasis::Measured,
        score,
        BTreeMap::from([
            ("violations".into(), json!(0)),
            ("n_used".into(), json!(100)),
        ]),
        None,
        Method::new("survey_detector", "value_mapping", "test"),
    )
}

fn key_on(col: &str, score: f64) -> Finding {
    Finding::new(
        Pattern::Uniqueness,
        BTreeMap::from([("column".into(), json!(col))]),
        format!("{col} uniquely identifies rows"),
        EvidenceBasis::Measured,
        score,
        BTreeMap::from([("distinct".into(), json!(100)), ("n".into(), json!(100))]),
        None,
        Method::new("survey_detector", "uniqueness", "test"),
    )
}

fn missing_on(col: &str, score: f64) -> Finding {
    Finding::new(
        Pattern::MissingValues,
        BTreeMap::from([("column".into(), json!(col))]),
        format!("{col} is missing in 12% of rows"),
        EvidenceBasis::Measured,
        score,
        BTreeMap::from([("n".into(), json!(100))]),
        None,
        Method::new("survey_detector", "missing_values", "test"),
    )
}

fn dup_on(col: &str, score: f64) -> Finding {
    Finding::new(
        Pattern::Duplicates,
        BTreeMap::from([("columns".into(), json!([col]))]),
        format!("rows repeat on {col}"),
        EvidenceBasis::Measured,
        score,
        BTreeMap::from([("n".into(), json!(100))]),
        None,
        Method::new("survey_detector", "duplicate_rows", "test"),
    )
}

fn step_on(col: &str, score: f64) -> Finding {
    Finding::new(
        Pattern::StepDiscontinuity,
        BTreeMap::from([
            ("column".into(), json!(col)),
            ("time_column".into(), json!("date")),
        ]),
        format!("{col} steps at 2024-06"),
        EvidenceBasis::Measured,
        score,
        BTreeMap::from([("n".into(), json!(100))]),
        None,
        Method::new("survey_detector", "step_discontinuity", "test"),
    )
}

#[test]
fn selection_without_pressure_is_unrationed() {
    let findings = vec![fd_col("a", 0.9), missing_on("b", 0.8), step_on("c", 0.7)];
    let outcome = select_findings_counted(findings, &SelectionPolicy::default());
    assert_eq!(outcome.selected.len(), 3);
    assert!(outcome.grouped.is_empty());
    assert!(outcome.group_capped.is_empty());
    assert_eq!(outcome.reserve_capped, 0);
    // No cap pressure: every candidate is selected and no
    // per-class counts are recorded.
    assert!(outcome.candidates_by_class.is_empty());
    let claims: std::collections::BTreeSet<&str> =
        outcome.selected.iter().map(|f| f.claim.as_str()).collect();
    assert_eq!(
        claims,
        std::collections::BTreeSet::from([
            "a determines region",
            "b is missing in 12% of rows",
            "c steps at 2024-06",
        ])
    );
}

#[test]
fn group_cap_does_not_bind_without_pressure() {
    // Fifteen findings in one (category, type, form) group, under
    // the findings cap: all are selected, exactly as before.
    let findings: Vec<Finding> = (0..15).map(|i| fd_col(&format!("s{i}"), 0.9)).collect();
    let outcome = select_findings_counted(findings, &SelectionPolicy::default());
    assert_eq!(outcome.selected.len(), 15);
    assert!(outcome.group_capped.is_empty());
}

#[test]
fn group_cap_and_hygiene_reserve_bind_under_pressure() {
    // 145 distinct candidates against a cap of 100: 15 account,
    // 30 structure findings in a single group, and 100 hygiene
    // findings in two groups of 50 (so the reserve, not the
    // group cap alone, is what stops hygiene at 20).
    let mut findings = Vec::new();
    for i in 0..30 {
        findings.push(fd_col(&format!("s{i}"), 0.95));
    }
    for i in 0..50 {
        findings.push(missing_on(&format!("h{i}"), 0.5));
    }
    for i in 0..50 {
        findings.push(dup_on(&format!("d{i}"), 0.5));
    }
    for i in 0..15 {
        findings.push(key_on(&format!("k{i}"), 0.6));
    }
    let outcome = select_findings_counted(findings, &SelectionPolicy::default());
    // The rationing admits the account statements in full, the
    // structure group up to 12 and hygiene up to the reserve of
    // 20 (47 statements); the backfill then fills the other 53
    // slots from what it turned away in score order: the 18
    // structure statements (0.95) and 35 hygiene statements (0.5).
    assert_eq!(outcome.selected.len(), 100);
    assert_eq!(outcome.selected_by_class.get("account"), Some(&15));
    assert_eq!(outcome.selected_by_class.get("structure"), Some(&30));
    assert_eq!(outcome.selected_by_class.get("hygiene"), Some(&55));
    assert_eq!(outcome.candidates_by_class.get("account"), Some(&15));
    assert_eq!(outcome.candidates_by_class.get("structure"), Some(&30));
    assert_eq!(outcome.candidates_by_class.get("hygiene"), Some(&100));
    // The counts left are the 45 hygiene statements still turned
    // away, split between the group caps and the reserve.
    assert_eq!(
        outcome.group_capped.values().sum::<usize>() + outcome.reserve_capped,
        45
    );
    assert!(!outcome
        .group_capped
        .keys()
        .any(|k| k.starts_with("dependencies")));
    assert_eq!(outcome.capped_by_class.get("structure"), None);
    assert_eq!(outcome.capped_by_class.get("hygiene"), Some(&45));
}

#[test]
fn one_candidate_past_the_cap_changes_one_statement() {
    // 100 candidates (15 account, 30 structure in one group, 55
    // hygiene) fit under the cap and are all selected. A 101st
    // structure statement brings cap pressure; the report must
    // keep 99 of the 100 statements, not drop the 18 structure
    // statements past the group cap and the 35 hygiene statements
    // past the reserve at once.
    let build = |structure: usize| {
        let mut findings = Vec::new();
        for i in 0..15 {
            findings.push(key_on(&format!("k{i}"), 0.6));
        }
        for i in 0..structure {
            findings.push(fd_col(&format!("s{i}"), 0.95));
        }
        for i in 0..55 {
            findings.push(missing_on(&format!("h{i:02}"), 0.5 - i as f64 * 1e-4));
        }
        findings
    };
    let claims = |n: usize| -> std::collections::BTreeSet<String> {
        select_findings_counted(build(n), &SelectionPolicy::default())
            .selected
            .into_iter()
            .map(|f| f.claim)
            .collect()
    };
    let (under, over) = (claims(30), claims(31));
    assert_eq!(under.len(), 100);
    assert_eq!(over.len(), 100);
    let lost: Vec<&String> = under.difference(&over).collect();
    assert_eq!(lost, vec!["h54 is missing in 12% of rows"]);
}

#[test]
fn default_policy_carries_the_group_cap_reserve_and_extended_detector_caps() {
    let policy = SelectionPolicy::default();
    assert_eq!(policy.max_findings_per_group, 12);
    assert_eq!(policy.hygiene_reserve, 20);
    // The extended detector caps bind only under cap pressure:
    // breaks and row clusters at 25 each, in the pressure map.
    assert_eq!(policy.pressure_detector_caps.get("breaks"), Some(&25));
    assert_eq!(policy.pressure_detector_caps.get("row_clusters"), Some(&25));
    assert_eq!(policy.pressure_detector_caps.len(), 2);
    // The six standing per-detector caps are unchanged, and
    // neither new detector joins them.
    assert_eq!(
        policy
            .max_findings_per_detector
            .get("functional_dependencies"),
        Some(&25)
    );
    assert_eq!(
        policy.max_findings_per_detector.get("predictability"),
        Some(&20)
    );
    assert!(!policy.max_findings_per_detector.contains_key("breaks"));
    assert!(!policy
        .max_findings_per_detector
        .contains_key("row_clusters"));
}

fn break_on(col: &str, score: f64) -> Finding {
    break_typed(Pattern::StepDiscontinuity, col, score)
}

fn break_typed(pattern: Pattern, col: &str, score: f64) -> Finding {
    Finding::new(
        pattern,
        BTreeMap::from([
            ("column".into(), json!(col)),
            ("time_column".into(), json!("date")),
        ]),
        format!("{col} changes at 2024-06"),
        EvidenceBasis::Measured,
        score,
        BTreeMap::from([("n".into(), json!(100))]),
        None,
        Method::new("breaks", "break_scan", "test"),
    )
}

#[test]
fn pressure_detector_caps_do_not_bind_without_pressure() {
    // Thirty statements from the breaks detector, distinct and
    // under the findings cap: every one is selected, exactly as
    // before issue #271 — the breaks/views caps ration only
    // when the candidate pool exceeds the cap. (The selection
    // study's uncapped control measured 42 views statements
    // selected on an 81-statement report; a standing cap would
    // rewrite that report's membership.)
    let findings: Vec<Finding> = (0..30).map(|i| break_on(&format!("b{i}"), 0.9)).collect();
    let outcome = select_findings_counted(findings, &SelectionPolicy::default());
    assert_eq!(outcome.selected.len(), 30);
    assert!(outcome.capped.is_empty());
}

#[test]
fn pressure_detector_caps_bind_under_pressure() {
    // 140 distinct candidates against a cap of 100: 15 account,
    // 40 breaks statements, 85 hygiene statements. The breaks
    // statements spread over four change types, ten per
    // (category, type, form) group, so the group cap cannot
    // bind first: the pressure-only per-detector cap is what
    // stops breaks at 25 selected, with the 15 turned away
    // counted per-detector. The hygiene statements spread over
    // two groups, so the reserve, not a group cap, is what
    // stops hygiene at 20.
    let mut findings = Vec::new();
    for i in 0..15 {
        findings.push(key_on(&format!("k{i}"), 0.6));
    }
    for pattern in [
        Pattern::LevelShift,
        Pattern::TrendChange,
        Pattern::VarianceChange,
        Pattern::TransientExcursion,
    ] {
        for i in 0..10 {
            findings.push(break_typed(pattern, &format!("b{i}"), 0.95));
        }
    }
    for i in 0..43 {
        findings.push(missing_on(&format!("h{i}"), 0.5));
    }
    for i in 0..42 {
        findings.push(dup_on(&format!("d{i}"), 0.5));
    }
    let small = SelectionPolicy {
        max_findings: 61,
        ..SelectionPolicy::default()
    };
    let outcome = select_findings_counted(findings.clone(), &small);
    // With a cap of 61 the rationing fills 60 slots (15 account,
    // 25 breaks, 20 hygiene) and the backfill one more, the
    // highest-scoring statement it turned away: a breaks one.
    assert_eq!(outcome.selected.len(), 61);
    assert_eq!(outcome.selected_by_class.get("account"), Some(&15));
    assert_eq!(outcome.selected_by_class.get("shape"), Some(&26));
    assert_eq!(outcome.selected_by_class.get("hygiene"), Some(&20));
    assert_eq!(outcome.capped.get("breaks"), Some(&14));
    // capped_by_class counts every turned-away candidate of the
    // class: 14 shape (the pressure cap) and 65 hygiene (the
    // reserve).
    assert_eq!(outcome.capped_by_class.get("shape"), Some(&14));
    assert_eq!(outcome.capped_by_class.get("hygiene"), Some(&65));
    // At the default cap of 100 the backfill takes the 15 breaks
    // statements and 25 more hygiene ones.
    let outcome = select_findings_counted(findings, &SelectionPolicy::default());
    assert_eq!(outcome.selected.len(), 100);
    assert_eq!(outcome.selected_by_class.get("shape"), Some(&40));
    assert_eq!(outcome.selected_by_class.get("hygiene"), Some(&45));
    assert_eq!(outcome.capped.get("breaks"), None);
}

#[test]
fn pattern_taxonomy_is_complete_and_self_consistent() {
    // 74 patterns, including the two views-pass patterns
    // (modal_share, spike_cells) that Finding::from_statement
    // callers name directly, and the four entity-fingerprint
    // patterns.
    assert_eq!(Pattern::ALL.len(), 74);
    let mut pairs = std::collections::BTreeSet::new();
    for pattern in Pattern::ALL {
        let facets = Facets::for_pattern(
            *pattern,
            &Specification::default(),
            &Details::new(),
            &Subject::columns(vec!["a".to_string(), "b".to_string()]),
        );
        let category = facets.derive_category(pattern.names_target());
        assert!(
            Pattern::types_for(category).contains(&pattern.subtype()),
            "type {} missing from its category's derived list",
            pattern.subtype()
        );
        pairs.insert((category, pattern.subtype()));
    }
    // 73 distinct (category, type) pairs: "predictive" is shared
    // by two patterns; every other pattern carries its own type.
    assert_eq!(pairs.len(), 73);
}

#[test]
fn derived_type_lists_match_the_taxonomy() {
    let as_set = |category: Category| {
        Pattern::types_for(category)
            .into_iter()
            .collect::<std::collections::BTreeSet<_>>()
    };
    assert_eq!(
        as_set(Category::Dependencies),
        [
            "functional",
            "affine",
            "arithmetic_identity",
            "predictive",
            "order_constraint",
            "order_violation",
            "model_failure",
            "outcome_contrast",
            "leakage_signature"
        ]
        .into_iter()
        .collect()
    );
    assert_eq!(
        as_set(Category::ConditionalRules),
        ["if_then"].into_iter().collect()
    );
    assert_eq!(
        as_set(Category::Associations),
        [
            "statistical",
            "period_association",
            "group_contrast",
            "conditioned_association",
            "partitioned_shape",
            "slice_shift",
            "trajectory_slice",
            "axis_shape",
            "level_contrast",
            "entity_groups",
            "entity_continuum"
        ]
        .into_iter()
        .collect()
    );
    assert_eq!(
        as_set(Category::Changes),
        [
            "residual_shift",
            "series_structure",
            "level_shift",
            "trend_change",
            "variance_change",
            "transient_excursion",
            "step_discontinuity",
            "predictor_drift",
            "joint_distribution_change",
            "slope_break",
            "regime_contrast",
            "spike_contrast",
            "ordered_partition",
            "one_way_flag",
            "entry_block",
            "exit_block",
            "first_activity"
        ]
        .into_iter()
        .collect()
    );
    // The views pass names these two types through from_statement;
    // they are part of the concentration taxonomy.
    let concentration = as_set(Category::Concentration);
    assert!(concentration.contains("modal_share"));
    assert!(concentration.contains("spike_cells"));
}

#[test]
fn validate_rejects_a_bogus_type_in_a_previously_unchecked_category() {
    let mut finding = key_finding(None);
    assert!(finding.validate().is_ok());
    finding.finding_type = Some("bogus".into());
    let err = finding.validate().unwrap_err();
    assert!(
        err.contains("uniqueness type must be"),
        "unexpected error: {err}"
    );
}

#[test]
fn selection_records_invalid_findings_instead_of_dropping_them_silently() {
    let mut invalid = fd_finding(0.9);
    invalid.finding_type = Some("bogus".into());
    let outcome =
        select_findings_counted(vec![fd_finding(0.9), invalid], &SelectionPolicy::default());
    assert_eq!(outcome.selected.len(), 1);
    assert_eq!(outcome.dropped_invalid.len(), 1);
    let dropped = &outcome.dropped_invalid[0];
    assert_eq!(dropped.category, Category::Dependencies);
    assert_eq!(dropped.finding_type.as_deref(), Some("bogus"));
    assert!(dropped.reason.contains("dependency type must be"));
}

#[test]
fn registered_forms_name_real_types_in_one_category_each() {
    let categories = [
        Category::Missingness,
        Category::Concentration,
        Category::ColumnRoles,
        Category::Uniqueness,
        Category::Duplicates,
        Category::Formats,
        Category::Dependencies,
        Category::ConditionalRules,
        Category::Associations,
        Category::Gaps,
        Category::Anomalies,
        Category::Ordering,
        Category::Changes,
    ];
    assert!(!FORMS.is_empty());
    for spec in FORMS {
        let homes = categories
            .iter()
            .filter(|c| Pattern::types_for(**c).contains(&spec.finding_type))
            .count();
        assert_eq!(
            homes, 1,
            "form {} names type {}, which must live in exactly one category",
            spec.form, spec.finding_type
        );
        assert!(
            !spec.definition.is_empty(),
            "form {} carries no definition",
            spec.form
        );
    }
    // No duplicate (form, type) pairs.
    let mut seen = std::collections::BTreeSet::new();
    for spec in FORMS {
        assert!(
            seen.insert((spec.form, spec.finding_type)),
            "duplicate registration for form {}",
            spec.form
        );
    }
}

#[test]
fn form_literals_assigned_in_the_sources_are_registered() {
    // Every form string the detectors assign — in a specification
    // position (a spec.form assignment, a form field or metrics
    // entry with a literal value) or returned from a match arm in
    // the producer crates — must be in the registry. Validation is
    // the runtime guard; this scan is the compile-time one, so a
    // new form cannot be emitted without registering it.
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/..");
    let registered: std::collections::BTreeSet<&str> = FORMS.iter().map(|f| f.form).collect();
    let mut scanned = 0usize;
    let mut unregistered = Vec::new();
    for crate_dir in [
        "onceover-report",
        "onceover-mines",
        "onceover-deps",
        "onceover",
    ] {
        let src_dir = format!("{root}/{crate_dir}/src");
        let Ok(entries) = std::fs::read_dir(&src_dir) else {
            continue; // packaged crate without sibling sources
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().is_none_or(|e| e != "rs") {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            scanned += 1;
            for lit in form_literals_in(&path, &text) {
                if !registered.contains(lit.as_str()) {
                    unregistered.push(format!("{}: {lit}", path.display()));
                }
            }
        }
    }
    assert!(scanned > 10, "the scan must actually read the sources");
    assert!(
        unregistered.is_empty(),
        "form literals assigned but not registered: {unregistered:?}"
    );
}

/// String literals in the textual positions where a specification
/// form is assigned. Two producers compute a form in a match —
/// levels.rs (location / scale / location_scale) and axisbreaks.rs
/// (the shape forms) — so match-arm returns are collected in those
/// two files only, minus their two stat-kind labels, which are not
/// specification forms. slices.rs computes its form in if/else
/// expressions over its internal candidate kind, both for a
/// `"form"` metrics entry and for the construction tuple, so a
/// line testing the candidate kind opens a short window in which
/// literals are collected.
fn form_literals_in(path: &std::path::Path, src: &str) -> std::collections::BTreeSet<String> {
    let mut out = std::collections::BTreeSet::new();
    let needles = [
        "form = Some(\"",
        "form: Some(\"",
        "form: \"",
        "\"form\".into(), json!(\"",
        "\"form\", json!(\"",
        "\"form\": \"",
    ];
    for needle in needles {
        let mut rest = src;
        while let Some(i) = rest.find(needle) {
            let after = &rest[i + needle.len()..];
            if let Some(end) = after.find('"') {
                out.insert(after[..end].to_string());
            }
            rest = &rest[i + needle.len()..];
        }
    }
    let snake =
        |lit: &str| !lit.is_empty() && lit.chars().all(|c| c.is_ascii_lowercase() || c == '_');
    let lines: Vec<&str> = src.lines().collect();
    for (idx, line) in lines.iter().enumerate() {
        if line.contains("\"form\".into(), json!(if") {
            for follow in &lines[idx..(idx + 9).min(lines.len())] {
                let mut rest = *follow;
                while let Some(i) = rest.find('"') {
                    let after = &rest[i + 1..];
                    match after.find('"') {
                        Some(end) if snake(&after[..end]) => {
                            out.insert(after[..end].to_string());
                            rest = &after[end + 1..];
                        }
                        _ => break,
                    }
                }
            }
        }
    }
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    // slices.rs's search candidates carry an internal `form` field
    // holding the search kind ("tail" | "median" | "rate"); it is
    // translated to a specification form at finding construction.
    if name == "slices.rs" {
        out.remove("rate");
        // The translated forms are the branch bodies of the if/else
        // over the candidate kind, each on its own line just below
        // the condition.
        for (idx, line) in lines.iter().enumerate() {
            if line.contains("cand.form ==") {
                for follow in &lines[idx..(idx + 6).min(lines.len())] {
                    let lit_line = follow.trim().trim_end_matches(',');
                    if lit_line.len() > 2 && lit_line.starts_with('"') && lit_line.ends_with('"') {
                        let lit = &lit_line[1..lit_line.len() - 1];
                        if snake(lit) {
                            out.insert(lit.to_string());
                        }
                    }
                }
            }
        }
    }
    if name == "levels.rs" || name == "axisbreaks.rs" {
        for line in lines {
            let line = line.trim();
            if let Some(i) = line.find("=> \"") {
                let after = &line[i + 4..];
                if let Some(end) = after.find('"') {
                    let lit = &after[..end];
                    // slope_break is a finding type the axis scan
                    // also produces; level_scan is a scan label.
                    // Neither is a specification form.
                    if snake(lit) && lit != "slope_break" && lit != "level_scan" {
                        out.insert(lit.to_string());
                    }
                }
            }
        }
    }
    out
}

#[test]
fn taxonomy_json_matches_the_taxonomy_it_exports() {
    let value: serde_json::Value =
        serde_json::from_str(&taxonomy_json()).expect("the taxonomy export parses");
    let patterns = value["patterns"].as_array().expect("patterns is an array");
    assert_eq!(patterns.len(), Pattern::ALL.len());
    for pattern in Pattern::ALL {
        let facets = Facets::for_pattern(
            *pattern,
            &Specification::default(),
            &Details::new(),
            &Subject::columns(vec!["a".to_string(), "b".to_string()]),
        );
        let name = format!("{pattern:?}");
        let entry = patterns
            .iter()
            .find(|entry| entry["pattern"].as_str() == Some(name.as_str()))
            .unwrap_or_else(|| panic!("no taxonomy entry for {name}"));
        assert_eq!(entry["type"].as_str(), Some(pattern.subtype()), "{name}");
        assert_eq!(
            entry["category"].as_str(),
            Some(facets.derive_category(pattern.names_target()).as_str()),
            "{name}"
        );
        assert!(
            Pattern::types_for(facets.derive_category(pattern.names_target()))
                .contains(&pattern.subtype()),
            "{name}: its type is not among its category's types"
        );
    }
    let forms = value["forms"].as_array().expect("forms is an array");
    assert_eq!(forms.len(), FORMS.len());
    for spec in FORMS {
        assert!(
            forms.iter().any(|entry| {
                entry["form"].as_str() == Some(spec.form)
                    && entry["type"].as_str() == Some(spec.finding_type)
            }),
            "no forms entry for {}",
            spec.form
        );
    }
}
