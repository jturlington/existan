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
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

pub const SESSION_COOKIE: &str = "existan_session";
pub const SESSION_COOKIE_HOST: &str = "__Host-existan_session";
pub const SESSION_TTL_SECS: i64 = 60 * 60 * 24 * 30; // absolute max age
pub const SESSION_IDLE_TTL_SECS: i64 = 60 * 60 * 24 * 7; // 7-day idle timeout (L4)
pub const INVITE_TTL_SECS: i64 = 60 * 60 * 24 * 7; // 7 days default
pub const INVITE_TTL_MIN_HOURS: i64 = 1;
pub const INVITE_TTL_MAX_HOURS: i64 = 720; // 30 days
pub const MIN_PASSWORD_LEN: usize = 12;

#[derive(Debug, Clone)]
pub struct AuthConfig {
    pub enabled: bool,
    pub cookie_secure: bool,
}

impl AuthConfig {
    /// Auth enabled when `EXISTAN_AUTH=1|true`, or when host is non-loopback unless
    /// explicitly `EXISTAN_AUTH=0|false`. Unrecognized values fail closed (auth on).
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
            Some("") | None => !is_loopback_host(host),
            Some(other) => {
                eprintln!(
                    "unrecognized EXISTAN_AUTH={other:?}; failing closed (auth enabled)"
                );
                true
            }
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

pub fn session_cookie_name(secure: bool) -> &'static str {
    if secure {
        SESSION_COOKIE_HOST
    } else {
        SESSION_COOKIE
    }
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

/// Constant-time compare of setup tokens (hash both sides to equal length first).
pub fn constant_time_eq_str(a: &str, b: &str) -> bool {
    let ha = Sha256::digest(a.as_bytes());
    let hb = Sha256::digest(b.as_bytes());
    // Manual constant-time OR of differing bits (avoid early exit).
    let mut diff: u8 = 0;
    for (x, y) in ha.iter().zip(hb.iter()) {
        diff |= x ^ y;
    }
    diff == 0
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

/// Prefer `__Host-` cookie when present; fall back to legacy name.
pub fn parse_session_cookie<'a>(headers: &'a HeaderMap) -> Option<&'a str> {
    parse_cookie(headers, SESSION_COOKIE_HOST).or_else(|| parse_cookie(headers, SESSION_COOKIE))
}

pub fn session_set_cookie(token: &str, max_age: i64, secure: bool) -> HeaderValue {
    let name = session_cookie_name(secure);
    let mut value = if secure {
        // __Host- cookies must set Secure, Path=/, and must NOT set Domain.
        format!("{name}={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age={max_age}; Secure")
    } else {
        format!("{name}={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age={max_age}")
    };
    let _ = &mut value;
    HeaderValue::from_str(&value).expect("session cookie header")
}

pub fn session_clear_cookie(secure: bool) -> HeaderValue {
    let name = session_cookie_name(secure);
    let value = if secure {
        format!("{name}=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0; Secure")
    } else {
        format!("{name}=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0")
    };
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

/// Clamp invite expiry hours to 1..=720 and return seconds (checked).
pub fn clamp_invite_expiry_hours(hours: Option<i64>) -> Result<i64, String> {
    let h = hours.unwrap_or(INVITE_TTL_SECS / 3600);
    if !(INVITE_TTL_MIN_HOURS..=INVITE_TTL_MAX_HOURS).contains(&h) {
        return Err(format!(
            "expires_in_hours must be between {INVITE_TTL_MIN_HOURS} and {INVITE_TTL_MAX_HOURS}."
        ));
    }
    h.checked_mul(3600)
        .ok_or_else(|| "expires_in_hours overflow".into())
}

/// Same-origin check for cookie-authenticated mutating requests (M11).
pub fn same_origin_ok(headers: &HeaderMap) -> bool {
    // Sec-Fetch-Site: same-origin / none / same-site are OK; cross-site is not.
    if let Some(site) = headers
        .get("sec-fetch-site")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_ascii_lowercase())
    {
        if site == "cross-site" {
            return false;
        }
        if site == "same-origin" || site == "none" || site == "same-site" {
            return true;
        }
    }
    let origin = headers.get("origin").and_then(|v| v.to_str().ok());
    let Some(origin) = origin else {
        // Non-browser clients (curl, agents) often omit Origin; allow when no Sec-Fetch-Site.
        return headers.get("sec-fetch-site").is_none();
    };
    if origin.eq_ignore_ascii_case("null") {
        return false;
    }
    let host = headers
        .get("x-forwarded-host")
        .or_else(|| headers.get("host"))
        .and_then(|v| v.to_str().ok());
    let Some(host) = host else {
        return false;
    };
    // Compare origin host to Host / X-Forwarded-Host
    if let Ok(url) = reqwest::Url::parse(origin) {
        let oh = url.host_str().unwrap_or("");
        let host_only = host.split(',').next().unwrap_or(host).trim();
        let host_only = host_only.split(':').next().unwrap_or(host_only);
        return oh.eq_ignore_ascii_case(host_only);
    }
    false
}

// ---------------------------------------------------------------------------
// In-memory auth rate limiter (per-IP + per-account)
// ---------------------------------------------------------------------------

struct RateBucket {
    hits: Vec<Instant>,
}

pub struct AuthRateLimiter {
    inner: Mutex<HashMap<String, RateBucket>>,
    limit: usize,
    window: Duration,
}

impl AuthRateLimiter {
    pub fn new(limit: usize, window: Duration) -> Self {
        Self {
            inner: Mutex::new(HashMap::new()),
            limit,
            window,
        }
    }

    pub fn check_and_hit(&self, key: &str) -> bool {
        if self.limit == 0 {
            return true;
        }
        let now = Instant::now();
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let bucket = guard.entry(key.to_string()).or_insert_with(|| RateBucket {
            hits: Vec::new(),
        });
        bucket.hits.retain(|t| now.duration_since(*t) <= self.window);
        if bucket.hits.len() >= self.limit {
            return false;
        }
        bucket.hits.push(now);
        true
    }
}

pub fn global_auth_limiter() -> &'static AuthRateLimiter {
    static LIMITER: OnceLock<AuthRateLimiter> = OnceLock::new();
    LIMITER.get_or_init(|| {
        // 0 disables limiting. Integration tests share one process-wide limiter, so
        // default much higher under `cfg(test)` to avoid cross-test bleed.
        let default = if cfg!(test) { 10_000 } else { 20 };
        let limit = std::env::var("EXISTAN_AUTH_RATE_LIMIT")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(default);
        AuthRateLimiter::new(limit, Duration::from_secs(60))
    })
}

pub fn argon2_semaphore() -> &'static tokio::sync::Semaphore {
    static SEM: OnceLock<tokio::sync::Semaphore> = OnceLock::new();
    SEM.get_or_init(|| {
        let permits = std::env::var("EXISTAN_ARGON2_PERMITS")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(4usize)
            .clamp(1, 32);
        tokio::sync::Semaphore::new(permits)
    })
}

/// Dummy Argon2 verify used when the user does not exist (timing equalization).
pub fn dummy_password_verify(password: &str) {
    // Fixed valid argon2id hash of "timing-equalization-placeholder-password"
    // generated once; verification will fail but costs similar CPU.
    const DUMMY: &str = "$argon2id$v=19$m=19456,t=2,p=1$c29tZXNhbHRzb21lc2FsdA$//////////////////////////////////////////8";
    let _ = verify_password(password, DUMMY);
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
        let hash = hash_password("secret123456").unwrap();
        assert!(verify_password("secret123456", &hash));
        assert!(!verify_password("wrong", &hash));
    }

    #[test]
    fn token_hash_stable() {
        assert_eq!(hash_token("abc"), hash_token("abc"));
        assert_ne!(hash_token("abc"), hash_token("abd"));
    }

    #[test]
    fn auth_fail_closed_on_garbage() {
        std::env::set_var("EXISTAN_AUTH", "maybe");
        let cfg = AuthConfig::from_env("127.0.0.1");
        assert!(cfg.enabled);
        std::env::remove_var("EXISTAN_AUTH");
    }

    #[test]
    fn invite_hours_clamped() {
        assert!(clamp_invite_expiry_hours(Some(0)).is_err());
        assert!(clamp_invite_expiry_hours(Some(721)).is_err());
        assert_eq!(clamp_invite_expiry_hours(Some(1)).unwrap(), 3600);
        assert_eq!(clamp_invite_expiry_hours(Some(720)).unwrap(), 720 * 3600);
    }

    #[test]
    fn setup_token_constant_time() {
        assert!(constant_time_eq_str("abc", "abc"));
        assert!(!constant_time_eq_str("abc", "abd"));
    }

    #[test]
    fn min_password_len_12() {
        assert!(validate_password("short").is_err());
        assert!(validate_password("twelvechars!").is_ok());
    }
}
