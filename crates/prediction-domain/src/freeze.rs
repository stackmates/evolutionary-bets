//! Freeze a record: write `prediction_digest` and `frozen_at`. Refuse mutations.

use std::collections::BTreeSet;

use crate::digest::{check_digest, prediction_digest, team_forecast_digest};
use crate::error::Error;
use crate::limits::{check_len, check_probability, iso_date, MAX_ID_LEN, MAX_TEXT_LEN};
use crate::record::{PredictionRecord, TeamForecast};

/// Freeze `record` and any new team forecasts at `frozen_at` (ISO 8601).
/// Idempotent when the digests already match. Refuses if a stored digest does
/// not match the current frozen fields, or if anything would be frozen on or
/// after the resolution date. On refusal the record is unchanged.
pub fn freeze(record: &mut PredictionRecord, frozen_at: &str) -> Result<(), Error> {
    record.validate_frozen_fields()?;
    let digest = prediction_digest(record);
    if record.prediction_digest.is_some() {
        require_frozen(record)?;
    }
    if record.prediction_digest.is_none() || record.frozen_at.is_none() {
        check_before(record, frozen_at, "resolution_at", &record.resolution_at)?;
    }
    let team = freeze_team(record, &digest, frozen_at)?;

    record.prediction_digest = Some(digest);
    record
        .frozen_at
        .get_or_insert_with(|| frozen_at.to_string());
    record.team_forecasts = team;
    Ok(())
}

fn freeze_team(
    record: &PredictionRecord,
    claim_digest: &str,
    frozen_at: &str,
) -> Result<Option<Vec<TeamForecast>>, Error> {
    let Some(mut team) = record.team_forecasts.clone() else {
        return Ok(None);
    };
    let invalid = |reason: String| Error::InvalidTeamForecast {
        claim_id: record.claim_id.clone(),
        reason,
    };
    let mut seen = BTreeSet::new();
    for forecast in &mut team {
        let id = forecast.forecaster_id.clone();
        if id.trim().is_empty() {
            return Err(invalid("a team forecast needs a forecaster_id".into()));
        }
        check_len("team forecaster_id", &id, MAX_ID_LEN)?;
        check_len(
            "team forecast note",
            forecast.note.as_deref().unwrap_or(""),
            MAX_TEXT_LEN,
        )?;
        check_probability(forecast.probability)?;
        if id == record.forecaster_id {
            return Err(invalid(format!(
                "team forecaster {id} is the claim's own forecaster"
            )));
        }
        if !seen.insert(id.clone()) {
            return Err(invalid(format!("{id} has more than one team forecast")));
        }
        if forecast.forecast_digest.is_some() {
            require_team_forecast(record, forecast)?;
            continue;
        }
        if record.verdict.is_some() || record.actual_at.is_some() {
            return Err(Error::ActualAlreadyRecorded {
                claim_id: record.claim_id.clone(),
            });
        }
        check_before(record, frozen_at, "resolution_at", &record.resolution_at)?;
        // The freeze sets the time; a hand-written one is not evidence.
        forecast.frozen_at = Some(frozen_at.to_string());
        forecast.brier = None;
        forecast.forecast_digest = Some(team_forecast_digest(claim_digest, forecast));
    }
    Ok(Some(team))
}

/// Confirm the record is frozen and its frozen fields have not changed.
pub fn require_frozen(record: &PredictionRecord) -> Result<String, Error> {
    check_digest(record)
}

/// Confirm the record was frozen on an earlier calendar date than its
/// `resolution_at`, and than its `actual_at` when an actual is recorded.
/// Same-day freezes are refused: the result may already be known.
pub fn require_frozen_in_time(record: &PredictionRecord) -> Result<(), Error> {
    let frozen_at = record
        .frozen_at
        .as_deref()
        .ok_or_else(|| Error::UnfrozenPrediction {
            claim_id: record.claim_id.clone(),
        })?;
    require_in_time(record, frozen_at, record.actual_at.as_deref())
}

pub(crate) fn require_in_time(
    record: &PredictionRecord,
    frozen_at: &str,
    actual_at: Option<&str>,
) -> Result<(), Error> {
    check_before(record, frozen_at, "resolution_at", &record.resolution_at)?;
    match actual_at {
        Some(at) => check_before(record, frozen_at, "actual_at", at),
        None => Ok(()),
    }
}

/// Confirm a team forecast is frozen, unchanged, and was frozen in time.
pub fn require_team_forecast(
    record: &PredictionRecord,
    forecast: &TeamForecast,
) -> Result<(), Error> {
    let claim_digest = require_frozen(record)?;
    let (Some(stored), Some(frozen_at)) = (
        forecast.forecast_digest.as_deref(),
        forecast.frozen_at.as_deref(),
    ) else {
        return Err(Error::UnfrozenPrediction {
            claim_id: record.claim_id.clone(),
        });
    };
    if stored != team_forecast_digest(&claim_digest, forecast) {
        return Err(Error::TeamForecastMutated {
            claim_id: record.claim_id.clone(),
            forecaster_id: forecast.forecaster_id.clone(),
        });
    }
    require_in_time(record, frozen_at, record.actual_at.as_deref())
}

fn check_before(
    record: &PredictionRecord,
    frozen_at: &str,
    cutoff_field: &'static str,
    cutoff: &str,
) -> Result<(), Error> {
    if iso_date("frozen_at", frozen_at)? < iso_date(cutoff_field, cutoff)? {
        Ok(())
    } else {
        Err(Error::FrozenTooLate {
            claim_id: record.claim_id.clone(),
            frozen_at: frozen_at.to_string(),
            cutoff: format!("{cutoff_field} {cutoff}"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record::DataClass;

    fn sample() -> PredictionRecord {
        serde_json::from_value(serde_json::json!({
            "data_class": "example",
            "data_notice": "EXAMPLE DATA.",
            "claim_id": "ex-1",
            "forecaster_id": "alice",
            "forecaster_name": "Alice Example",
            "exact_quote": "It will rain.",
            "source_url": "https://example.com/rain",
            "stated_at": "2024-01-01",
            "question_id": "q-1",
            "problem_id": "p-1",
            "decision_id": "d-1",
            "signal_ids": ["s-1"],
            "question": "Will it rain?",
            "population": "Example City",
            "denominator": "one day",
            "threshold": "0.2 mm",
            "resolution_at": "2024-01-03",
            "resolution_rule": "True if rain.",
            "resolution_source": "https://example.com/weather",
            "probability": 0.8,
            "forecast_version": 1
        }))
        .unwrap()
    }

    #[test]
    fn freeze_writes_digest_and_is_idempotent() {
        let mut r = sample();
        freeze(&mut r, "2024-01-01T12:00:00Z").unwrap();
        let d = r.prediction_digest.clone().unwrap();
        assert_eq!(d.len(), 64);
        assert_eq!(r.frozen_at.as_deref(), Some("2024-01-01T12:00:00Z"));
        freeze(&mut r, "2024-01-02T00:00:00Z").unwrap();
        assert_eq!(r.prediction_digest.as_deref(), Some(d.as_str()));
        // frozen_at stays the original insert time
        assert_eq!(r.frozen_at.as_deref(), Some("2024-01-01T12:00:00Z"));
    }

    #[test]
    fn mutated_frozen_fields_are_refused() {
        let mut r = sample();
        freeze(&mut r, "2024-01-01T12:00:00Z").unwrap();
        r.exact_quote = "changed".into();
        let err = freeze(&mut r, "2024-01-01T12:00:00Z").unwrap_err();
        assert_eq!(err.code(), "PredictionMutated");
        let err = require_frozen(&r).unwrap_err();
        assert_eq!(err.code(), "PredictionMutated");
    }

    #[test]
    fn unfrozen_is_refused() {
        let r = sample();
        let err = require_frozen(&r).unwrap_err();
        assert_eq!(err.code(), "UnfrozenPrediction");
        assert_eq!(r.data_class, DataClass::Example);
    }
}
