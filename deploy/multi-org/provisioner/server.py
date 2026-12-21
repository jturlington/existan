#!/usr/bin/env python3
"""Existan self-serve org provisioner — stdlib only.

Binds to the Unix socket PROVISIONER_SOCKET when set (preferred), otherwise
127.0.0.1:8890. Proxied by Caddy at signup.<BASE_DOMAIN>.
Honors NO_COLOR / FORCE_COLOR for colorful console logging.
"""
from __future__ import annotations

import hashlib
import hmac
import ipaddress
import json
import os
import re
import socket
import subprocess
import sys
import threading
import time
from collections import defaultdict, deque
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Deque, Dict, Optional, Tuple
from socketserver import UnixStreamServer

# ---------------------------------------------------------------------------
# Color logging
# ---------------------------------------------------------------------------

def _truthy(name: str) -> bool:
    v = os.environ.get(name, "")
    return bool(v) and v != "0" and v.lower() not in ("false", "no", "off")


def _init_colors() -> bool:
    if _truthy("NO_COLOR"):
        return False
    if _truthy("FORCE_COLOR"):
        return True
    return sys.stderr.isatty()


COLORS = _init_colors()
RESET = "\033[0m" if COLORS else ""
BOLD = "\033[1m" if COLORS else ""
CYAN = "\033[36m" if COLORS else ""
BCYAN = "\033[96m" if COLORS else ""
MAGENTA = "\033[35m" if COLORS else ""
GREEN = "\033[92m" if COLORS else ""
YELLOW = "\033[93m" if COLORS else ""
RED = "\033[91m" if COLORS else ""
DIM = "\033[2m" if COLORS else ""


def log(level: str, msg: str) -> None:
    ts = time.strftime("%H:%M:%S")
    color = {
        "INFO": CYAN,
        "STEP": MAGENTA,
        "OK": GREEN,
        "WARN": YELLOW,
        "ERR": RED,
        "HTTP": BCYAN,
    }.get(level, "")
    tag = f"[{level}]".ljust(6)
    print(f"{ts} {color}{tag}{RESET} {msg}", file=sys.stderr, flush=True)


# ---------------------------------------------------------------------------
# Config
# ---------------------------------------------------------------------------

SLUG_RE = re.compile(r"^[a-z0-9][a-z0-9-]{1,30}[a-z0-9]$")
RESERVED = frozenset(
    {
        "www",
        "api",
        "admin",
        "signup",
        "status",
        "mail",
        "caddy",
        "litestream",
        "rclone",
        "static",
        "assets",
        "ftp",
        "ssh",
        "smtp",
        "imap",
        "pop",
    }
)

BASE_DOMAIN = os.environ.get("BASE_DOMAIN", "localhost")
BIND = os.environ.get("PROVISIONER_BIND", "127.0.0.1")
PORT = int(os.environ.get("PROVISIONER_PORT", "8890"))
INVITE_CODE = os.environ.get("PROVISIONER_INVITE_CODE", "")
ADMIN_TOKEN = os.environ.get("PROVISIONER_ADMIN_TOKEN", "")
ALLOW_OPEN = os.environ.get("PROVISIONER_ALLOW_OPEN", "") == "1"
SOCKET_PATH = os.environ.get("PROVISIONER_SOCKET", "")
TRUST_PROXY = os.environ.get("PROVISIONER_TRUST_PROXY", "") == "1"
MAX_BODY = 65536
REQUEST_TIMEOUT = int(os.environ.get("PROVISIONER_REQUEST_TIMEOUT_SEC", "15"))
MAX_CONCURRENT_CREATES = max(1, int(os.environ.get("PROVISIONER_MAX_CONCURRENT_CREATES", "2")))
MAX_ORGS = int(os.environ.get("PROVISIONER_MAX_ORGS", "100"))
ORGS_ROOT = os.environ.get("EXISTAN_ORGS_ROOT", "/srv/existan/orgs")
RATE_LIMIT = int(os.environ.get("PROVISIONER_RATE_LIMIT", "5"))
RATE_WINDOW = int(os.environ.get("PROVISIONER_RATE_WINDOW_SEC", "60"))
EXISTAN_ORG_BIN = os.environ.get("EXISTAN_ORG_BIN", "/usr/local/bin/existan-org")
HERE = Path(__file__).resolve().parent
_create_slots = threading.BoundedSemaphore(MAX_CONCURRENT_CREATES)
# Serializes count_orgs() + create so concurrent requests cannot exceed MAX_ORGS (N9).
_org_create_lock = threading.Lock()


def validate_slug(slug: str) -> Optional[str]:
    if not slug:
        return "slug is required"
    if not SLUG_RE.match(slug):
        return "invalid slug (need 3–32 chars: lowercase letters, digits, hyphens)"
    if slug in RESERVED:
        return f"slug '{slug}' is reserved"
    return None


# ---------------------------------------------------------------------------
# Rate limiting (per IP)
# ---------------------------------------------------------------------------

_rate_lock = threading.Lock()
_rate_hits: Dict[str, Deque[float]] = defaultdict(deque)


def rate_bucket(ip: str) -> str:
    """Bucket IPv6 addresses by /64; IPv4 stays per-address."""
    try:
        addr = ipaddress.ip_address(ip)
    except ValueError:
        return ip
    if isinstance(addr, ipaddress.IPv6Address):
        if addr.ipv4_mapped:
            return str(addr.ipv4_mapped)
        return str(ipaddress.ip_network(f"{addr}/64", strict=False))
    return str(addr)


def rate_limited(ip: str) -> bool:
    now = time.time()
    key = rate_bucket(ip)
    with _rate_lock:
        q = _rate_hits[key]
        while q and now - q[0] > RATE_WINDOW:
            q.popleft()
        if len(q) >= RATE_LIMIT:
            return True
        q.append(now)
        return False


def count_orgs() -> int:
    try:
        return sum(
            1
            for e in os.scandir(ORGS_ROOT)
            if e.is_dir(follow_symlinks=False) and not e.name.startswith(".")
        )
    except OSError:
        return 0


# ---------------------------------------------------------------------------
# Auth
# ---------------------------------------------------------------------------

def secret_equal(a: str, b: str) -> bool:
    """Constant-time compare over SHA-256 digests (equal length, no length leak)."""
    da = hashlib.sha256(a.encode("utf-8")).digest()
    db = hashlib.sha256(b.encode("utf-8")).digest()
    return hmac.compare_digest(da, db)


def check_auth(headers, body_invite: str) -> Tuple[bool, str]:
    """Return (ok, error_message). Fails closed unless explicitly opened."""
    auth = headers.get("Authorization", "") or ""
    bearer = auth[7:].strip() if auth.startswith("Bearer ") else ""

    if ADMIN_TOKEN and bearer and secret_equal(bearer, ADMIN_TOKEN):
        return True, ""
    if INVITE_CODE and body_invite and secret_equal(body_invite, INVITE_CODE):
        return True, ""

    if not INVITE_CODE and not ADMIN_TOKEN:
        if ALLOW_OPEN:
            return True, ""
        return False, "provisioner not configured: set an invite code or admin token"
    if bearer and ADMIN_TOKEN:
        return False, "invalid admin token"
    if INVITE_CODE:
        return False, "invite code required"
    return False, "admin token required"


# ---------------------------------------------------------------------------
# Subprocess create
# ---------------------------------------------------------------------------

def create_org(slug: str) -> Tuple[int, str, str]:
    """Invoke existan-org create with an argv list (never shell=True)."""
    cmd = [EXISTAN_ORG_BIN, "create", slug]
    log("STEP", f"spawn {' '.join(cmd)}")
    try:
        proc = subprocess.run(
            cmd,
            capture_output=True,
            text=True,
            timeout=180,
            shell=False,
            check=False,
        )
    except FileNotFoundError:
        return 127, "", f"existan-org not found at {EXISTAN_ORG_BIN}"
    except subprocess.TimeoutExpired:
        return 124, "", "existan-org create timed out"
    stdout = (proc.stdout or "").strip()
    stderr = (proc.stderr or "").strip()
    if proc.returncode == 0:
        log("OK", f"created org {slug}")
    else:
        log("ERR", f"create failed rc={proc.returncode}: {_redact(stderr or stdout)}")
    return proc.returncode, stdout, stderr


def _redact(text: str) -> str:
    return "\n".join(
        "SETUP_TOKEN=[redacted]" if ln.strip().startswith("SETUP_TOKEN=") else ln
        for ln in text.splitlines()
    )


def parse_setup_token(stdout: str) -> str:
    for line in (stdout or "").splitlines():
        line = line.strip()
        if line.startswith("SETUP_TOKEN="):
            return line.split("=", 1)[1].strip()
    return ""


# ---------------------------------------------------------------------------
# HTML (WCAG 2.1 AA dark default + light)
# Contrast notes (approx):
# Dark: #E8EEF7 on #0F1419 ≈ 14:1; muted #A8B4C4 on #0F1419 ≈ 8:1
#       #0B1220 on #5B9FD4 (button) ≈ 5.5:1
# Light: #142033 on #F4F7FB ≈ 14:1; muted #3D4F66 on #F4F7FB ≈ 7:1
#        #FFFFFF on #1B4F8A (button) ≈ 8:1
# ---------------------------------------------------------------------------

INDEX_HTML = """<!DOCTYPE html>
<html lang="en" data-theme="dark">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1" />
  <title>Create an Existan workspace</title>
  <style>
    :root {
      --bg: #0f1419;
      --bg-2: #171e27;
      --ink: #e8eef7;
      --muted: #a8b4c4;
      --border: #3a4656;
      --accent: #5b9fd4;
      --accent-ink: #0b1220;
      --danger: #f07178;
      --danger-bg: #3a1c20;
      --ok: #7fd99a;
      --ok-bg: #163022;
      --focus: #f0c674;
      --radius: 6px;
      --font: "IBM Plex Sans", "Segoe UI", "Helvetica Neue", sans-serif;
      --mono: "IBM Plex Mono", "Cascadia Code", "Consolas", monospace;
    }
    html[data-theme="light"] {
      --bg: #f4f7fb;
      --bg-2: #ffffff;
      --ink: #142033;
      --muted: #3d4f66;
      --border: #8a9bb0;
      --accent: #1b4f8a;
      --accent-ink: #ffffff;
      --danger: #9b1c2a;
      --danger-bg: #fde8eb;
      --ok: #0f6b3a;
      --ok-bg: #e3f6eb;
      --focus: #8a5a00;
    }
    * { box-sizing: border-box; }
    body {
      margin: 0;
      min-height: 100vh;
      font-family: var(--font);
      color: var(--ink);
      background:
        radial-gradient(1200px 600px at 10% -10%, #1a3048 0%, transparent 55%),
        radial-gradient(900px 500px at 100% 0%, #243018 0%, transparent 50%),
        var(--bg);
    }
    html[data-theme="light"] body {
      background:
        radial-gradient(1200px 600px at 10% -10%, #d7e6f5 0%, transparent 55%),
        radial-gradient(900px 500px at 100% 0%, #e8efd8 0%, transparent 50%),
        var(--bg);
    }
    .wrap {
      max-width: 28rem;
      margin: 0 auto;
      padding: 2.5rem 1.25rem 3rem;
    }
    header {
      display: flex;
      align-items: baseline;
      justify-content: space-between;
      gap: 1rem;
      margin-bottom: 1.75rem;
    }
    .brand {
      font-size: 1.5rem;
      font-weight: 700;
      letter-spacing: -0.02em;
      margin: 0;
    }
    .theme-btn {
      font: inherit;
      font-size: 0.875rem;
      color: var(--ink);
      background: var(--bg-2);
      border: 1px solid var(--border);
      border-radius: var(--radius);
      padding: 0.4rem 0.7rem;
      cursor: pointer;
    }
    .theme-btn:focus-visible {
      outline: 3px solid var(--focus);
      outline-offset: 2px;
    }
    h1 {
      font-size: 1.25rem;
      font-weight: 600;
      margin: 0 0 0.4rem;
    }
    .lede {
      margin: 0 0 1.5rem;
      color: var(--muted);
      line-height: 1.45;
    }
    form {
      background: var(--bg-2);
      border: 1px solid var(--border);
      border-radius: calc(var(--radius) + 2px);
      padding: 1.25rem;
      display: grid;
      gap: 1rem;
    }
    label {
      display: grid;
      gap: 0.35rem;
      font-size: 0.9rem;
      font-weight: 600;
    }
    input {
      font: inherit;
      font-family: var(--mono);
      font-size: 0.95rem;
      color: var(--ink);
      background: var(--bg);
      border: 1px solid var(--border);
      border-radius: var(--radius);
      padding: 0.65rem 0.75rem;
    }
    input:focus-visible {
      outline: 3px solid var(--focus);
      outline-offset: 1px;
    }
    .preview {
      font-family: var(--mono);
      font-size: 0.85rem;
      color: var(--muted);
      min-height: 1.2em;
    }
    .preview strong { color: var(--ink); font-weight: 600; }
    button[type="submit"] {
      font: inherit;
      font-weight: 700;
      color: var(--accent-ink);
      background: var(--accent);
      border: none;
      border-radius: var(--radius);
      padding: 0.75rem 1rem;
      cursor: pointer;
    }
    button[type="submit"]:hover { filter: brightness(1.05); }
    button[type="submit"]:focus-visible {
      outline: 3px solid var(--focus);
      outline-offset: 2px;
    }
    button[type="submit"]:disabled {
      opacity: 0.6;
      cursor: not-allowed;
    }
    .msg {
      border-radius: var(--radius);
      padding: 0.75rem 0.9rem;
      font-size: 0.9rem;
      line-height: 1.4;
      display: none;
    }
    .msg.show { display: block; }
    .msg.err { background: var(--danger-bg); color: var(--danger); border: 1px solid var(--danger); }
    .msg.ok { background: var(--ok-bg); color: var(--ok); border: 1px solid var(--ok); }
    .msg a { color: inherit; font-weight: 700; }
    footer {
      margin-top: 1.5rem;
      color: var(--muted);
      font-size: 0.8rem;
    }
  </style>
</head>
<body>
  <div class="wrap">
    <header>
      <p class="brand">Existan</p>
      <button type="button" class="theme-btn" id="themeBtn" aria-pressed="false">Light mode</button>
    </header>
    <h1>Create a workspace</h1>
    <p class="lede">Pick a subdomain. You will land on Admin Setup for that board.</p>
    <form id="form" novalidate>
      <label>
        Workspace slug
        <input id="slug" name="slug" autocomplete="off" spellcheck="false"
               pattern="[a-z0-9][a-z0-9-]{1,30}[a-z0-9]" maxlength="32"
               required aria-describedby="preview" />
      </label>
      <p class="preview" id="preview" aria-live="polite">https://<strong>…</strong>.__BASE_DOMAIN__</p>
      __INVITE_FIELD__
      <button type="submit" id="submit">Create workspace</button>
      <div class="msg err" id="err" role="alert"></div>
      <div class="msg ok" id="ok" role="status"></div>
    </form>
    <footer>Self-hosted Existan · isolated org containers</footer>
  </div>
  <script>
    const base = "__BASE_DOMAIN__";
    const needInvite = __NEED_INVITE__;
    const slug = document.getElementById("slug");
    const preview = document.getElementById("preview");
    const form = document.getElementById("form");
    const err = document.getElementById("err");
    const ok = document.getElementById("ok");
    const submit = document.getElementById("submit");
    const themeBtn = document.getElementById("themeBtn");
    const root = document.documentElement;

    function setTheme(t) {
      root.setAttribute("data-theme", t);
      const light = t === "light";
      themeBtn.textContent = light ? "Dark mode" : "Light mode";
      themeBtn.setAttribute("aria-pressed", light ? "true" : "false");
      try { localStorage.setItem("existan-signup-theme", t); } catch (e) {}
    }
    try {
      const saved = localStorage.getItem("existan-signup-theme");
      if (saved === "light" || saved === "dark") setTheme(saved);
    } catch (e) {}
    themeBtn.addEventListener("click", () => {
      setTheme(root.getAttribute("data-theme") === "light" ? "dark" : "light");
    });

    function updatePreview() {
      const v = (slug.value || "…").toLowerCase();
      preview.innerHTML = "https://<strong>" + v.replace(/[<>&]/g, "") + "</strong>." + base;
    }
    slug.addEventListener("input", updatePreview);
    updatePreview();

    form.addEventListener("submit", async (e) => {
      e.preventDefault();
      err.classList.remove("show");
      ok.classList.remove("show");
      err.textContent = "";
      ok.textContent = "";
      const body = { slug: slug.value.trim().toLowerCase() };
      if (needInvite) {
        body.invite_code = (document.getElementById("invite") || {}).value || "";
      }
      submit.disabled = true;
      try {
        const res = await fetch("/api/orgs", {
          method: "POST",
          headers: { "Content-Type": "application/json", "Accept": "application/json" },
          body: JSON.stringify(body),
        });
        const data = await res.json().catch(() => ({}));
        if (!res.ok) {
          err.textContent = data.error || ("Request failed (" + res.status + ")");
          err.classList.add("show");
          return;
        }
        ok.innerHTML = "Workspace ready — <a href=\\"" + data.url + "\\">" + data.url + "</a>";
        ok.classList.add("show");
      } catch (ex) {
        err.textContent = "Network error — try again.";
        err.classList.add("show");
      } finally {
        submit.disabled = false;
      }
    });
  </script>
</body>
</html>
"""


def render_index() -> bytes:
    invite_field = ""
    need_invite = "true" if INVITE_CODE else "false"
    if INVITE_CODE:
        invite_field = """
      <label>
        Invite code
        <input id="invite" name="invite_code" type="password" autocomplete="one-time-code" required />
      </label>"""
    html = (
        INDEX_HTML.replace("__BASE_DOMAIN__", BASE_DOMAIN)
        .replace("__INVITE_FIELD__", invite_field)
        .replace("__NEED_INVITE__", need_invite)
    )
    return html.encode("utf-8")


# ---------------------------------------------------------------------------
# HTTP handler
# ---------------------------------------------------------------------------

class Handler(BaseHTTPRequestHandler):
    server_version = "existan-provisioner/1.0"
    timeout = REQUEST_TIMEOUT

    def log_message(self, fmt: str, *args) -> None:
        log("HTTP", "%s - %s" % (self.address_string(), fmt % args))

    def address_string(self) -> str:
        return self._peer() or "unix"

    def _peer(self) -> str:
        ca = self.client_address
        return ca[0] if isinstance(ca, tuple) and ca else ""

    def _trusted_proxy(self) -> bool:
        peer = self._peer()
        if not peer:  # Unix domain socket peer
            return True
        return TRUST_PROXY and peer == "127.0.0.1"

    def _client_ip(self) -> str:
        peer = self._peer() or "unix"
        if not self._trusted_proxy():
            return peer
        xff = self.headers.get("X-Forwarded-For", "")
        if not xff:
            return peer
        # Walk right to left; skip our own proxy hops, take first real client.
        for hop in reversed([h.strip() for h in xff.split(",")]):
            try:
                addr = ipaddress.ip_address(hop)
            except ValueError:
                return peer
            if addr.is_loopback:
                continue
            return str(addr)
        return peer

    def _send(self, code: int, body: bytes, content_type: str) -> None:
        self.send_response(code)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Cache-Control", "no-store")
        self.send_header(
            "Content-Security-Policy",
            "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; "
            "connect-src 'self'; img-src 'self' data:; base-uri 'none'; "
            "form-action 'self'; frame-ancestors 'none'",
        )
        self.send_header("X-Content-Type-Options", "nosniff")
        self.send_header("Referrer-Policy", "no-referrer")
        self.send_header("Strict-Transport-Security", "max-age=63072000; includeSubDomains")
        self.end_headers()
        self.wfile.write(body)

    def _json(self, code: int, obj: dict) -> None:
        data = json.dumps(obj).encode("utf-8")
        self._send(code, data, "application/json; charset=utf-8")

    def do_GET(self) -> None:  # noqa: N802
        path = self.path.split("?", 1)[0]
        if path in ("/", "/index.html"):
            self._send(200, render_index(), "text/html; charset=utf-8")
            return
        if path == "/api/health":
            self._json(200, {"ok": True, "service": "existan-provisioner", "base_domain": BASE_DOMAIN})
            return
        self._json(404, {"error": "not found"})

    def _origin_ok(self) -> bool:
        origin = self.headers.get("Origin")
        if origin is None:
            return True  # non-browser client
        allowed = {f"https://signup.{BASE_DOMAIN}", f"https://{BASE_DOMAIN}"}
        return origin.strip().lower() in allowed

    def _read_length(self) -> Optional[int]:
        raw = (self.headers.get("Content-Length") or "").strip()
        if raw == "":
            return 0
        if not (raw.isascii() and raw.isdigit()) or len(raw) > 9:
            return None
        return int(raw)

    def do_POST(self) -> None:  # noqa: N802
        path = self.path.split("?", 1)[0]
        if path != "/api/orgs":
            self._json(404, {"error": "not found"})
            return

        if not self._origin_ok():
            self._json(403, {"error": "origin not allowed"})
            return

        ctype = (self.headers.get("Content-Type") or "").split(";", 1)[0].strip().lower()
        if ctype != "application/json":
            self._json(415, {"error": "Content-Type must be application/json"})
            return

        length = self._read_length()
        if length is None:
            self._json(400, {"error": "invalid Content-Length"})
            return
        if length > MAX_BODY:
            self._json(413, {"error": "payload too large"})
            return

        ip = self._client_ip()
        if rate_limited(ip):
            log("WARN", f"rate limit hit for {rate_bucket(ip)}")
            self._json(429, {"error": "rate limit exceeded — try again shortly"})
            return

        try:
            raw = self.rfile.read(length) if length else b"{}"
        except (socket.timeout, TimeoutError, OSError):
            self.close_connection = True
            self._json(408, {"error": "request timeout"})
            return
        invite = ""
        slug = ""
        try:
            payload = json.loads(raw.decode("utf-8") or "{}")
            if not isinstance(payload, dict):
                raise ValueError("expected object")
            slug = str(payload.get("slug", "")).strip().lower()
            invite = str(payload.get("invite_code", "")).strip()
        except (ValueError, UnicodeDecodeError, RecursionError):
            self._json(400, {"error": "invalid JSON body"})
            return

        ok_auth, auth_err = check_auth(self.headers, invite)
        if not ok_auth:
            self._json(401, {"error": auth_err})
            return

        err = validate_slug(slug)
        if err:
            self._json(400, {"error": err})
            return

        if not _create_slots.acquire(blocking=False):
            self._json(503, {"error": "too many concurrent creations — try again shortly"})
            return
        try:
            with _org_create_lock:
                if MAX_ORGS > 0 and count_orgs() >= MAX_ORGS:
                    log("WARN", "org cap reached")
                    self._json(503, {"error": "organization limit reached"})
                    return
                rc, stdout, stderr = create_org(slug)
        finally:
            _create_slots.release()
        if rc != 0:
            msg = _redact(stderr or stdout or f"create failed (exit {rc})")
            last = msg.strip().splitlines()[-1] if msg.strip() else msg
            self._json(409 if "already exists" in msg.lower() else 500, {"error": last})
            return

        url = f"https://{slug}.{BASE_DOMAIN}"
        for line in reversed((stdout or "").splitlines()):
            line = line.strip()
            if line.startswith("https://"):
                url = line
                break
        resp = {"slug": slug, "url": url, "status": "created"}
        token = parse_setup_token(stdout)
        if token:
            resp["setup_token"] = token
        self._json(201, resp)


class UnixHTTPServer(UnixStreamServer, ThreadingHTTPServer):
    """ThreadingHTTPServer on an AF_UNIX socket."""

    address_family = socket.AF_UNIX

    def server_bind(self) -> None:
        UnixStreamServer.server_bind(self)
        self.server_name = "unix"
        self.server_port = 0

    def get_request(self):
        conn, _ = super().get_request()
        return conn, ""


def make_unix_server(path: str, handler=Handler) -> "UnixHTTPServer":
    try:
        if os.path.exists(path) or os.path.islink(path):
            os.unlink(path)
    except OSError:
        pass
    old = os.umask(0o117)
    try:
        httpd = UnixHTTPServer(path, handler)
    finally:
        os.umask(old)
    os.chmod(path, 0o660)
    return httpd


def main() -> None:
    where = SOCKET_PATH or f"{BIND}:{PORT}"
    log("STEP", f"starting provisioner on {where} (BASE_DOMAIN={BASE_DOMAIN})")
    if INVITE_CODE:
        log("INFO", "invite code accepted for POST /api/orgs")
    if ADMIN_TOKEN:
        log("INFO", "admin bearer token accepted")
    if not INVITE_CODE and not ADMIN_TOKEN:
        if ALLOW_OPEN:
            log("WARN", "PROVISIONER_ALLOW_OPEN=1 — create is open (rate-limited)")
        else:
            log("ERR", "no invite code or admin token and PROVISIONER_ALLOW_OPEN!=1 — all creates will be rejected")
    log("INFO", f"existan-org bin: {EXISTAN_ORG_BIN}")
    if SOCKET_PATH:
        httpd = make_unix_server(SOCKET_PATH)
    else:
        httpd = ThreadingHTTPServer((BIND, PORT), Handler)
    try:
        log("OK", f"listening {where}")
        httpd.serve_forever()
    except KeyboardInterrupt:
        log("INFO", "shutting down")
        httpd.server_close()


if __name__ == "__main__":
    main()
