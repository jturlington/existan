#!/usr/bin/env python3
"""Existan self-serve org provisioner — stdlib only.

Binds to 127.0.0.1:8890 by default. Proxied by Caddy at signup.<BASE_DOMAIN>.
Honors NO_COLOR / FORCE_COLOR for colorful console logging.
"""
from __future__ import annotations

import json
import os
import re
import subprocess
import sys
import threading
import time
from collections import defaultdict, deque
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Deque, Dict, Optional, Tuple
from urllib.parse import parse_qs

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
RATE_LIMIT = int(os.environ.get("PROVISIONER_RATE_LIMIT", "5"))
RATE_WINDOW = int(os.environ.get("PROVISIONER_RATE_WINDOW_SEC", "60"))
EXISTAN_ORG_BIN = os.environ.get("EXISTAN_ORG_BIN", "/usr/local/bin/existan-org")
HERE = Path(__file__).resolve().parent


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


def rate_limited(ip: str) -> bool:
    now = time.time()
    with _rate_lock:
        q = _rate_hits[ip]
        while q and now - q[0] > RATE_WINDOW:
            q.popleft()
        if len(q) >= RATE_LIMIT:
            return True
        q.append(now)
        return False


# ---------------------------------------------------------------------------
# Auth
# ---------------------------------------------------------------------------

def check_auth(headers, body_invite: str) -> Tuple[bool, str]:
    """Return (ok, error_message). Admin bearer OR invite code when configured."""
    auth = headers.get("Authorization", "")
    if ADMIN_TOKEN and auth.startswith("Bearer "):
        token = auth[7:].strip()
        if token and token == ADMIN_TOKEN:
            return True, ""
        return False, "invalid admin token"

    if INVITE_CODE:
        if body_invite and body_invite == INVITE_CODE:
            return True, ""
        return False, "invite code required"

    # No invite and no admin token configured: open (still rate-limited).
    return True, ""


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
        log("ERR", f"create failed rc={proc.returncode}: {stderr or stdout}")
    return proc.returncode, stdout, stderr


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

    def log_message(self, fmt: str, *args) -> None:
        log("HTTP", "%s - %s" % (self.address_string(), fmt % args))

    def _client_ip(self) -> str:
        # Prefer left-most X-Forwarded-For when behind Caddy on localhost.
        xff = self.headers.get("X-Forwarded-For", "")
        if xff:
            return xff.split(",")[0].strip() or self.client_address[0]
        return self.client_address[0]

    def _send(self, code: int, body: bytes, content_type: str) -> None:
        self.send_response(code)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Cache-Control", "no-store")
        self.send_header("X-Content-Type-Options", "nosniff")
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

    def do_POST(self) -> None:  # noqa: N802
        path = self.path.split("?", 1)[0]
        if path != "/api/orgs":
            self._json(404, {"error": "not found"})
            return

        ip = self._client_ip()
        if rate_limited(ip):
            log("WARN", f"rate limit hit for {ip}")
            self._json(429, {"error": "rate limit exceeded — try again shortly"})
            return

        length = int(self.headers.get("Content-Length", "0") or 0)
        if length > 65536:
            self._json(413, {"error": "payload too large"})
            return
        raw = self.rfile.read(length) if length else b"{}"
        ctype = self.headers.get("Content-Type", "")
        invite = ""
        slug = ""
        try:
            if "application/json" in ctype:
                payload = json.loads(raw.decode("utf-8") or "{}")
                if not isinstance(payload, dict):
                    raise ValueError("expected object")
                slug = str(payload.get("slug", "")).strip().lower()
                invite = str(payload.get("invite_code", "")).strip()
            else:
                qs = parse_qs(raw.decode("utf-8"))
                slug = (qs.get("slug", [""])[0] or "").strip().lower()
                invite = (qs.get("invite_code", [""])[0] or "").strip()
        except (ValueError, UnicodeDecodeError, json.JSONDecodeError):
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

        rc, stdout, stderr = create_org(slug)
        if rc != 0:
            msg = stderr or stdout or f"create failed (exit {rc})"
            # Avoid leaking host paths excessively; keep last line.
            last = msg.strip().splitlines()[-1] if msg.strip() else msg
            self._json(409 if "already exists" in msg.lower() else 500, {"error": last})
            return

        url = f"https://{slug}.{BASE_DOMAIN}"
        # Prefer URL printed by existan-org if present.
        for line in reversed((stdout or "").splitlines()):
            line = line.strip()
            if line.startswith("https://"):
                url = line
                break
        self._json(201, {"slug": slug, "url": url, "status": "created"})


def main() -> None:
    log("STEP", f"starting provisioner on {BIND}:{PORT} (BASE_DOMAIN={BASE_DOMAIN})")
    if INVITE_CODE:
        log("INFO", "invite code required for POST /api/orgs")
    if ADMIN_TOKEN:
        log("INFO", "admin bearer token accepted")
    if not INVITE_CODE and not ADMIN_TOKEN:
        log("WARN", "no invite code or admin token — create is open (rate-limited)")
    log("INFO", f"existan-org bin: {EXISTAN_ORG_BIN}")
    httpd = ThreadingHTTPServer((BIND, PORT), Handler)
    try:
        log("OK", f"listening http://{BIND}:{PORT}")
        httpd.serve_forever()
    except KeyboardInterrupt:
        log("INFO", "shutting down")
        httpd.server_close()


if __name__ == "__main__":
    main()
