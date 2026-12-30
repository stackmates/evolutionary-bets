//! Scores can be trusted: no late freezes, locked team forecasts, and every
//! public numeric claim settles the way its frozen rule says.

use std::fs;
use std::path::PathBuf;

use prediction_domain::{
    freeze, record_actual, require_false_not_early, require_frozen, score_by_source,
    score_by_team_forecaster, ActualInput, Direction, PredictionRecord, TeamForecast, Verdict,
};
use serde_json::json;

fn claim() -> PredictionRecord {
    serde_json::from_value(json!({
        "data_class": "example",
        "data_notice": "EXAMPLE DATA.",
        "claim_id": "ex-i",
        "forecaster_id": "alice",
        "forecaster_name": "Alice Example",
        "exact_quote": "It will rain.",
        "source_url": "https://example.com/rain",
        "stated_at": "2024-01-01",
        "question": "Will it rain?",
        "population": "Example City",
        "denominator": "one day",
        "threshold": "0.2 mm",
        "resolution_at": "2024-01-10",
        "resolution_rule": "True if rain.",
        "resolution_source": "https://example.com/weather",
        "probability": 0.8
    }))
    .unwrap()
}

fn with_team(p: f64) -> PredictionRecord {
    let mut r = claim();
    r.team_forecasts = Some(vec![team("us", p)]);
    r
}

fn team(id: &str, p: f64) -> TeamForecast {
    serde_json::from_value(json!({ "forecaster_id": id, "probability": p })).unwrap()
}

fn actual(verifier: &str, at: &str, value: f64) -> ActualInput {
    ActualInput {
        verifier_id: verifier.into(),
        actual_at: at.into(),
        evidence_uri: Some("https://example.com/obs".into()),
        actual_value: Some(value),
        resolved_outcome: None,
        void_reason: None,
        caller_verdict: None,
    }
}

#[test]
fn freezing_on_or_after_the_resolution_date_is_refused() {
    for at in ["2024-01-10", "2024-01-10T00:00:00Z", "2026-12-28T00:00:00Z"] {
        let mut r = claim();
        assert_eq!(freeze(&mut r, at).unwrap_err().code(), "FrozenTooLate");
        assert_eq!(r, claim(), "a refused freeze must not change the record");
    }
    assert_eq!(
        freeze(&mut claim(), "yesterday").unwrap_err().code(),
        "InvalidDate"
    );
    freeze(&mut claim(), "2024-01-09T23:59:00Z").unwrap();
}

#[test]
fn an_actual_observed_before_the_freeze_is_refused() {
    let mut r = claim();
    freeze(&mut r, "2024-01-05T00:00:00Z").unwrap();
    for at in ["2024-01-04", "2024-01-05"] {
        let err = record_actual(&mut r, actual("bob", at, 1.0)).unwrap_err();
        assert_eq!(err.code(), "FrozenTooLate");
    }
    // An early result after the freeze still counts.
    record_actual(&mut r, actual("bob", "2024-01-06", 1.0)).unwrap();
}

#[test]
fn late_or_edited_claims_do_not_reach_the_report() {
    let mut good = claim();
    freeze(&mut good, "2024-01-01").unwrap();
    record_actual(&mut good, actual("bob", "2024-01-10", 1.0)).unwrap();
    assert_eq!(score_by_source(&[&good])[0].n, 1);

    let mut late = good.clone();
    late.frozen_at = Some("2024-02-01".into());
    assert_eq!(score_by_source(&[&late])[0].n, 0);

    let mut edited = good;
    edited.probability = Some(1.0);
    assert_eq!(score_by_source(&[&edited])[0].n, 0);
}

#[test]
fn team_forecast_is_locked_and_scored_apart_from_the_source() {
    let mut r = with_team(0.2);
    freeze(&mut r, "2024-01-01").unwrap();
    let frozen = r.clone();
    freeze(&mut r, "2024-01-02").unwrap();
    assert_eq!(r, frozen, "freezing again changes nothing");

    let mut edited = r.clone();
    edited.team_forecasts.as_mut().unwrap()[0].probability = 0.95;
    assert_eq!(
        freeze(&mut edited, "2024-01-02").unwrap_err().code(),
        "TeamForecastMutated"
    );
    assert_eq!(
        record_actual(&mut edited, actual("bob", "2024-01-10", 1.0))
            .unwrap_err()
            .code(),
        "TeamForecastMutated"
    );

    let mut backdated = r.clone();
    backdated.team_forecasts.as_mut().unwrap()[0].frozen_at = Some("2023-01-01".into());
    assert_eq!(
        freeze(&mut backdated, "2024-01-02").unwrap_err().code(),
        "TeamForecastMutated"
    );

    record_actual(&mut r, actual("bob", "2024-01-10", 1.0)).unwrap();
    assert!((r.team()[0].brier.unwrap() - 0.64).abs() < 1e-12);
    let scores = score_by_team_forecaster(&[&r]);
    assert_eq!((scores[0].source.as_str(), scores[0].n), ("us", 1));
    assert!((scores[0].mean_brier.unwrap() - 0.64).abs() < 1e-12);
    assert!((score_by_source(&[&r])[0].mean_brier.unwrap() - 0.04).abs() < 1e-12);

    r.team_forecasts.as_mut().unwrap()[0].probability = 1.0;
    assert_eq!(score_by_team_forecaster(&[&r])[0].n, 0);
}

#[test]
fn a_team_forecast_can_join_a_frozen_claim_only_in_time() {
    let mut r = claim();
    freeze(&mut r, "2024-01-01").unwrap();
    let digest = r.prediction_digest.clone();
    r.team_forecasts = Some(vec![team("us", 0.3)]);

    let mut late = r.clone();
    assert_eq!(
        freeze(&mut late, "2024-01-10").unwrap_err().code(),
        "FrozenTooLate"
    );
    let mut settled = r.clone();
    record_actual(&mut settled, actual("bob", "2024-01-03", 1.0)).unwrap();
    assert!(settled.team()[0].brier.is_none(), "unfrozen is not scored");
    assert_eq!(
        freeze(&mut settled, "2024-01-04").unwrap_err().code(),
        "ActualAlreadyRecorded"
    );

    freeze(&mut r, "2024-01-05").unwrap();
    assert_eq!(r.prediction_digest, digest);
    assert_eq!(r.frozen_at.as_deref(), Some("2024-01-01"));
    assert_eq!(r.team()[0].frozen_at.as_deref(), Some("2024-01-05"));
}

#[test]
fn team_forecasters_are_distinct_and_do_not_verify() {
    let mut r = with_team(0.2);
    r.team_forecasts.as_mut().unwrap().push(team("us", 0.9));
    assert_eq!(
        freeze(&mut r, "2024-01-01").unwrap_err().code(),
        "InvalidTeamForecast"
    );
    let mut r = claim();
    r.team_forecasts = Some(vec![team("alice", 0.2)]);
    assert_eq!(
        freeze(&mut r, "2024-01-01").unwrap_err().code(),
        "InvalidTeamForecast"
    );
    let mut r = with_team(0.2);
    freeze(&mut r, "2024-01-01").unwrap();
    assert_eq!(
        record_actual(&mut r, actual("us", "2024-01-10", 1.0))
            .unwrap_err()
            .code(),
        "VerifierIsForecaster"
    );
}

#[test]
fn a_numeric_claim_that_could_not_be_settled_is_refused_at_freeze() {
    let mut r = claim();
    r.target_value = Some(5.0);
    assert_eq!(
        freeze(&mut r, "2024-01-01").unwrap_err().code(),
        "MissingRequiredField"
    );
    r.tolerance = Some(1.0);
    freeze(&mut r, "2024-01-01").unwrap();
}

#[test]
fn a_claim_cannot_settle_false_before_its_deadline() {
    let mut r = with_team(0.2);
    freeze(&mut r, "2024-01-01").unwrap();
    let frozen = r.clone();
    for at in ["2024-01-02", "2024-01-09T23:59:00Z"] {
        let err = record_actual(&mut r, actual("bob", at, 0.0)).unwrap_err();
        assert_eq!(err.code(), "FalseBeforeDeadline");
        assert_eq!(r, frozen, "a refused actual must not change the record");
    }
    for at in ["2024-01-10", "2024-01-10T00:00:00Z", "2024-02-01"] {
        let v = record_actual(&mut frozen.clone(), actual("bob", at, 0.0)).unwrap();
        assert_eq!(v, Verdict::False, "{at}");
    }
}

#[test]
fn true_and_void_can_settle_early_or_on_the_deadline() {
    let mut r = claim();
    freeze(&mut r, "2024-01-01").unwrap();
    for at in ["2024-01-02", "2024-01-10"] {
        let v = record_actual(&mut r.clone(), actual("bob", at, 1.0)).unwrap();
        assert_eq!(v, Verdict::True, "{at}");
        let mut void = actual("bob", at, 0.0);
        void.void_reason = Some("the named source is gone".into());
        assert_eq!(record_actual(&mut r.clone(), void).unwrap(), Verdict::Void);
    }
}

#[test]
fn a_numeric_claim_short_of_its_target_waits_for_the_deadline() {
    let mut r = claim();
    r.metric_id = Some("n".into());
    r.direction = Some(Direction::Up);
    r.baseline_value = Some(0.0);
    r.target_value = Some(2.0);
    freeze(&mut r, "2024-01-01").unwrap();
    for miss in [0.0, 1.0] {
        let err = record_actual(&mut r.clone(), actual("bob", "2024-01-05", miss)).unwrap_err();
        assert_eq!(err.code(), "FalseBeforeDeadline", "{miss}");
        let v = record_actual(&mut r.clone(), actual("bob", "2024-01-10", miss)).unwrap();
        assert_eq!(v, Verdict::False, "{miss}");
    }
    let v = record_actual(&mut r, actual("bob", "2024-01-05", 2.0)).unwrap();
    assert_eq!(v, Verdict::True);
}

#[test]
fn an_early_false_already_on_file_is_not_scored() {
    let mut r = with_team(0.2);
    freeze(&mut r, "2024-01-01").unwrap();
    record_actual(&mut r, actual("bob", "2024-01-10", 0.0)).unwrap();
    assert_eq!(score_by_source(&[&r])[0].n, 1);
    r.actual_at = Some("2024-01-09".into());
    assert_eq!(
        require_false_not_early(&r).unwrap_err().code(),
        "FalseBeforeDeadline"
    );
    assert_eq!(score_by_source(&[&r])[0].n, 0);
    assert_eq!(score_by_team_forecaster(&[&r])[0].n, 0);
}

#[test]
fn the_2027_researcher_claim_cannot_be_broken_in_2026() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/public-claims/sourced/aifp-sar-2027.json");
    let r: PredictionRecord = serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
    let settle = |at, v| record_actual(&mut r.clone(), actual("bob", at, v));
    assert_eq!(
        settle("2026-12-31", 0.0).unwrap_err().code(),
        "FalseBeforeDeadline"
    );
    assert_eq!(settle("2027-12-31", 0.0).unwrap(), Verdict::False);
    assert_eq!(settle("2027-06-01", 1.0).unwrap(), Verdict::True);
}

/// Values chosen from each claim's frozen `resolution_rule`, ends included.
#[test]
fn public_numeric_claims_settle_as_their_frozen_rules_say() {
    let cases: [(&str, &[f64], &[f64]); 5] = [
        (
            "epoch-wuhu-151k-h100e-2027-12",
            &[120_800.0, 151_000.0, 181_200.0],
            &[120_799.0, 181_201.0],
        ),
        (
            "epoch-colossus2-1.8m-h100e-2028",
            &[1_800_000.0, 5_000_000.0],
            &[1_799_999.0],
        ),
        (
            "acemoglu-office-tasks-5pct-economy",
            &[3.0, 5.0, 7.0],
            &[2.9, 7.1],
        ),
        (
            "acemoglu-us-gdp-ai-1.1-1.6pct-10yr",
            &[1.1, 1.35, 1.6],
            &[1.09, 1.61, 900_000.0],
        ),
        (
            "bryn-us-productivity-growth-doubling-decade",
            &[2.5, 2.8, 3.1],
            &[2.49, 3.11],
        ),
    ];
    let dir =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/public-claims/sourced");
    for (id, kept, broken) in cases {
        let body = fs::read_to_string(dir.join(format!("{id}.json"))).unwrap();
        let record: PredictionRecord = serde_json::from_str(&body).unwrap();
        require_frozen(&record).unwrap();
        let settle = |v| {
            let at = record.resolution_at.clone();
            record_actual(&mut record.clone(), actual("bob", &at, v)).unwrap()
        };
        for v in kept {
            assert_eq!(settle(*v), Verdict::True, "{id} at {v}");
        }
        for v in broken {
            assert_eq!(settle(*v), Verdict::False, "{id} at {v}");
        }
    }
}
