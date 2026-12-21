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
