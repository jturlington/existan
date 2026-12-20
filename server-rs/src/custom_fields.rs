//! Install-level custom field definitions and metadata validation.

use crate::db::DbError;
use crate::models::{CustomFieldDefinition, CustomFieldEntity, CustomFieldType};
use serde_json::{json, Map, Value};
use std::collections::HashMap;

const KEY_RE: &str = r"^[a-z][a-z0-9_]*$";

/// Slugify a label into a field key (`^[a-z][a-z0-9_]*$`).
pub fn slugify_key(label: &str) -> String {
    let mut out = String::new();
    let mut last_us = false;
    for ch in label.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            last_us = false;
        } else if !out.is_empty() && !last_us {
            out.push('_');
            last_us = true;
        }
    }
    while out.ends_with('_') {
        out.pop();
    }
    // Strip leading digits / underscores so the key always starts with a letter.
    let trimmed: String = out
        .chars()
        .skip_while(|c| !c.is_ascii_lowercase())
        .collect();
    if trimmed.is_empty() {
        "field".into()
    } else {
        trimmed
    }
}

pub fn validate_key(key: &str) -> Result<(), DbError> {
    let ok = key.len() <= 64
        && key
            .chars()
            .enumerate()
            .all(|(i, c)| {
                if i == 0 {
                    c.is_ascii_lowercase()
                } else {
                    c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'
                }
            });
    if !ok {
        return Err(DbError::BadRequest(format!(
            "key must match {KEY_RE} (got '{key}')."
        )));
    }
    Ok(())
}

pub fn parse_options_json(raw: &str) -> Result<Vec<String>, DbError> {
    let value: Value = serde_json::from_str(raw).unwrap_or_else(|_| json!([]));
    let arr = value.as_array().ok_or_else(|| {
        DbError::BadRequest("options_json must be a JSON array of strings.".into())
    })?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(s) = item.as_str() else {
            return Err(DbError::BadRequest(
                "options must be an array of strings.".into(),
            ));
        };
        let t = s.trim();
        if !t.is_empty() {
            out.push(t.to_string());
        }
    }
    Ok(out)
}

pub fn options_to_json(options: &[String]) -> String {
    serde_json::to_string(options).unwrap_or_else(|_| "[]".into())
}

pub fn parse_metadata_text(raw: &str) -> Value {
    match serde_json::from_str::<Value>(raw) {
        Ok(Value::Object(map)) => Value::Object(map),
        _ => json!({}),
    }
}

pub fn metadata_to_text(value: &Value) -> String {
    match value {
        Value::Object(_) => serde_json::to_string(value).unwrap_or_else(|_| "{}".into()),
        _ => "{}".into(),
    }
}

fn is_empty_value(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::String(s) => s.trim().is_empty(),
        Value::Array(a) => a.is_empty(),
        Value::Object(o) => o.is_empty(),
        _ => false,
    }
}

fn validate_url(s: &str) -> Result<(), DbError> {
    let t = s.trim();
    if !(t.starts_with("http://") || t.starts_with("https://")) {
        return Err(DbError::BadRequest(format!(
            "url must start with http:// or https:// (got '{t}')."
        )));
    }
    // Basic parse: reject whitespace / clearly broken URLs.
    if t.contains(char::is_whitespace) || t.len() < 8 {
        return Err(DbError::BadRequest(format!("Invalid url '{t}'.")));
    }
    Ok(())
}

fn coerce_number(value: &Value) -> Result<f64, DbError> {
    match value {
        Value::Number(n) => n.as_f64().filter(|f| f.is_finite()).ok_or_else(|| {
            DbError::BadRequest("number must be a finite JSON number.".into())
        }),
        Value::String(s) => {
            let t = s.trim();
            t.parse::<f64>()
                .ok()
                .filter(|f| f.is_finite())
                .ok_or_else(|| {
                    DbError::BadRequest(format!("number must be numeric (got '{t}')."))
                })
        }
        _ => Err(DbError::BadRequest(
            "number must be a JSON number or numeric string.".into(),
        )),
    }
}

fn validate_field_value(
    def: &CustomFieldDefinition,
    value: &Value,
) -> Result<Option<Value>, DbError> {
    if is_empty_value(value) {
        return Ok(None);
    }
    match def.field_type {
        CustomFieldType::Text => {
            let Some(s) = value.as_str() else {
                return Err(DbError::BadRequest(format!(
                    "Field '{}' ({}) must be a string.",
                    def.label, def.key
                )));
            };
            Ok(Some(Value::String(s.to_string())))
        }
        CustomFieldType::Url => {
            let Some(s) = value.as_str() else {
                return Err(DbError::BadRequest(format!(
                    "Field '{}' ({}) must be a URL string.",
                    def.label, def.key
                )));
            };
            validate_url(s).map_err(|e| match e {
                DbError::BadRequest(msg) => DbError::BadRequest(format!(
                    "Field '{}' ({}): {msg}",
                    def.label, def.key
                )),
                other => other,
            })?;
            Ok(Some(Value::String(s.trim().to_string())))
        }
        CustomFieldType::Number => {
            let n = coerce_number(value).map_err(|e| match e {
                DbError::BadRequest(msg) => DbError::BadRequest(format!(
                    "Field '{}' ({}): {msg}",
                    def.label, def.key
                )),
                other => other,
            })?;
            Ok(Some(json!(n)))
        }
        CustomFieldType::Boolean => {
            let b = match value {
                Value::Bool(b) => *b,
                other => {
                    return Err(DbError::BadRequest(format!(
                        "Field '{}' ({}) must be a boolean (got {other}).",
                        def.label, def.key
                    )));
                }
            };
            Ok(Some(Value::Bool(b)))
        }
        CustomFieldType::Select => {
            let Some(s) = value.as_str() else {
                return Err(DbError::BadRequest(format!(
                    "Field '{}' ({}) must be a string option.",
                    def.label, def.key
                )));
            };
            let t = s.trim();
            if !def.options.iter().any(|o| o == t) {
                return Err(DbError::BadRequest(format!(
                    "Field '{}' ({}) must be one of: {}.",
                    def.label,
                    def.key,
                    def.options.join(", ")
                )));
            }
            Ok(Some(Value::String(t.to_string())))
        }
    }
}

fn required_is_set(_def: &CustomFieldDefinition, value: Option<&Value>) -> bool {
    match value {
        None => false,
        Some(Value::Null) => false,
        Some(Value::String(s)) if s.trim().is_empty() => false,
        Some(Value::Bool(_)) => true, // explicit true or false counts
        Some(Value::Number(_)) => true,
        Some(v) if is_empty_value(v) => false,
        Some(_) => true,
    }
}

/// Validate + apply metadata for create (enforce all active required fields).
/// `incoming` is the optional body metadata object (defaults to `{}`).
pub fn apply_metadata_create(
    entity: CustomFieldEntity,
    definitions: &[CustomFieldDefinition],
    incoming: Option<&Value>,
) -> Result<Value, DbError> {
    let active: Vec<&CustomFieldDefinition> = definitions
        .iter()
        .filter(|d| d.entity_type == entity && d.archived_at.is_none())
        .collect();
    let by_key: HashMap<&str, &CustomFieldDefinition> =
        active.iter().map(|d| (d.key.as_str(), *d)).collect();

    let mut out = Map::new();
    if let Some(Value::Object(map)) = incoming {
        for (key, value) in map {
            if let Some(def) = by_key.get(key.as_str()) {
                if let Some(normalized) = validate_field_value(def, value)? {
                    out.insert(key.clone(), normalized);
                }
            } else if !is_empty_value(value) {
                // Unknown / archived keys: keep as-is so clients aren't blocked.
                out.insert(key.clone(), value.clone());
            }
        }
    } else if let Some(v) = incoming {
        if !matches!(v, Value::Null) && !matches!(v, Value::Object(_)) {
            return Err(DbError::BadRequest(
                "metadata must be a JSON object.".into(),
            ));
        }
    }

    let mut missing = Vec::new();
    for def in &active {
        if def.required && !required_is_set(def, out.get(&def.key)) {
            missing.push(format!("{} ({})", def.label, def.key));
        }
    }
    if !missing.is_empty() {
        return Err(DbError::BadRequest(format!(
            "Missing required custom field(s): {}.",
            missing.join(", ")
        )));
    }
    Ok(Value::Object(out))
}

/// Merge submitted metadata into existing for PATCH.
/// - Absent `incoming` → leave `existing` unchanged (no required enforcement).
/// - Present object → merge keys; clearing a required active field is rejected.
/// - Unrelated PATCH bodies omit metadata entirely so legacy cards stay movable.
pub fn apply_metadata_patch(
    entity: CustomFieldEntity,
    definitions: &[CustomFieldDefinition],
    existing: &Value,
    incoming: Option<&Value>,
) -> Result<Option<Value>, DbError> {
    let Some(incoming) = incoming else {
        return Ok(None);
    };
    let Value::Object(patch_map) = incoming else {
        if matches!(incoming, Value::Null) {
            // Explicit null treated as empty object merge (no clears of required).
            return Ok(Some(existing.clone()));
        }
        return Err(DbError::BadRequest(
            "metadata must be a JSON object.".into(),
        ));
    };

    let active: Vec<&CustomFieldDefinition> = definitions
        .iter()
        .filter(|d| d.entity_type == entity && d.archived_at.is_none())
        .collect();
    let by_key: HashMap<&str, &CustomFieldDefinition> =
        active.iter().map(|d| (d.key.as_str(), *d)).collect();

    let mut out = match existing {
        Value::Object(m) => m.clone(),
        _ => Map::new(),
    };

    for (key, value) in patch_map {
        if let Some(def) = by_key.get(key.as_str()) {
            match validate_field_value(def, value)? {
                Some(normalized) => {
                    out.insert(key.clone(), normalized);
                }
                None => {
                    if def.required {
                        return Err(DbError::BadRequest(format!(
                            "Cannot clear required custom field '{}' ({}).",
                            def.label, def.key
                        )));
                    }
                    out.remove(key);
                }
            }
        } else if is_empty_value(value) {
            out.remove(key);
        } else {
            out.insert(key.clone(), value.clone());
        }
    }

    Ok(Some(Value::Object(out)))
}

pub fn parse_entity_type(raw: &str) -> Result<CustomFieldEntity, DbError> {
    match raw.trim() {
        "project" => Ok(CustomFieldEntity::Project),
        "card" => Ok(CustomFieldEntity::Card),
        other => Err(DbError::BadRequest(format!(
            "entity_type must be 'project' or 'card' (got '{other}')."
        ))),
    }
}

pub fn parse_field_type(raw: &str) -> Result<CustomFieldType, DbError> {
    match raw.trim() {
        "text" => Ok(CustomFieldType::Text),
        "url" => Ok(CustomFieldType::Url),
        "number" => Ok(CustomFieldType::Number),
        "boolean" => Ok(CustomFieldType::Boolean),
        "select" => Ok(CustomFieldType::Select),
        other => Err(DbError::BadRequest(format!(
            "field_type must be text|url|number|boolean|select (got '{other}')."
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugify_basic() {
        assert_eq!(slugify_key("Priority Score"), "priority_score");
        assert_eq!(slugify_key("  Env! "), "env");
        assert_eq!(slugify_key("123 Start"), "start");
        assert_eq!(validate_key("env").is_ok(), true);
        assert_eq!(validate_key("1bad").is_err(), true);
    }
}
