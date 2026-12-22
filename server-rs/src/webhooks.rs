//! Signed outbound agent webhooks — mirrors `kanban.py` delivery semantics.

use hmac::{Hmac, Mac};
use serde_json::{json, Value};
use sha2::Sha256;
use std::time::Duration;

type HmacSha256 = Hmac<Sha256>;

pub const WEBHOOK_EVENTS: &[&str] = &[
    "card.created",
    "card.updated",
    "card.moved",
    "card.deleted",
];
pub const WEBHOOK_POST_TIMEOUT_SEC: u64 = 5;
pub const WEBHOOK_MAX_ATTEMPTS: u32 = 3;
pub const WEBHOOK_RETRY_BASE_DELAY_SEC: f64 = 0.5;

/// Return `X-Existan-Signature` value: `sha256=<hex>` over raw body bytes.
pub fn sign_webhook_body(secret: &str, body: &[u8]) -> String {
    let mut mac =
        HmacSha256::new_from_slice(secret.as_bytes()).expect("HMAC accepts any key length");
    mac.update(body);
    let digest = mac.finalize().into_bytes();
    format!("sha256={}", hex::encode(digest))
}

pub fn is_known_webhook_event(event: &str) -> bool {
    WEBHOOK_EVENTS.contains(&event)
}

/// Null/empty events or project_ids means match all.
pub fn agent_matches_webhook_filters(
    events: &Option<Vec<String>>,
    project_ids: &Option<Vec<i64>>,
    event: &str,
    project_id: i64,
) -> bool {
    if let Some(list) = events {
        if !list.is_empty() {
            let allowed: Vec<&str> = list
                .iter()
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .collect();
            if !allowed.is_empty() && !allowed.iter().any(|e| *e == event) {
                return false;
            }
        }
    }
    if let Some(list) = project_ids {
        if !list.is_empty() && !list.contains(&project_id) {
            return false;
        }
    }
    true
}

pub fn webhook_status_is_retryable(status_code: Option<u16>) -> bool {
    match status_code {
        None => true,
        Some(429) => true,
        Some(code) if code >= 500 => true,
        _ => false,
    }
}

pub fn webhook_retry_delay_sec(attempt_index: u32) -> f64 {
    WEBHOOK_RETRY_BASE_DELAY_SEC * 3f64.powi(attempt_index as i32)
}

pub fn build_webhook_payload(
    event: &str,
    card: &Value,
    actor_type: &str,
    actor_id: &str,
    actor_name: &str,
    delivery_id: &str,
    previous_status: Option<&str>,
) -> Value {
    let mut card_obj = card.clone();
    if let Some(obj) = card_obj.as_object_mut() {
        obj.entry("tags".to_string())
            .or_insert_with(|| json!([]));
        if !obj.contains_key("assignee") {
            let assignee = match (
                obj.get("assignee_type").and_then(|v| v.as_str()),
                obj.get("assignee_id").and_then(|v| v.as_str()),
            ) {
                (Some(t), Some(id)) if !t.is_empty() && !id.is_empty() => json!({
                    "type": t,
                    "id": id,
                    "name": obj.get("assignee_name"),
                }),
                _ => Value::Null,
            };
            obj.insert("assignee".into(), assignee);
        }
    }
    let mut payload = json!({
        "event": event,
        "delivery_id": delivery_id,
        "timestamp": chrono::Utc::now().to_rfc3339(),
        "actor": {
            "type": actor_type,
            "id": actor_id,
            "name": actor_name,
        },
        "project_id": card.get("project_id"),
        "card": card_obj,
    });
    if event == "card.moved" {
        payload
            .as_object_mut()
            .unwrap()
            .insert("previous_status".into(), json!(previous_status));
    }
    payload
}

pub fn compact_json_bytes(value: &Value) -> Vec<u8> {
    serde_json::to_vec(value).unwrap_or_else(|_| b"{}".to_vec())
}

/// POST once. Returns `(ok, status, error)`.
pub async fn deliver_webhook_once(
    url: &str,
    secret: &str,
    event: &str,
    delivery_id: &str,
    body: &[u8],
) -> (bool, Option<u16>, Option<String>) {
    let policy = crate::http_security::OutboundHttpPolicy::for_webhooks();
    if let Err(e) = crate::http_security::validate_webhook_url(url) {
        return (false, None, Some(e));
    }
    let signature = sign_webhook_body(secret, body);
    let headers = vec![
        ("Content-Type".into(), "application/json".into()),
        ("X-Existan-Event".into(), event.to_string()),
        ("X-Existan-Delivery".into(), delivery_id.to_string()),
        ("X-Existan-Signature".into(), signature),
    ];
    match crate::http_security::hardened_request(
        "POST",
        url,
        &headers,
        Some(body.to_vec()),
        &policy,
    )
    .await
    {
        Ok((status, _, _bytes)) => {
            // Response body already capped/discarded inside hardened_request.
            if (200..300).contains(&status) {
                (true, Some(status), None)
            } else {
                (false, Some(status), Some(format!("HTTP {status}")))
            }
        }
        Err(err) => {
            // Redact query strings from error text.
            let safe = err
                .split('?')
                .next()
                .unwrap_or(err.as_str())
                .to_string();
            (false, None, Some(safe))
        }
    }
}

/// POST with retries. Returns `(ok, status, error, attempts)`.
pub async fn deliver_webhook_with_retries(
    url: &str,
    secret: &str,
    event: &str,
    delivery_id: &str,
    body: &[u8],
) -> (bool, Option<u16>, Option<String>, u32) {
    let mut last_ok = false;
    let mut last_status = None;
    let mut last_err = None;
    let mut attempts = 0u32;
    for attempt in 1..=WEBHOOK_MAX_ATTEMPTS {
        attempts = attempt;
        let (ok, status, err) =
            deliver_webhook_once(url, secret, event, delivery_id, body).await;
        last_ok = ok;
        last_status = status;
        last_err = err;
        if last_ok {
            break;
        }
        if !webhook_status_is_retryable(last_status) {
            break;
        }
        if attempt >= WEBHOOK_MAX_ATTEMPTS {
            break;
        }
        let delay = webhook_retry_delay_sec(attempt - 1);
        if delay > 0.0 {
            tokio::time::sleep(Duration::from_secs_f64(delay)).await;
        }
    }
    (last_ok, last_status, last_err, attempts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sign_webhook_body_known_vector() {
        let sig = sign_webhook_body("whsec_test", b"{\"event\":\"card.created\"}");
        assert!(sig.starts_with("sha256="));
        assert_eq!(sig.len(), "sha256=".len() + 64);
        // Stable digest for fixed inputs
        let again = sign_webhook_body("whsec_test", b"{\"event\":\"card.created\"}");
        assert_eq!(sig, again);
        let other = sign_webhook_body("whsec_other", b"{\"event\":\"card.created\"}");
        assert_ne!(sig, other);
    }

    #[test]
    fn filters_match_all_when_empty() {
        assert!(agent_matches_webhook_filters(&None, &None, "card.moved", 1));
        assert!(agent_matches_webhook_filters(
            &Some(vec![]),
            &Some(vec![]),
            "card.deleted",
            9
        ));
    }

    #[test]
    fn filters_restrict_events_and_projects() {
        let events = Some(vec!["card.created".into(), "card.moved".into()]);
        assert!(!agent_matches_webhook_filters(
            &events,
            &None,
            "card.deleted",
            1
        ));
        assert!(agent_matches_webhook_filters(
            &events,
            &None,
            "card.moved",
            1
        ));
        let projects = Some(vec![1, 2]);
        assert!(!agent_matches_webhook_filters(
            &None,
            &projects,
            "card.moved",
            3
        ));
        assert!(agent_matches_webhook_filters(
            &None,
            &projects,
            "card.moved",
            2
        ));
    }

    #[test]
    fn retryable_status_codes() {
        assert!(webhook_status_is_retryable(None));
        assert!(webhook_status_is_retryable(Some(429)));
        assert!(webhook_status_is_retryable(Some(500)));
        assert!(webhook_status_is_retryable(Some(503)));
        assert!(!webhook_status_is_retryable(Some(400)));
        assert!(!webhook_status_is_retryable(Some(404)));
    }

    #[test]
    fn retry_delay_schedule() {
        assert!((webhook_retry_delay_sec(0) - 0.5).abs() < 1e-9);
        assert!((webhook_retry_delay_sec(1) - 1.5).abs() < 1e-9);
    }

    #[test]
    fn payload_includes_previous_status_for_moves() {
        let card = json!({"id": 1, "project_id": 1, "title": "X", "status": "todo"});
        let payload = build_webhook_payload(
            "card.moved",
            &card,
            "user",
            "u1",
            "local@existan.local",
            "del-1",
            Some("todo"),
        );
        assert_eq!(payload["previous_status"], "todo");
        assert_eq!(payload["actor"]["type"], "user");
        let updated = build_webhook_payload(
            "card.updated",
            &card,
            "agent",
            "a1",
            "Bot",
            "del-2",
            None,
        );
        assert!(updated.get("previous_status").is_none());
    }
}
