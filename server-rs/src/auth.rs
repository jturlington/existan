//! Local SQLite auth helpers: mode detection, Argon2id passwords, session tokens/cookies.

use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
use axum::http::header::{HeaderMap, SET_COOKIE};
use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use rand::RngCore;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

pub const SESSION_COOKIE: &str = "existan_session";
pub const SESSION_TTL_SECS: i64 = 60 * 60 * 24 * 30; // 30 days
pub const INVITE_TTL_SECS: i64 = 60 * 60 * 24 * 7; // 7 days
pub const MIN_PASSWORD_LEN: usize = 6;

#[derive(Debug, Clone)]
pub struct AuthConfig {
    pub enabled: bool,
    pub cookie_secure: bool,
}

impl AuthConfig {
    /// Auth enabled when `EXISTAN_AUTH=1|true`, or when host is non-loopback unless
    /// explicitly `EXISTAN_AUTH=0|false`.
    pub fn from_env(host: &str) -> Self {
        let auth_raw = std::env::var("EXISTAN_AUTH").ok();
        let enabled = match auth_raw
            .as_deref()
            .map(str::trim)
            .map(|s| s.to_ascii_lowercase())
            .as_deref()
        {
            Some("1") | Some("true") | Some("yes") | Some("on") => true,
            Some("0") | Some("false") | Some("no") | Some("off") => false,
            _ => !is_loopback_host(host),
        };
        let cookie_secure = matches!(
            std::env::var("EXISTAN_COOKIE_SECURE")
                .ok()
                .as_deref()
                .map(str::trim)
                .map(|s| s.to_ascii_lowercase())
                .as_deref(),
            Some("1") | Some("true") | Some("yes") | Some("on")
        );
        Self {
            enabled,
            cookie_secure,
        }
    }
}

pub fn is_loopback_host(host: &str) -> bool {
    let h = host.trim().trim_start_matches('[').trim_end_matches(']');
    matches!(h, "127.0.0.1" | "localhost" | "::1" | "0:0:0:0:0:0:0:1")
}

pub fn request_wants_secure_cookie(headers: &HeaderMap, config_secure: bool) -> bool {
    if config_secure {
        return true;
    }
    headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.split(',').next().unwrap_or(s).trim().eq_ignore_ascii_case("https"))
        .unwrap_or(false)
}

pub fn hash_password(password: &str) -> Result<String, String> {
    let salt = SaltString::generate(&mut rand::thread_rng());
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| format!("password hash failed: {e}"))
}

pub fn verify_password(password: &str, password_hash: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(password_hash) else {
        return false;
    };
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

pub fn hash_token(raw: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(raw.as_bytes());
    hex::encode(hasher.finalize())
}

pub fn generate_token() -> String {
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

pub fn generate_invite_code() -> String {
    let mut bytes = [0u8; 24];
    rand::thread_rng().fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

pub fn parse_cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let cookie = headers.get(axum::http::header::COOKIE)?.to_str().ok()?;
    for part in cookie.split(';') {
        let part = part.trim();
        if let Some((k, v)) = part.split_once('=') {
            if k.trim() == name {
                let v = v.trim();
                if !v.is_empty() {
                    return Some(v);
                }
            }
        }
    }
    None
}

pub fn session_set_cookie(token: &str, max_age: i64, secure: bool) -> HeaderValue {
    let mut value = format!(
        "{SESSION_COOKIE}={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age={max_age}"
    );
    if secure {
        value.push_str("; Secure");
    }
    HeaderValue::from_str(&value).expect("session cookie header")
}

pub fn session_clear_cookie(secure: bool) -> HeaderValue {
    let mut value =
        format!("{SESSION_COOKIE}=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0");
    if secure {
        value.push_str("; Secure");
    }
    HeaderValue::from_str(&value).expect("clear cookie header")
}

pub fn json_with_cookie(status: StatusCode, body: Value, set_cookie: HeaderValue) -> Response {
    let mut res = (status, Json(body)).into_response();
    res.headers_mut().insert(SET_COOKIE, set_cookie);
    res
}

pub fn validate_password(password: &str) -> Result<(), String> {
    if password.len() < MIN_PASSWORD_LEN {
        return Err(format!(
            "Password must be at least {MIN_PASSWORD_LEN} characters."
        ));
    }
    Ok(())
}

pub fn validate_role(role: &str) -> Result<&str, String> {
    match role.trim() {
        "admin" | "member" | "viewer" => Ok(role.trim()),
        _ => Err("role must be admin, member, or viewer.".into()),
    }
}

pub fn normalize_email(email: &str) -> Result<String, String> {
    let trimmed = email.trim().to_ascii_lowercase();
    if trimmed.is_empty() || !trimmed.contains('@') || trimmed.len() > 320 {
        return Err("A valid email is required.".into());
    }
    Ok(trimmed)
}

pub fn user_json(id: &str, email: &str, role: &str, display_name: &str) -> Value {
    json!({
        "id": id,
        "email": email,
        "role": role,
        "display_name": display_name,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_detection() {
        assert!(is_loopback_host("127.0.0.1"));
        assert!(is_loopback_host("localhost"));
        assert!(is_loopback_host("::1"));
        assert!(!is_loopback_host("0.0.0.0"));
        assert!(!is_loopback_host("192.168.1.1"));
    }

    #[test]
    fn password_roundtrip() {
        let hash = hash_password("secret123").unwrap();
        assert!(verify_password("secret123", &hash));
        assert!(!verify_password("wrong", &hash));
    }

    #[test]
    fn token_hash_stable() {
        assert_eq!(hash_token("abc"), hash_token("abc"));
        assert_ne!(hash_token("abc"), hash_token("abd"));
    }
}
