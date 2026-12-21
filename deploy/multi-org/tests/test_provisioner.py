#!/usr/bin/env python3
"""Unit/integration tests for the self-serve provisioner (stdlib only)."""
from __future__ import annotations

import importlib.util
import json
import os
import sys
import tempfile
import threading
import time
import unittest
from http.server import ThreadingHTTPServer
from pathlib import Path
from unittest import mock
from urllib.error import HTTPError
from urllib.request import Request, urlopen

ROOT = Path(__file__).resolve().parents[1]
SERVER_PATH = ROOT / "provisioner" / "server.py"


def load_server(env: dict):
    for k, v in env.items():
        if v is None:
            os.environ.pop(k, None)
        else:
            os.environ[k] = v
    # Force colors off for clean test output
    os.environ["NO_COLOR"] = "1"
    os.environ.pop("FORCE_COLOR", None)
    spec = importlib.util.spec_from_file_location("existan_provisioner", SERVER_PATH)
    mod = importlib.util.module_from_spec(spec)
    assert spec.loader is not None
    # Re-exec module fresh each time
    sys.modules.pop("existan_provisioner", None)
    spec.loader.exec_module(mod)
    return mod


class ProvisionerTests(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory()
        self.bin = Path(self.tmp.name) / "existan-org"
        self.bin.write_text(
            "#!/usr/bin/env bash\n"
            "echo \"create args: $*\" >&2\n"
            "if [ \"$1\" = create ] && [ \"$2\" = \"bad--slug\" ]; then exit 2; fi\n"
            "echo \"https://$2.boards.test\"\n"
            "exit 0\n",
            encoding="utf-8",
        )
        self.bin.chmod(0o755)
        self.mod = load_server(
            {
                "BASE_DOMAIN": "boards.test",
                "PROVISIONER_BIND": "127.0.0.1",
                "PROVISIONER_PORT": "0",
                "PROVISIONER_INVITE_CODE": "invite-me",
                "PROVISIONER_ADMIN_TOKEN": "admin-secret",
                "PROVISIONER_ALLOW_OPEN": None,
                "PROVISIONER_TRUST_PROXY": None,
                "PROVISIONER_SOCKET": None,
                "PROVISIONER_MAX_ORGS": None,
                "PROVISIONER_MAX_CONCURRENT_CREATES": None,
                "EXISTAN_ORGS_ROOT": None,
                "PROVISIONER_RATE_LIMIT": "3",
                "PROVISIONER_RATE_WINDOW_SEC": "60",
                "EXISTAN_ORG_BIN": str(self.bin),
            }
        )
        # Reset rate limiter
        self.mod._rate_hits.clear()
        self.httpd = ThreadingHTTPServer(("127.0.0.1", 0), self.mod.Handler)
        self.port = self.httpd.server_address[1]
        self.thread = threading.Thread(target=self.httpd.serve_forever, daemon=True)
        self.thread.start()
        time.sleep(0.05)

    def tearDown(self) -> None:
        self.httpd.shutdown()
        self.httpd.server_close()
        self.tmp.cleanup()

    def _url(self, path: str) -> str:
        return f"http://127.0.0.1:{self.port}{path}"

    def _get(self, path: str):
        with urlopen(self._url(path), timeout=5) as r:
            return r.status, r.read(), dict(r.headers)

    def _post(self, path: str, payload: dict, headers: dict | None = None):
        data = json.dumps(payload).encode("utf-8")
        hdrs = {"Content-Type": "application/json", "Accept": "application/json"}
        if headers:
            hdrs.update(headers)
        req = Request(self._url(path), data=data, headers=hdrs, method="POST")
        try:
            with urlopen(req, timeout=5) as r:
                return r.status, json.loads(r.read().decode("utf-8"))
        except HTTPError as e:
            body = e.read().decode("utf-8")
            try:
                parsed = json.loads(body)
            except json.JSONDecodeError:
                parsed = {"error": body}
            return e.code, parsed

    def test_health(self):
        status, body, _ = self._get("/api/health")
        self.assertEqual(status, 200)
        data = json.loads(body.decode("utf-8"))
        self.assertTrue(data["ok"])
        self.assertEqual(data["service"], "existan-provisioner")

    def test_ui_served(self):
        status, body, headers = self._get("/")
        self.assertEqual(status, 200)
        self.assertIn("text/html", headers.get("Content-Type", ""))
        html = body.decode("utf-8")
        self.assertIn("Existan", html)
        self.assertIn("data-theme=\"dark\"", html)
        self.assertIn("boards.test", html)
        self.assertIn("Invite code", html)

    def test_slug_validation(self):
        self.assertIsNotNone(self.mod.validate_slug("ab"))
        self.assertIsNotNone(self.mod.validate_slug("www"))
        self.assertIsNotNone(self.mod.validate_slug("Admin"))
        self.assertIsNone(self.mod.validate_slug("acme-co"))

    def test_create_requires_invite(self):
        code, data = self._post("/api/orgs", {"slug": "acme-co"})
        self.assertEqual(code, 401)
        self.assertIn("invite", data["error"].lower())

    def test_create_with_invite(self):
        code, data = self._post(
            "/api/orgs",
            {"slug": "acme-co", "invite_code": "invite-me"},
        )
        self.assertEqual(code, 201)
        self.assertEqual(data["slug"], "acme-co")
        self.assertEqual(data["status"], "created")
        self.assertEqual(data["url"], "https://acme-co.boards.test")

    def test_create_with_admin_token(self):
        code, data = self._post(
            "/api/orgs",
            {"slug": "beta-org"},
            headers={"Authorization": "Bearer admin-secret"},
        )
        self.assertEqual(code, 201)
        self.assertEqual(data["slug"], "beta-org")

    def test_invalid_admin_token(self):
        code, data = self._post(
            "/api/orgs",
            {"slug": "gamma-org"},
            headers={"Authorization": "Bearer wrong"},
        )
        self.assertEqual(code, 401)

    def test_reserved_slug(self):
        code, data = self._post(
            "/api/orgs",
            {"slug": "signup", "invite_code": "invite-me"},
        )
        self.assertEqual(code, 400)
        self.assertIn("reserved", data["error"])

    def test_rate_limit(self):
        for _ in range(3):
            code, _ = self._post(
                "/api/orgs",
                {"slug": "rate-ok1", "invite_code": "invite-me"},
            )
            # may 201 or 409-ish depending on stub; just consume budget
            self.assertIn(code, (201, 400, 409, 500))
        code, data = self._post(
            "/api/orgs",
            {"slug": "rate-blocked", "invite_code": "invite-me"},
        )
        self.assertEqual(code, 429)
        self.assertIn("rate", data["error"].lower())

    def test_subprocess_no_shell(self):
        calls = []

        def fake_run(cmd, **kwargs):
            calls.append((cmd, kwargs))

            class R:
                returncode = 0
                stdout = "https://shell-safe.boards.test\n"
                stderr = ""

            return R()

        with mock.patch.object(self.mod.subprocess, "run", side_effect=fake_run):
            # Bypass rate limit by clearing
            self.mod._rate_hits.clear()
            code, data = self._post(
                "/api/orgs",
                {"slug": "shell-safe", "invite_code": "invite-me"},
            )
        self.assertEqual(code, 201)
        self.assertEqual(len(calls), 1)
        cmd, kwargs = calls[0]
        self.assertIsInstance(cmd, list)
        self.assertEqual(cmd[0], str(self.bin))
        self.assertEqual(cmd[1:], ["create", "shell-safe"])
        self.assertFalse(kwargs.get("shell", False))

    def test_shell_metachar_slug_rejected(self):
        code, data = self._post(
            "/api/orgs",
            {"slug": "acme;rm -rf /", "invite_code": "invite-me"},
        )
        self.assertEqual(code, 400)

    def _raw_post(self, body: bytes, headers: dict):
        req = Request(self._url("/api/orgs"), data=body, headers=headers, method="POST")
        try:
            with urlopen(req, timeout=5) as r:
                return r.status, json.loads(r.read().decode("utf-8"))
        except HTTPError as e:
            return e.code, json.loads(e.read().decode("utf-8") or "{}")

    def _raw_socket(self, request: bytes) -> bytes:
        import socket as _s

        with _s.create_connection(("127.0.0.1", self.port), timeout=5) as c:
            c.sendall(request)
            buf = b""
            while True:
                chunk = c.recv(4096)
                if not chunk:
                    break
                buf += chunk
            return buf

    def test_security_headers(self):
        _, _, h = self._get("/")
        self.assertIn("frame-ancestors 'none'", h["Content-Security-Policy"])
        self.assertEqual(h["X-Content-Type-Options"], "nosniff")
        self.assertEqual(h["Referrer-Policy"], "no-referrer")
        self.assertIn("max-age", h["Strict-Transport-Security"])

    def test_content_length_invalid_rejected(self):
        for bad in ("abc", "-1", "1.5", "65537", "99999999999999"):
            req = (
                "POST /api/orgs HTTP/1.1\r\nHost: x\r\nContent-Type: application/json\r\n"
                f"Content-Length: {bad}\r\nConnection: close\r\n\r\n{{}}"
            ).encode()
            resp = self._raw_socket(req)
            status = int(resp.split(b" ", 2)[1])
            self.assertIn(status, (400, 413), bad)
        self.assertEqual(int(self._raw_socket(
            b"POST /api/orgs HTTP/1.1\r\nHost: x\r\nContent-Type: application/json\r\n"
            b"Content-Length: 65537\r\nConnection: close\r\n\r\n").split(b" ", 2)[1]), 413)
        self.assertEqual(int(self._raw_socket(
            b"POST /api/orgs HTTP/1.1\r\nHost: x\r\nContent-Type: application/json\r\n"
            b"Content-Length: -1\r\nConnection: close\r\n\r\n").split(b" ", 2)[1]), 400)

    def test_form_urlencoded_rejected(self):
        code, data = self._raw_post(
            b"slug=acme-co&invite_code=invite-me",
            {"Content-Type": "application/x-www-form-urlencoded"},
        )
        self.assertEqual(code, 415)

    def test_origin_checks(self):
        h = {"Content-Type": "application/json"}
        body = json.dumps({"slug": "origin-ok", "invite_code": "invite-me"}).encode()
        for good in ("https://signup.boards.test", "https://boards.test"):
            self.mod._rate_hits.clear()
            code, _ = self._raw_post(body, {**h, "Origin": good})
            self.assertEqual(code, 201, good)
        for bad in ("https://evil.example", "null", "http://signup.boards.test"):
            code, _ = self._raw_post(body, {**h, "Origin": bad})
            self.assertEqual(code, 403, bad)

    def test_invalid_json_and_recursion(self):
        h = {"Content-Type": "application/json"}
        code, _ = self._raw_post(b"{not json", h)
        self.assertEqual(code, 400)
        code, _ = self._raw_post(b"[" * 20000, h)
        self.assertEqual(code, 400)
        code, _ = self._raw_post(b"\xff\xfe", h)
        self.assertEqual(code, 400)

    def test_admin_token_only_without_header_fails(self):
        self._reload(invite="", admin="admin-secret")
        code, _ = self._post("/api/orgs", {"slug": "no-auth-hdr"})
        self.assertEqual(code, 401)
        code, _ = self._post(
            "/api/orgs", {"slug": "with-hdr"}, headers={"Authorization": "Bearer admin-secret"}
        )
        self.assertEqual(code, 201)

    def test_unconfigured_fails_closed(self):
        self._reload(invite="", admin="")
        code, _ = self._post("/api/orgs", {"slug": "closed-org"})
        self.assertEqual(code, 401)

    def _reload(self, invite: str, admin: str):
        self.mod.INVITE_CODE = invite
        self.mod.ADMIN_TOKEN = admin
        self.mod._rate_hits.clear()

    def test_secret_equal(self):
        self.assertTrue(self.mod.secret_equal("a", "a"))
        self.assertFalse(self.mod.secret_equal("a", "aa"))
        self.assertFalse(self.mod.secret_equal("", "x"))

    def test_xff_ignored_from_untrusted_peer(self):
        # peer is 127.0.0.1 but TRUST_PROXY unset: XFF must not affect bucket
        for i in range(3):
            code, _ = self._post(
                "/api/orgs",
                {"slug": f"xff-ok{i}", "invite_code": "invite-me"},
                headers={"X-Forwarded-For": f"203.0.113.{i}"},
            )
            self.assertEqual(code, 201)
        code, _ = self._post(
            "/api/orgs",
            {"slug": "xff-blocked", "invite_code": "invite-me"},
            headers={"X-Forwarded-For": "203.0.113.99"},
        )
        self.assertEqual(code, 429)

    def test_xff_trusted_rightmost_untrusted(self):
        self.mod.TRUST_PROXY = True
        for i in range(4):
            code, _ = self._post(
                "/api/orgs",
                {"slug": f"xff-t{i}", "invite_code": "invite-me"},
                headers={"X-Forwarded-For": f"198.51.100.{i}, 203.0.113.7, 127.0.0.1"},
            )
            self.assertEqual(code, 201 if i < 3 else 429)
        # different real client (rightmost non-loopback) has its own budget
        code, _ = self._post(
            "/api/orgs",
            {"slug": "xff-other", "invite_code": "invite-me"},
            headers={"X-Forwarded-For": "203.0.113.8"},
        )
        self.assertEqual(code, 201)

    def test_rate_bucket_ipv6_slash64(self):
        rb = self.mod.rate_bucket
        self.assertEqual(rb("2001:db8:1:2::1"), rb("2001:db8:1:2:ffff::9"))
        self.assertNotEqual(rb("2001:db8:1:2::1"), rb("2001:db8:1:3::1"))
        self.assertEqual(rb("192.0.2.1"), "192.0.2.1")

    def test_max_orgs_cap(self):
        with tempfile.TemporaryDirectory() as root:
            for n in ("a1x", "b2x"):
                (Path(root) / n).mkdir()
            self.mod.ORGS_ROOT = root
            self.mod.MAX_ORGS = 2
            code, data = self._post("/api/orgs", {"slug": "cap-org", "invite_code": "invite-me"})
            self.assertEqual(code, 503)
            self.mod.MAX_ORGS = 3
            code, _ = self._post("/api/orgs", {"slug": "cap-org", "invite_code": "invite-me"})
            self.assertEqual(code, 201)

    def test_concurrent_create_cap(self):
        sem = threading.BoundedSemaphore(1)
        sem.acquire()
        self.mod._create_slots = sem
        code, _ = self._post("/api/orgs", {"slug": "busy-org", "invite_code": "invite-me"})
        self.assertEqual(code, 503)

    def test_max_orgs_serialized_with_create_lock(self):
        """N9: count check + create share _org_create_lock (no TOCTOU under concurrency)."""
        self.assertTrue(hasattr(self.mod, "_org_create_lock"))
        self.assertIsInstance(self.mod._org_create_lock, type(threading.Lock()))
        held = []

        def slow_create(slug: str):
            held.append(self.mod._org_create_lock.locked())
            return 0, f"https://{slug}.boards.test\n", ""

        with tempfile.TemporaryDirectory() as root:
            self.mod.ORGS_ROOT = root
            self.mod.MAX_ORGS = 1
            with mock.patch.object(self.mod, "create_org", side_effect=slow_create):
                code, _ = self._post("/api/orgs", {"slug": "lock-org", "invite_code": "invite-me"})
            self.assertEqual(code, 201)
            # create_org ran while the lock was held by the request handler.
            self.assertTrue(any(held))

    def test_setup_token_returned_not_logged(self):
        def fake_run(cmd, **kwargs):
            class R:
                returncode = 0
                stdout = "SETUP_TOKEN=tok-123\nhttps://tk.boards.test\n"
                stderr = ""

            return R()

        with mock.patch.object(self.mod.subprocess, "run", side_effect=fake_run), \
                mock.patch.object(self.mod, "log") as lg:
            code, data = self._post("/api/orgs", {"slug": "tk-org", "invite_code": "invite-me"})
        self.assertEqual(code, 201)
        self.assertEqual(data["setup_token"], "tok-123")
        self.assertEqual(data["url"], "https://tk.boards.test")
        self.assertNotIn("tok-123", " ".join(str(c) for c in lg.call_args_list))

    def test_no_setup_token_when_absent(self):
        code, data = self._post("/api/orgs", {"slug": "plain-org", "invite_code": "invite-me"})
        self.assertEqual(code, 201)
        self.assertNotIn("setup_token", data)


class UnixSocketTests(unittest.TestCase):
    def test_unix_socket_bind_mode_and_xff_trust(self):
        import socket as _s
        import stat

        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        binp = Path(tmp.name) / "existan-org"
        binp.write_text("#!/bin/sh\necho https://$2.uds.test\n", encoding="utf-8")
        binp.chmod(0o755)
        mod = load_server(
            {
                "BASE_DOMAIN": "uds.test",
                "PROVISIONER_INVITE_CODE": "inv",
                "PROVISIONER_ADMIN_TOKEN": None,
                "PROVISIONER_ALLOW_OPEN": None,
                "PROVISIONER_TRUST_PROXY": None,
                "PROVISIONER_RATE_LIMIT": "2",
                "EXISTAN_ORG_BIN": str(binp),
                "EXISTAN_ORGS_ROOT": str(Path(tmp.name) / "orgs"),
            }
        )
        mod._rate_hits.clear()
        sock = str(Path(tmp.name) / "p.sock")
        httpd = mod.make_unix_server(sock)
        self.addCleanup(httpd.server_close)
        threading.Thread(target=httpd.serve_forever, daemon=True).start()
        self.addCleanup(httpd.shutdown)
        self.assertEqual(stat.S_IMODE(os.stat(sock).st_mode), 0o660)

        def post(slug, xff):
            body = json.dumps({"slug": slug, "invite_code": "inv"}).encode()
            req = (
                f"POST /api/orgs HTTP/1.1\r\nHost: x\r\nContent-Type: application/json\r\n"
                f"X-Forwarded-For: {xff}\r\nContent-Length: {len(body)}\r\n"
                f"Connection: close\r\n\r\n"
            ).encode() + body
            with _s.socket(_s.AF_UNIX) as c:
                c.settimeout(5)
                c.connect(sock)
                c.sendall(req)
                buf = b""
                while True:
                    d = c.recv(4096)
                    if not d:
                        break
                    buf += d
            return int(buf.split(b" ", 2)[1])

        # Unix peer is trusted: distinct XFF clients get distinct buckets.
        self.assertEqual(post("uds-aaa", "198.51.100.1"), 201)
        self.assertEqual(post("uds-bbb", "198.51.100.1"), 201)
        self.assertEqual(post("uds-ccc", "198.51.100.1"), 429)
        self.assertEqual(post("uds-ddd", "198.51.100.2"), 201)



class OpenProvisionerTests(unittest.TestCase):
    """No invite / admin token: open but rate-limited."""

    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory()
        self.bin = Path(self.tmp.name) / "existan-org"
        self.bin.write_text(
            "#!/bin/sh\necho https://$2.open.test\nexit 0\n",
            encoding="utf-8",
        )
        self.bin.chmod(0o755)
        self.mod = load_server(
            {
                "BASE_DOMAIN": "open.test",
                "PROVISIONER_INVITE_CODE": "",
                "PROVISIONER_ADMIN_TOKEN": "",
                "PROVISIONER_ALLOW_OPEN": "1",
                "PROVISIONER_RATE_LIMIT": "100",
                "EXISTAN_ORG_BIN": str(self.bin),
            }
        )
        self.mod._rate_hits.clear()
        self.httpd = ThreadingHTTPServer(("127.0.0.1", 0), self.mod.Handler)
        self.port = self.httpd.server_address[1]
        threading.Thread(target=self.httpd.serve_forever, daemon=True).start()
        time.sleep(0.05)

    def tearDown(self) -> None:
        self.httpd.shutdown()
        self.httpd.server_close()
        self.tmp.cleanup()

    def test_open_create(self):
        data = json.dumps({"slug": "open-org"}).encode()
        req = Request(
            f"http://127.0.0.1:{self.port}/api/orgs",
            data=data,
            headers={"Content-Type": "application/json"},
            method="POST",
        )
        with urlopen(req, timeout=5) as r:
            self.assertEqual(r.status, 201)
            body = json.loads(r.read().decode())
            self.assertEqual(body["status"], "created")


if __name__ == "__main__":
    unittest.main(verbosity=2)
