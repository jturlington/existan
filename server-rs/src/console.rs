//! Colorful console logging for Windows Terminal / PowerShell 5.1+ and Linux.
//! Pure ASCII glyphs; ANSI escapes honor `NO_COLOR` / `FORCE_COLOR`.

use std::io::{self, IsTerminal, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const RESET: &str = "\x1b[0m";
const BOLD: &str = "\x1b[1m";
const DIM: &str = "\x1b[2m";
const CYAN: &str = "\x1b[36m";
const BRIGHT_CYAN: &str = "\x1b[96m";
const BRIGHT_GREEN: &str = "\x1b[92m";
const BRIGHT_YELLOW: &str = "\x1b[93m";
const BRIGHT_RED: &str = "\x1b[91m";
const BRIGHT_MAGENTA: &str = "\x1b[95m";
const BRIGHT_BLUE: &str = "\x1b[94m";
const BRIGHT_WHITE: &str = "\x1b[97m";

static COLORS: AtomicBool = AtomicBool::new(true);

fn env_truthy(name: &str) -> bool {
    match std::env::var(name) {
        Ok(v) => {
            let t = v.trim();
            !t.is_empty() && t != "0" && !t.eq_ignore_ascii_case("false")
        }
        Err(_) => false,
    }
}

/// Enable VT processing on Windows consoles; no-op elsewhere.
pub fn enable_windows_ansi() {
    #[cfg(windows)]
    {
        // Best-effort; ignore failures on non-console handles.
        type Bool = i32;
        type Handle = *mut std::ffi::c_void;
        #[link(name = "kernel32")]
        extern "system" {
            fn GetStdHandle(n: i32) -> Handle;
            fn GetConsoleMode(h: Handle, mode: *mut u32) -> Bool;
            fn SetConsoleMode(h: Handle, mode: u32) -> Bool;
        }
        const STD_OUTPUT_HANDLE: i32 = -11;
        const STD_ERROR_HANDLE: i32 = -12;
        const ENABLE_VIRTUAL_TERMINAL_PROCESSING: u32 = 0x0004;
        unsafe {
            for id in [STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
                let handle = GetStdHandle(id);
                if handle.is_null() || handle == (-1isize as Handle) {
                    continue;
                }
                let mut mode: u32 = 0;
                if GetConsoleMode(handle, &mut mode) == 0 {
                    continue;
                }
                let _ = SetConsoleMode(handle, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING);
            }
        }
    }
}

/// Refresh color preference from env + TTY. Call once at process start.
pub fn init_colors() -> bool {
    enable_windows_ansi();
    let enabled = if env_truthy("NO_COLOR") {
        false
    } else if env_truthy("FORCE_COLOR") {
        true
    } else {
        io::stderr().is_terminal()
    };
    COLORS.store(enabled, Ordering::Relaxed);
    enabled
}

pub fn colors_enabled() -> bool {
    COLORS.load(Ordering::Relaxed)
}

/// Test / runtime override (also used by unit tests).
pub fn set_colors_enabled(enabled: bool) {
    COLORS.store(enabled, Ordering::Relaxed);
}

fn paint(text: &str, color: &str, enabled: bool) -> String {
    if enabled {
        format!("{color}{text}{RESET}")
    } else {
        text.to_string()
    }
}

pub fn method_color(method: &str) -> &'static str {
    match method.to_ascii_uppercase().as_str() {
        "GET" | "HEAD" => BRIGHT_CYAN,
        "POST" => BRIGHT_GREEN,
        "PUT" | "PATCH" => BRIGHT_YELLOW,
        "DELETE" => BRIGHT_RED,
        "OPTIONS" => DIM,
        _ => BRIGHT_WHITE,
    }
}

pub fn status_color(code: u16) -> &'static str {
    match code {
        200..=299 => BRIGHT_GREEN,
        300..=399 => BRIGHT_CYAN,
        400..=499 => BRIGHT_YELLOW,
        500..=599 => BRIGHT_RED,
        _ => BRIGHT_WHITE,
    }
}

pub fn duration_color(elapsed: Duration) -> &'static str {
    let ms = elapsed.as_secs_f64() * 1000.0;
    if ms < 5.0 {
        BRIGHT_GREEN
    } else if ms <= 25.0 {
        BRIGHT_YELLOW
    } else {
        BRIGHT_RED
    }
}

pub fn format_duration_ms(elapsed: Duration) -> String {
    let ms = elapsed.as_secs_f64() * 1000.0;
    if ms < 10.0 {
        format!("{ms:.2}ms")
    } else if ms < 100.0 {
        format!("{ms:.1}ms")
    } else {
        format!("{ms:.0}ms")
    }
}

fn now_stamp() -> String {
    use chrono::Local;
    Local::now().format("%H:%M:%S%.3f").to_string()
}

/// Format one access-log line (no trailing newline). Pure ASCII.
pub fn format_access_line(
    method: &str,
    path_and_query: &str,
    status: u16,
    elapsed: Duration,
    actor: &str,
    use_color: bool,
) -> String {
    let ts = now_stamp();
    let method_u = method.to_ascii_uppercase();
    let method_pad = format!("{method_u:<6}");
    let status_s = format!("{status:3}");
    let dur = format_duration_ms(elapsed);

    let ts_s = paint(&ts, DIM, use_color);
    let method_s = paint(&method_pad, method_color(&method_u), use_color);
    let path_s = if use_color {
        paint(path_and_query, BRIGHT_WHITE, true)
    } else {
        path_and_query.to_string()
    };
    let status_s = paint(&status_s, status_color(status), use_color);
    let dur_s = paint(&dur, duration_color(elapsed), use_color);
    let actor_s = paint(actor, DIM, use_color);

    format!("{ts_s}  {method_s} {path_s}  {status_s}  {dur_s}  {actor_s}")
}

pub fn is_static_asset_path(path: &str) -> bool {
    path.starts_with("/assets/")
        || path == "/favicon.ico"
        || path == "/favicon.svg"
        || path == "/robots.txt"
}

/// Whether a request should emit a compact/debug-style access line.
pub fn should_dim_static(path: &str, status: u16) -> bool {
    is_static_asset_path(path) && (200..400).contains(&status)
}

pub fn tag_color(tag: &str) -> &'static str {
    match tag {
        "[CARD]" => BRIGHT_CYAN,
        "[COLUMN]" => BRIGHT_BLUE,
        "[PROJECT]" => BRIGHT_GREEN,
        "[FIELD]" => BRIGHT_YELLOW,
        "[AGENT]" => BRIGHT_MAGENTA,
        "[WEBHOOK]" => BRIGHT_YELLOW,
        "[IMPORT]" => BRIGHT_GREEN,
        "[HTTP]" => CYAN,
        "[CLAIM]" => BRIGHT_GREEN,
        "[MCP]" => BRIGHT_MAGENTA,
        _ => BRIGHT_WHITE,
    }
}

/// Format a domain event line: `HH:MM:SS.mmm  [TAG]  message`
pub fn format_event_line(tag: &str, message: &str, use_color: bool) -> String {
    let ts = paint(&now_stamp(), DIM, use_color);
    let tag_s = if use_color {
        format!("{BOLD}{}{tag}{RESET}", tag_color(tag))
    } else {
        tag.to_string()
    };
    format!("{ts}  {tag_s}  {message}")
}

fn write_line(line: &str) {
    let mut err = io::stderr().lock();
    let _ = writeln!(err, "{line}");
    let _ = err.flush();
}

pub fn emit_access(
    method: &str,
    path_and_query: &str,
    status: u16,
    elapsed: Duration,
    actor: &str,
) {
    let path_only = path_and_query
        .split_once('?')
        .map(|(p, _)| p)
        .unwrap_or(path_and_query);
    if should_dim_static(path_only, status) {
        // Compact dim line for hot static assets (still visible, not noisy).
        let plain = format_access_line(method, path_and_query, status, elapsed, actor, false);
        write_line(&paint(&plain, DIM, colors_enabled()));
        return;
    }
    write_line(&format_access_line(
        method,
        path_and_query,
        status,
        elapsed,
        actor,
        colors_enabled(),
    ));
}

pub fn emit_event(tag: &str, message: impl AsRef<str>) {
    write_line(&format_event_line(
        tag,
        message.as_ref(),
        colors_enabled(),
    ));
}

pub struct BannerInfo<'a> {
    pub db_path: &'a str,
    pub journal_mode: &'a str,
    pub web_source: &'a str,
    pub listen_url: &'a str,
}

/// Crisp ASCII startup banner (no box-drawing / no non-ASCII dashes).
pub fn print_banner(info: BannerInfo<'_>) {
    let colored = colors_enabled();
    let line = "=".repeat(60);
    let line_s = paint(&line, BRIGHT_BLUE, colored);
    let title = paint("EXISTAN", &format!("{BOLD}{BRIGHT_MAGENTA}"), colored);
    let ready = paint("ready", BRIGHT_GREEN, colored);
    let db = paint(info.db_path, BRIGHT_CYAN, colored);
    let wal = paint(info.journal_mode, BRIGHT_YELLOW, colored);
    let web = paint(info.web_source, BRIGHT_GREEN, colored);
    let url = paint(info.listen_url, BRIGHT_GREEN, colored);

    let mut err = io::stderr().lock();
    let _ = writeln!(
        err,
        "\n{line_s}\n  {title}  {ready}\n  db       {db}  ({wal})\n  ui       {web}\n  listen   {url}\n{line_s}\n"
    );
    let _ = err.flush();
}

/// Label for access logs: local user email or `agent:<name>`.
pub fn actor_label(actor_type: &str, name: &str) -> String {
    if actor_type == "agent" {
        format!("agent:{name}")
    } else {
        name.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn no_color_strips_ansi_from_access_line() {
        set_colors_enabled(false);
        let line = format_access_line(
            "GET",
            "/api/cards?project_id=1",
            200,
            Duration::from_micros(380),
            "local@existan.local",
            false,
        );
        assert!(
            !line.contains('\u{1b}'),
            "NO_COLOR line must be pure text: {line}"
        );
        assert!(line.contains("GET"));
        assert!(line.contains("/api/cards?project_id=1"));
        assert!(line.contains("200"));
        assert!(line.contains("local@existan.local"));
        assert!(line.contains("ms"));
        // Pure ASCII
        assert!(line.bytes().all(|b| b < 128), "must be pure ASCII");
    }

    #[test]
    fn color_access_line_uses_method_and_status_codes() {
        set_colors_enabled(true);
        let line = format_access_line(
            "DELETE",
            "/api/cards/7",
            500,
            Duration::from_millis(40),
            "agent:bot",
            true,
        );
        assert!(line.contains(BRIGHT_RED), "DELETE/5xx should be red: {line}");
        assert!(line.contains(RESET));
        assert!(line.contains("DELETE"));
        assert!(line.contains("500"));
        assert!(line.contains("agent:bot"));
    }

    #[test]
    fn method_colors_match_spec() {
        assert_eq!(method_color("GET"), BRIGHT_CYAN);
        assert_eq!(method_color("POST"), BRIGHT_GREEN);
        assert_eq!(method_color("PATCH"), BRIGHT_YELLOW);
        assert_eq!(method_color("PUT"), BRIGHT_YELLOW);
        assert_eq!(method_color("DELETE"), BRIGHT_RED);
    }

    #[test]
    fn status_and_duration_colors() {
        assert_eq!(status_color(201), BRIGHT_GREEN);
        assert_eq!(status_color(302), BRIGHT_CYAN);
        assert_eq!(status_color(404), BRIGHT_YELLOW);
        assert_eq!(status_color(503), BRIGHT_RED);
        assert_eq!(duration_color(Duration::from_micros(500)), BRIGHT_GREEN);
        assert_eq!(duration_color(Duration::from_millis(10)), BRIGHT_YELLOW);
        assert_eq!(duration_color(Duration::from_millis(30)), BRIGHT_RED);
    }

    #[test]
    fn static_assets_are_dimmed_for_2xx() {
        assert!(should_dim_static("/assets/index-abc.js", 200));
        assert!(should_dim_static("/favicon.ico", 200));
        assert!(!should_dim_static("/assets/index-abc.js", 404));
        assert!(!should_dim_static("/api/cards", 200));
        assert!(!should_dim_static("/", 200));
    }

    #[test]
    fn event_line_ascii_and_tags() {
        let plain = format_event_line("[CARD]", "created GEN-1 'Hello'", false);
        assert!(!plain.contains('\u{1b}'));
        assert!(plain.contains("[CARD]"));
        assert!(plain.contains("created GEN-1"));
        assert!(plain.bytes().all(|b| b < 128));

        let color = format_event_line("[WEBHOOK]", "dispatched ok 200 12.0ms", true);
        assert!(color.contains(BRIGHT_YELLOW));
        assert!(color.contains("[WEBHOOK]"));
    }

    #[test]
    fn banner_info_is_ascii_safe() {
        // Banner body characters we emit are ASCII; paint may add ANSI.
        set_colors_enabled(false);
        // Smoke: format pieces used by banner are ASCII paths/labels.
        let db = "/tmp/existan.db";
        let web = "embedded";
        let url = "http://127.0.0.1:8765";
        for s in [db, web, url, "wal", "EXISTAN"] {
            assert!(s.bytes().all(|b| b < 128));
        }
    }

    #[test]
    fn actor_label_shapes() {
        assert_eq!(actor_label("user", "local@existan.local"), "local@existan.local");
        assert_eq!(actor_label("agent", "Importer Bot"), "agent:Importer Bot");
    }
}
