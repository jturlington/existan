//! Flow metrics / CFD — mirrors `kanban.py` `compute_flow_metrics`.

use crate::models::{BoardColumn, Card, CardTransition};
use chrono::{DateTime, Duration, NaiveDate, Utc};
use serde_json::{json, Map, Value};
use std::collections::HashMap;

pub const METRICS_DAYS_DEFAULT: i64 = 14;
pub const METRICS_DAYS_MIN: i64 = 7;
pub const METRICS_DAYS_MAX: i64 = 90;

/// Parse `days` query: default 14, valid integer 7..=90, else `None`.
pub fn parse_metrics_days(value: Option<&str>) -> Option<i64> {
    match value {
        None | Some("") => Some(METRICS_DAYS_DEFAULT),
        Some(raw) => {
            let parsed: i64 = raw.trim().parse().ok()?;
            if (METRICS_DAYS_MIN..=METRICS_DAYS_MAX).contains(&parsed) {
                Some(parsed)
            } else {
                None
            }
        }
    }
}

fn parse_timestamp(value: Option<&str>) -> Option<DateTime<Utc>> {
    let text = value?.trim();
    if text.is_empty() {
        return None;
    }
    let normalized = if text.ends_with('Z') {
        format!("{}+00:00", &text[..text.len() - 1])
    } else {
        text.to_string()
    };
    DateTime::parse_from_rfc3339(&normalized)
        .or_else(|_| DateTime::parse_from_str(&normalized, "%Y-%m-%dT%H:%M:%S%.f%z"))
        .or_else(|_| DateTime::parse_from_str(&normalized, "%Y-%m-%dT%H:%M:%S%z"))
        .ok()
        .map(|dt| dt.with_timezone(&Utc))
        .or_else(|| {
            // Naive ISO without offset → UTC
            chrono::NaiveDateTime::parse_from_str(&normalized, "%Y-%m-%dT%H:%M:%S%.f")
                .or_else(|_| {
                    chrono::NaiveDateTime::parse_from_str(&normalized, "%Y-%m-%dT%H:%M:%S")
                })
                .ok()
                .map(|ndt| ndt.and_utc())
        })
}

fn hours_between(start: Option<DateTime<Utc>>, end: Option<DateTime<Utc>>) -> Option<f64> {
    let (s, e) = (start?, end?);
    let secs = (e - s).num_milliseconds() as f64 / 1000.0;
    if secs < 0.0 {
        None
    } else {
        Some(secs / 3600.0)
    }
}

fn average(values: &[f64]) -> Option<f64> {
    if values.is_empty() {
        None
    } else {
        Some(values.iter().sum::<f64>() / values.len() as f64)
    }
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

/// Reconstruct each card's column at `at_ts` by undoing later transitions.
pub fn card_positions_at(
    cards: &[Card],
    transitions: &[CardTransition],
    at_ts: DateTime<Utc>,
) -> HashMap<String, String> {
    let mut positions: HashMap<String, String> = HashMap::new();
    for card in cards {
        if let Some(created) = parse_timestamp(card.created_at.as_deref()) {
            if created > at_ts {
                continue;
            }
        }
        if let Some(ref column_id) = card.column_id {
            if !column_id.is_empty() {
                positions.insert(card.id.to_string(), column_id.clone());
            }
        }
    }

    let mut later: Vec<&CardTransition> = transitions
        .iter()
        .filter(|row| {
            parse_timestamp(Some(row.moved_at.as_str()))
                .map(|t| t > at_ts)
                .unwrap_or(false)
        })
        .collect();
    later.sort_by(|a, b| {
        let ta = parse_timestamp(Some(a.moved_at.as_str())).unwrap_or(DateTime::<Utc>::MIN_UTC);
        let tb = parse_timestamp(Some(b.moved_at.as_str())).unwrap_or(DateTime::<Utc>::MIN_UTC);
        tb.cmp(&ta).then_with(|| b.id.cmp(&a.id))
    });

    for row in later {
        let card_key = row.card_id.to_string();
        match &row.from_column_id {
            None => {
                positions.remove(&card_key);
            }
            Some(from) if from.is_empty() => {
                positions.remove(&card_key);
            }
            Some(from) => {
                positions.insert(card_key, from.clone());
            }
        }
    }
    positions
}

pub fn build_cfd_series(
    columns: &[BoardColumn],
    cards: &[Card],
    transitions: &[CardTransition],
    days: i64,
    end_date: NaiveDate,
) -> Vec<Value> {
    let days = days.max(1);
    let column_ids: Vec<String> = columns.iter().map(|c| c.id.clone()).collect();
    let mut series = Vec::with_capacity(days as usize);
    for offset in 0..days {
        let day = end_date - Duration::days(days - 1 - offset);
        let at_ts = day
            .and_hms_micro_opt(23, 59, 59, 999_999)
            .unwrap()
            .and_utc();
        let positions = card_positions_at(cards, transitions, at_ts);
        let mut counts: Map<String, Value> = Map::new();
        for id in &column_ids {
            counts.insert(id.clone(), json!(0));
        }
        for column_id in positions.values() {
            if let Some(v) = counts.get_mut(column_id) {
                if let Some(n) = v.as_i64() {
                    *v = json!(n + 1);
                }
            }
        }
        series.push(json!({
            "date": day.format("%Y-%m-%d").to_string(),
            "counts": counts,
        }));
    }
    series
}

/// Compute summary KPIs, CFD, and per-column health for a project window.
pub fn compute_flow_metrics(
    columns: &[BoardColumn],
    cards: &[Card],
    transitions: &[CardTransition],
    days: i64,
    now: DateTime<Utc>,
) -> Value {
    let days = days.max(1);
    let window_start = now - Duration::days(days);

    let mut wip_count = 0i64;
    let mut blocked_count = 0i64;
    let mut completed_count = 0i64;
    let mut cycle_hours: Vec<f64> = Vec::new();
    let mut lead_hours: Vec<f64> = Vec::new();

    for card in cards {
        let stage = card
            .stage_type
            .as_deref()
            .or_else(|| {
                columns
                    .iter()
                    .find(|c| Some(c.id.as_str()) == card.column_id.as_deref())
                    .map(|c| c.stage_type.as_str())
            })
            .unwrap_or("active");
        if stage != "done" {
            wip_count += 1;
        }
        if card.is_blocked.unwrap_or(false) {
            blocked_count += 1;
        }
        if let Some(completed_at) = parse_timestamp(card.completed_at.as_deref()) {
            if completed_at >= window_start {
                completed_count += 1;
                let started_at = parse_timestamp(card.started_at.as_deref());
                let created_at = parse_timestamp(card.created_at.as_deref());
                if let Some(cycle) = hours_between(started_at, Some(completed_at)) {
                    cycle_hours.push(cycle);
                }
                if let Some(lead) = hours_between(created_at, Some(completed_at)) {
                    lead_hours.push(lead);
                }
            }
        }
    }

    let weeks = days as f64 / 7.0;
    let throughput = if weeks > 0.0 {
        completed_count as f64 / weeks
    } else {
        0.0
    };

    let mut card_counts: HashMap<String, i64> =
        columns.iter().map(|c| (c.id.clone(), 0i64)).collect();
    let mut dwell_hours: HashMap<String, Vec<f64>> =
        columns.iter().map(|c| (c.id.clone(), Vec::new())).collect();

    for card in cards {
        let Some(ref col_id) = card.column_id else {
            continue;
        };
        if !card_counts.contains_key(col_id) {
            continue;
        }
        *card_counts.get_mut(col_id).unwrap() += 1;
        let entered = parse_timestamp(card.entered_column_at.as_deref())
            .or_else(|| parse_timestamp(card.created_at.as_deref()));
        if let Some(dwell) = hours_between(entered, Some(now)) {
            dwell_hours.get_mut(col_id).unwrap().push(dwell);
        }
    }

    let mut sorted_cols: Vec<&BoardColumn> = columns.iter().collect();
    sorted_cols.sort_by(|a, b| {
        a.position
            .partial_cmp(&b.position)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.created_at.cmp(&b.created_at))
            .then_with(|| a.id.cmp(&b.id))
    });

    let mut column_rows = Vec::new();
    for col in sorted_cols {
        let count = *card_counts.get(&col.id).unwrap_or(&0);
        let wip_limit = col.wip_limit;
        let over_wip = wip_limit.map(|lim| count > lim).unwrap_or(false);
        let avg_dwell = average(dwell_hours.get(&col.id).map(|v| v.as_slice()).unwrap_or(&[]));
        column_rows.push(json!({
            "id": col.id,
            "name": col.name,
            "stage_type": col.stage_type,
            "wip_limit": wip_limit,
            "card_count": count,
            "over_wip": over_wip,
            "avg_dwell_hours": avg_dwell.map(round2),
        }));
    }

    let end_date = now.date_naive();
    let cfd = build_cfd_series(columns, cards, transitions, days, end_date);
    let avg_cycle = average(&cycle_hours);
    let avg_lead = average(&lead_hours);

    json!({
        "summary": {
            "wip_count": wip_count,
            "completed_count": completed_count,
            "blocked_count": blocked_count,
            "avg_cycle_time_hours": avg_cycle.map(round2),
            "avg_lead_time_hours": avg_lead.map(round2),
            "throughput_per_week": round2(throughput),
        },
        "cfd": cfd,
        "columns": column_rows,
        "days": days,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{BoardColumn, Card, CardTransition};

    fn col(id: &str, name: &str, stage: &str, pos: f64, wip: Option<i64>) -> BoardColumn {
        BoardColumn {
            id: id.into(),
            project_id: 1,
            name: name.into(),
            slug: Some(name.to_ascii_lowercase().replace(' ', "-")),
            position: pos,
            wip_limit: wip,
            stage_type: stage.into(),
            created_at: Some("2026-01-01T00:00:00.000Z".into()),
        }
    }

    fn card(
        id: i64,
        column_id: &str,
        stage: &str,
        created: &str,
        entered: &str,
        started: Option<&str>,
        completed: Option<&str>,
        blocked: bool,
    ) -> Card {
        Card {
            id,
            project_id: Some(1),
            title: format!("Card {id}"),
            description: Some(String::new()),
            status: "todo".into(),
            created_at: Some(created.into()),
            column_id: Some(column_id.into()),
            position: Some(1000.0),
            display_key: Some(format!("GEN-{id}")),
            work_type: Some("feature".into()),
            class_of_service: Some("standard".into()),
            estimate: None,
            due_date: None,
            is_blocked: Some(blocked),
            blocker_reason: None,
            acceptance_criteria: None,
            entered_column_at: Some(entered.into()),
            started_at: started.map(|s| s.into()),
            completed_at: completed.map(|s| s.into()),
            updated_at: Some(created.into()),
            assignee_type: None,
            assignee_id: None,
            assignee_name: None,
            tags: vec![],
            subtask_done_count: Some(0),
            subtask_total_count: Some(0),
            comment_count: Some(0),
            metadata: serde_json::json!({}),
            stage_type: Some(stage.into()),
            claimed_by: None,
            claimed_by_label: None,
            claimed_at: None,
            lease_expires_at: None,
            is_claimed: false,
        }
    }

    #[test]
    fn parse_metrics_days_bounds() {
        assert_eq!(parse_metrics_days(None), Some(14));
        assert_eq!(parse_metrics_days(Some("7")), Some(7));
        assert_eq!(parse_metrics_days(Some("90")), Some(90));
        assert_eq!(parse_metrics_days(Some("6")), None);
        assert_eq!(parse_metrics_days(Some("91")), None);
        assert_eq!(parse_metrics_days(Some("abc")), None);
    }

    #[test]
    fn cfd_undoes_later_transitions() {
        let columns = vec![
            col("todo", "To Do", "backlog", 1000.0, None),
            col("doing", "Doing", "active", 2000.0, Some(1)),
            col("done", "Done", "done", 3000.0, None),
        ];
        let cards = vec![card(
            1,
            "doing",
            "active",
            "2026-03-01T00:00:00Z",
            "2026-03-10T00:00:00Z",
            Some("2026-03-10T00:00:00Z"),
            None,
            false,
        )];
        let transitions = vec![CardTransition {
            id: "t1".into(),
            card_id: 1,
            from_column_id: Some("todo".into()),
            to_column_id: "doing".into(),
            moved_by_type: "user".into(),
            moved_by_id: "u1".into(),
            moved_at: "2026-03-10T12:00:00Z".into(),
        }];
        let end = NaiveDate::from_ymd_opt(2026, 3, 11).unwrap();
        let series = build_cfd_series(&columns, &cards, &transitions, 3, end);
        assert_eq!(series.len(), 3);
        // Before move (Mar 9 end-of-day): still on todo
        assert_eq!(series[0]["counts"]["todo"], 1);
        assert_eq!(series[0]["counts"]["doing"], 0);
        // After move (Mar 10/11): on doing
        assert_eq!(series[1]["counts"]["doing"], 1);
        assert_eq!(series[2]["counts"]["doing"], 1);
    }

    #[test]
    fn kpis_and_over_wip() {
        let columns = vec![
            col("todo", "To Do", "backlog", 1000.0, None),
            col("doing", "Doing", "active", 2000.0, Some(1)),
            col("done", "Done", "done", 3000.0, None),
        ];
        let now = DateTime::parse_from_rfc3339("2026-03-15T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let cards = vec![
            card(
                1,
                "doing",
                "active",
                "2026-03-01T00:00:00Z",
                "2026-03-10T00:00:00Z",
                Some("2026-03-10T00:00:00Z"),
                None,
                true,
            ),
            card(
                2,
                "doing",
                "active",
                "2026-03-02T00:00:00Z",
                "2026-03-11T00:00:00Z",
                Some("2026-03-11T00:00:00Z"),
                None,
                false,
            ),
            card(
                3,
                "done",
                "done",
                "2026-03-01T00:00:00Z",
                "2026-03-12T00:00:00Z",
                Some("2026-03-08T00:00:00Z"),
                Some("2026-03-12T00:00:00Z"),
                false,
            ),
        ];
        let metrics = compute_flow_metrics(&columns, &cards, &[], 14, now);
        assert_eq!(metrics["summary"]["wip_count"], 2);
        assert_eq!(metrics["summary"]["blocked_count"], 1);
        assert_eq!(metrics["summary"]["completed_count"], 1);
        assert!(metrics["summary"]["throughput_per_week"].as_f64().unwrap() > 0.0);
        let doing = metrics["columns"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["id"] == "doing")
            .unwrap();
        assert_eq!(doing["card_count"], 2);
        assert_eq!(doing["over_wip"], true);
        assert_eq!(metrics["days"], 14);
        assert_eq!(metrics["cfd"].as_array().unwrap().len(), 14);
    }
}
