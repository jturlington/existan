//! Shared outbound HTTP hardening: allowlist + SSRF IP checks + redirect policy.
//! Used by plugin `existan.http.request` and agent webhook delivery.

use reqwest::redirect::Policy;
use serde_json::{Map, Value};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;

pub const DEFAULT_MAX_BODY_BYTES: usize = 256 * 1024;
pub const WEBHOOK_MAX_BODY_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone)]
pub struct OutboundHttpPolicy {
    /// Host allowlist entries (`host`, `host:port`). Empty = deny all (plugins).
    pub allowlist: Vec<String>,
    /// When true, `*` in allowlist (or empty allowlist for webhooks) is permitted
    /// only if `EXISTAN_PLUGIN_HTTP_ALLOW_ALL=1` / `EXISTAN_WEBHOOK_ALLOW_PRIVATE=1`.
    pub allow_all_hosts: bool,
    /// Permit non-public resolved IPs (loopback/RFC1918/etc.) for local tests.
    pub allow_private_ips: bool,
    /// Prefer HTTPS; when true, reject plain `http://` unless allow_private_ips.
    pub require_https: bool,
    pub timeout: Duration,
    pub max_body_bytes: usize,
    pub user_agent: String,
    pub max_redirects: usize,
}

impl OutboundHttpPolicy {
    pub fn for_plugins() -> Self {
        let allow_all = env_truthy("EXISTAN_PLUGIN_HTTP_ALLOW_ALL");
        let allow_private = env_truthy("EXISTAN_PLUGIN_HTTP_ALLOW_PRIVATE")
            || env_truthy("EXISTAN_HTTP_ALLOW_PRIVATE");
        let allowlist = parse_allowlist_env("EXISTAN_PLUGIN_HTTP_ALLOWLIST");
        Self {
            allowlist,
            allow_all_hosts: allow_all,
            allow_private_ips: allow_private,
            require_https: false,
            timeout: Duration::from_secs(5),
            max_body_bytes: DEFAULT_MAX_BODY_BYTES,
            user_agent: "existan-plugins/1.0".into(),
            max_redirects: 3,
        }
    }

    pub fn for_webhooks() -> Self {
        let allow_private = env_truthy("EXISTAN_WEBHOOK_ALLOW_PRIVATE")
            || env_truthy("EXISTAN_HTTP_ALLOW_PRIVATE");
        Self {
            allowlist: Vec::new(),
            allow_all_hosts: true, // URL chosen by admin; still IP-validated unless private allowed
            allow_private_ips: allow_private,
            require_https: !allow_private,
            timeout: Duration::from_secs(5),
            max_body_bytes: WEBHOOK_MAX_BODY_BYTES,
            user_agent: "existan-webhooks/1.0".into(),
            max_redirects: 0,
        }
    }
}

pub fn env_truthy(name: &str) -> bool {
    match std::env::var(name) {
        Ok(v) => {
            let t = v.trim();
            !t.is_empty()
                && t != "0"
                && !t.eq_ignore_ascii_case("false")
                && !t.eq_ignore_ascii_case("no")
                && !t.eq_ignore_ascii_case("off")
        }
        Err(_) => false,
    }
}

pub fn parse_allowlist_env(name: &str) -> Vec<String> {
    match std::env::var(name) {
        Ok(v) if !v.trim().is_empty() => v
            .split(',')
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect(),
        _ => Vec::new(),
    }
}

/// True if the IP is not safe for tenant egress (SSRF).
pub fn is_blocked_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_blocked_ipv4(v4),
        IpAddr::V6(v6) => is_blocked_ipv6(v6),
    }
}

fn is_blocked_ipv4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    if ip.is_loopback() || ip.is_unspecified() || ip.is_broadcast() || ip.is_multicast() {
        return true;
    }
    if ip.is_private() || ip.is_link_local() {
        return true;
    }
    // CGNAT 100.64.0.0/10
    if o[0] == 100 && (64..128).contains(&o[1]) {
        return true;
    }
    // 0.0.0.0/8, 192.0.0.0/24, 192.0.2.0/24, 198.51.100.0/24, 203.0.113.0/24, 240.0.0.0/4
    if o[0] == 0
        || (o[0] == 192 && o[1] == 0 && o[2] == 0)
        || (o[0] == 192 && o[1] == 0 && o[2] == 2)
        || (o[0] == 198 && o[1] == 51 && o[2] == 100)
        || (o[0] == 203 && o[1] == 0 && o[2] == 113)
        || o[0] >= 240
    {
        return true;
    }
    false
}

fn is_blocked_ipv6(ip: Ipv6Addr) -> bool {
    if ip.is_loopback() || ip.is_unspecified() || ip.is_multicast() {
        return true;
    }
    // IPv4-mapped (::ffff:a.b.c.d) and IPv4-compatible (::a.b.c.d).
    // Prefer to_ipv4() so compatible forms like ::10.0.0.1 are not missed.
    if let Some(v4) = ip.to_ipv4() {
        return is_blocked_ipv4(v4);
    }
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_blocked_ipv4(v4);
    }
    let segments = ip.segments();
    // NAT64 well-known prefixes: 64:ff9b::/96 and 64:ff9b:1::/48 (N6).
    if segments[0] == 0x64 && segments[1] == 0xff9b {
        // 64:ff9b::/96
        if segments[2] == 0 && segments[3] == 0 && segments[4] == 0 && segments[5] == 0 {
            return true;
        }
        // 64:ff9b:1::/48
        if segments[2] == 1 {
            return true;
        }
    }
    // Link-local fe80::/10
    if (segments[0] & 0xffc0) == 0xfe80 {
        return true;
    }
    // ULA fc00::/7
    if (segments[0] & 0xfe00) == 0xfc00 {
        return true;
    }
    // Site-local deprecated fec0::/10
    if (segments[0] & 0xffc0) == 0xfec0 {
        return true;
    }
    false
}

pub fn host_matches_allowlist(url: &reqwest::Url, allowlist: &[String], allow_all: bool) -> bool {
    if allowlist.iter().any(|e| e == "*") {
        return allow_all;
    }
    if allowlist.is_empty() {
        return allow_all;
    }
    let host = match url.host_str() {
        Some(h) => h.to_ascii_lowercase(),
        None => return false,
    };
    let host_port = match url.port() {
        Some(p) => format!("{host}:{p}"),
        None => host.clone(),
    };
    allowlist.iter().any(|entry| {
        if entry == "*" {
            allow_all
        } else if entry.contains(':') {
            entry == &host_port
        } else {
            entry == &host
        }
    })
}

pub fn validate_url_policy(url: &reqwest::Url, policy: &OutboundHttpPolicy) -> Result<(), String> {
    match url.scheme() {
        "https" => {}
        "http" => {
            if policy.require_https && !policy.allow_private_ips {
                return Err("HTTP URLs are not allowed (use https://)".into());
            }
        }
        other => return Err(format!("unsupported URL scheme '{other}'")),
    }
    if url.username() != "" || url.password().is_some() {
        return Err("URLs with embedded credentials are not allowed".into());
    }
    if !host_matches_allowlist(url, &policy.allowlist, policy.allow_all_hosts) {
        return Err(
            "HTTP host not allowed (configure EXISTAN_PLUGIN_HTTP_ALLOWLIST / ALLOW_ALL)".into(),
        );
    }
    Ok(())
}

/// Resolve DNS and reject blocked IPs. Returns pinned socket addresses.
pub async fn resolve_public_addrs(
    url: &reqwest::Url,
    policy: &OutboundHttpPolicy,
) -> Result<Vec<SocketAddr>, String> {
    let host = url
        .host_str()
        .ok_or_else(|| "URL missing host".to_string())?
        .to_string();
    let port = url.port_or_known_default().unwrap_or(443);
    let mut addrs = tokio::net::lookup_host((host.as_str(), port))
        .await
        .map_err(|e| format!("DNS resolve failed: {e}"))?
        .collect::<Vec<_>>();
    if addrs.is_empty() {
        return Err("DNS resolve returned no addresses".into());
    }
    for addr in &addrs {
        if is_blocked_ip(addr.ip()) && !policy.allow_private_ips {
            return Err(format!(
                "refusing to connect to non-public address {}",
                addr.ip()
            ));
        }
    }
    // Prefer stable order
    addrs.sort_by_key(|a| a.to_string());
    Ok(addrs)
}

/// Strip query strings, fragments, and userinfo before logging or persisting URLs.
pub fn redact_url(url: &str) -> String {
    match reqwest::Url::parse(url) {
        Ok(mut u) => {
            u.set_query(None);
            u.set_fragment(None);
            let _ = u.set_username("");
            let _ = u.set_password(None);
            u.to_string()
        }
        Err(_) => "[invalid-url]".into(),
    }
}

/// Find the next `http://` or `https://` scheme (ASCII case-insensitive).
fn find_http_scheme(haystack: &str) -> Option<usize> {
    let bytes = haystack.as_bytes();
    let n = bytes.len();
    let mut i = 0;
    while i + 7 <= n {
        if bytes[i].eq_ignore_ascii_case(&b'h')
            && bytes[i + 1].eq_ignore_ascii_case(&b't')
            && bytes[i + 2].eq_ignore_ascii_case(&b't')
            && bytes[i + 3].eq_ignore_ascii_case(&b'p')
        {
            // http://
            if bytes[i + 4] == b':' && bytes[i + 5] == b'/' && bytes[i + 6] == b'/' {
                return Some(i);
            }
            // https://
            if i + 8 <= n
                && bytes[i + 4].eq_ignore_ascii_case(&b's')
                && bytes[i + 5] == b':'
                && bytes[i + 6] == b'/'
                && bytes[i + 7] == b'/'
            {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

/// Scan free-form error text and redact every embedded `http(s)://...` URL
/// (scheme matched ASCII case-insensitively; userinfo + query + fragment stripped).
/// Unparseable URL-shaped spans are replaced with `[redacted-url]` (never kept verbatim).
pub fn redact_urls_in_text(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < bytes.len() {
        let rest = &text[i..];
        let Some(rel) = find_http_scheme(rest) else {
            out.push_str(rest);
            break;
        };
        out.push_str(&rest[..rel]);
        let url_start = i + rel;
        // Consume until whitespace / common delimiters that terminate a URL in prose.
        let mut end = url_start;
        while end < bytes.len() {
            let c = bytes[end] as char;
            if c.is_whitespace()
                || matches!(c, ')' | ']' | '>' | '"' | '\'' | ',' | ';' | '}')
            {
                break;
            }
            end += 1;
        }
        // Trim a trailing punctuation character that is unlikely part of the URL.
        while end > url_start {
            let last = bytes[end - 1] as char;
            if matches!(last, '.' | '!' | '?' | ':') {
                end -= 1;
            } else {
                break;
            }
        }
        let candidate = &text[url_start..end];
        // Normalize scheme to lowercase so Url::parse accepts mixed-case schemes.
        let normalized = if let Some(scheme_end) = candidate.find("://") {
            let mut s = candidate[..scheme_end].to_ascii_lowercase();
            s.push_str(&candidate[scheme_end..]);
            s
        } else {
            candidate.to_string()
        };
        let redacted = redact_url(&normalized);
        if redacted == "[invalid-url]" {
            out.push_str("[redacted-url]");
        } else {
            out.push_str(&redacted);
        }
        i = end;
    }
    out
}

pub fn redact_error_url(err: reqwest::Error) -> String {
    err.without_url().to_string()
}

/// Perform a single hardened request. Disables automatic redirects; optionally
/// follows a small number of redirects with full re-validation each hop.
pub async fn hardened_request(
    method: &str,
    url: &str,
    headers: &[(String, String)],
    body: Option<Vec<u8>>,
    policy: &OutboundHttpPolicy,
) -> Result<(u16, Map<String, Value>, Vec<u8>), String> {
    let mut current = url.to_string();
    let mut method = method.to_ascii_uppercase();
    let mut body = body;
    for hop in 0..=policy.max_redirects {
        let parsed = reqwest::Url::parse(&current).map_err(|e| format!("invalid URL: {e}"))?;
        validate_url_policy(&parsed, policy)?;
        let addrs = resolve_public_addrs(&parsed, policy).await?;
        let pinned = addrs[0];

        let client = reqwest::Client::builder()
            .timeout(policy.timeout)
            .redirect(Policy::none())
            .user_agent(&policy.user_agent)
            .resolve(parsed.host_str().unwrap_or(""), pinned)
            .build()
            .map_err(|e| e.to_string())?;

        let mut builder = match method.as_str() {
            "GET" => client.get(parsed.clone()),
            "POST" => client.post(parsed.clone()),
            "PUT" => client.put(parsed.clone()),
            "PATCH" => client.patch(parsed.clone()),
            "DELETE" => client.delete(parsed.clone()),
            "HEAD" => client.head(parsed.clone()),
            other => return Err(format!("unsupported HTTP method '{other}'")),
        };
        for (k, v) in headers {
            builder = builder.header(k.as_str(), v.as_str());
        }
        if let Some(ref b) = body {
            builder = builder.body(b.clone());
        }

        let mut resp = builder.send().await.map_err(redact_error_url)?;
        let status = resp.status();
        if status.is_redirection() {
            if hop >= policy.max_redirects {
                return Err("too many redirects".into());
            }
            let loc = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| "redirect without Location".to_string())?;
            let next = parsed
                .join(loc)
                .map_err(|e| format!("invalid redirect Location: {e}"))?;
            // Switch to GET on 302/303 per common client behavior for safety.
            if matches!(status.as_u16(), 302 | 303) {
                method = "GET".into();
                body = None;
            }
            current = next.to_string();
            continue;
        }

        let mut resp_headers = Map::new();
        for (k, v) in resp.headers().iter() {
            if let Ok(s) = v.to_str() {
                resp_headers.insert(k.to_string(), Value::String(s.to_string()));
            }
        }
        // N10: stream chunks and abort as soon as the cap would be exceeded.
        let mut collected = Vec::new();
        loop {
            let chunk = resp.chunk().await.map_err(|e| e.to_string())?;
            let Some(chunk) = chunk else {
                break;
            };
            if collected.len().saturating_add(chunk.len()) > policy.max_body_bytes {
                return Err(format!(
                    "HTTP response body exceeds {} bytes",
                    policy.max_body_bytes
                ));
            }
            collected.extend_from_slice(&chunk);
        }
        return Ok((status.as_u16(), resp_headers, collected));
    }
    Err(format!("redirect loop for {}", redact_url(url)))
}

pub fn validate_webhook_url(url: &str) -> Result<(), String> {
    let parsed = reqwest::Url::parse(url).map_err(|e| format!("invalid webhook_url: {e}"))?;
    let policy = OutboundHttpPolicy::for_webhooks();
    validate_url_policy(&parsed, &policy)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_private_and_metadata() {
        assert!(is_blocked_ip("127.0.0.1".parse().unwrap()));
        assert!(is_blocked_ip("10.0.0.1".parse().unwrap()));
        assert!(is_blocked_ip("192.168.1.1".parse().unwrap()));
        assert!(is_blocked_ip("169.254.169.254".parse().unwrap()));
        assert!(is_blocked_ip("100.64.1.1".parse().unwrap()));
        assert!(is_blocked_ip("::1".parse().unwrap()));
        assert!(is_blocked_ip("fc00::1".parse().unwrap()));
        assert!(is_blocked_ip("fe80::1".parse().unwrap()));
        assert!(!is_blocked_ip("1.1.1.1".parse().unwrap()));
        assert!(!is_blocked_ip("8.8.8.8".parse().unwrap()));
    }

    #[test]
    fn blocks_ipv4_compatible_mapped_and_nat64() {
        // IPv4-compatible ::10.0.0.1
        assert!(is_blocked_ip("::10.0.0.1".parse().unwrap()));
        // IPv4-mapped metadata
        assert!(is_blocked_ip("::ffff:169.254.169.254".parse().unwrap()));
        // NAT64 well-known prefix embedding metadata
        assert!(is_blocked_ip("64:ff9b::169.254.169.254".parse().unwrap()));
        // NAT64 64:ff9b:1::/48
        assert!(is_blocked_ip("64:ff9b:1::1".parse().unwrap()));
    }

    #[test]
    fn star_requires_allow_all() {
        let url = reqwest::Url::parse("https://example.com").unwrap();
        assert!(!host_matches_allowlist(&url, &["*".into()], false));
        assert!(host_matches_allowlist(&url, &["*".into()], true));
        assert!(host_matches_allowlist(
            &url,
            &["example.com".into()],
            false
        ));
    }

    #[test]
    fn webhook_https_required_by_default() {
        let err = validate_webhook_url("http://example.com/hook").unwrap_err();
        assert!(err.to_lowercase().contains("http"));
        validate_webhook_url("https://example.com/hook").unwrap();
    }

    #[test]
    fn redact_urls_in_text_strips_embedded_secrets() {
        let raw = "error sending request for url (https://user:pass@hook.example.com/path?token=secret): connection refused";
        let safe = redact_urls_in_text(raw);
        assert!(!safe.contains("pass"), "{safe}");
        assert!(!safe.contains("token=secret"), "{safe}");
        assert!(!safe.contains("user:"), "{safe}");
        assert!(safe.contains("hook.example.com"), "{safe}");
        assert!(safe.contains("connection refused"), "{safe}");
    }

    #[test]
    fn redact_urls_in_text_matches_scheme_case_insensitively() {
        let raw = "fail HTTPS://user:pass@hook.example.com/path?token=1 boom";
        let safe = redact_urls_in_text(raw);
        assert!(!safe.contains("pass"), "{safe}");
        assert!(!safe.contains("token=1"), "{safe}");
        assert!(safe.to_ascii_lowercase().contains("hook.example.com"), "{safe}");
    }

    #[test]
    fn redact_urls_in_text_replaces_unparseable_spans() {
        // Scheme + junk that Url::parse rejects — must not keep secrets verbatim.
        let raw = "bad http://user:secret@%zz  more";
        let safe = redact_urls_in_text(raw);
        assert!(!safe.contains("secret"), "{safe}");
        assert!(safe.contains("[redacted-url]"), "{safe}");
        assert!(safe.contains("more"), "{safe}");
    }
}
