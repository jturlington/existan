#!/usr/bin/env python3
"""Seed 100 enriched cards and benchmark 1000 keep-alive GETs against release binary."""

from __future__ import annotations

import json
import os
import statistics
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
from http.client import HTTPConnection
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
BIN = ROOT / "server-rs" / "target" / "release" / "existan"
WEB_DIST = ROOT / "web" / "dist"


def percentile(sorted_vals: list[float], p: float) -> float:
    if not sorted_vals:
        return 0.0
    k = (len(sorted_vals) - 1) * (p / 100.0)
    f = int(k)
    c = min(f + 1, len(sorted_vals) - 1)
    if f == c:
        return sorted_vals[f]
    return sorted_vals[f] + (sorted_vals[c] - sorted_vals[f]) * (k - f)


def wait_health(host: str, port: int, timeout: float = 15.0) -> None:
    deadline = time.time() + timeout
    while time.time() < deadline:
        try:
            with urllib.request.urlopen(f"http://{host}:{port}/api/health", timeout=1) as resp:
                if resp.status == 200:
                    return
        except Exception:
            time.sleep(0.05)
    raise RuntimeError("server did not become healthy")


def api_json(conn: HTTPConnection, method: str, path: str, body: dict | None = None) -> dict:
    payload = None
    headers = {"Connection": "keep-alive"}
    if body is not None:
        payload = json.dumps(body).encode()
        headers["Content-Type"] = "application/json"
    conn.request(method, path, body=payload, headers=headers)
    resp = conn.getresponse()
    data = resp.read()
    if resp.status >= 400:
        raise RuntimeError(f"{method} {path} -> {resp.status}: {data[:200]!r}")
    return json.loads(data.decode() or "{}")


def seed(conn: HTTPConnection) -> int:
    projects = api_json(conn, "GET", "/api/projects")["projects"]
    project_id = projects[0]["id"]
    columns = api_json(conn, "GET", f"/api/columns?project_id={project_id}")["columns"]
    col_ids = [c["id"] for c in columns]
    tags = []
    for name, color in (("backend", "#0B6E4F"), ("urgent", "#BE123C"), ("design", "#1D4ED8")):
        tag = api_json(
            conn,
            "POST",
            "/api/tags",
            {"project_id": project_id, "name": name, "color_hex": color},
        )["tag"]
        tags.append(tag["id"])

    agent = api_json(
        conn,
        "POST",
        "/api/agents",
        {"name": "Bench Agent", "role": "member"},
    )["agent"]
    agent_id = agent["id"]

    card_ids = []
    for i in range(100):
        col = col_ids[i % len(col_ids)]
        card = api_json(
            conn,
            "POST",
            "/api/cards",
            {
                "project_id": project_id,
                "title": f"Enriched card {i+1}",
                "description": f"Benchmark card {i+1} with detail",
                "column_id": col,
                "assignee_type": "agent" if i % 2 == 0 else "user",
                "assignee_id": agent_id if i % 2 == 0 else "00000000-0000-4000-8000-000000000001",
                "tag_ids": [tags[i % len(tags)], tags[(i + 1) % len(tags)]],
                "is_blocked": i % 11 == 0,
                "work_type": "bug" if i % 5 == 0 else "feature",
            },
        )["card"]
        cid = card["id"]
        card_ids.append(cid)
        api_json(conn, "POST", f"/api/cards/{cid}/subtasks", {"title": f"Subtask A for {i+1}"})
        api_json(conn, "POST", f"/api/cards/{cid}/subtasks", {"title": f"Subtask B for {i+1}"})
        api_json(
            conn,
            "POST",
            f"/api/cards/{cid}/comments",
            {"body": f"Comment on card {i+1}"},
        )
        # Move through columns to create transitions
        for next_col in col_ids:
            if next_col == col:
                continue
            api_json(
                conn,
                "PATCH",
                f"/api/cards/{cid}",
                {"column_id": next_col, "via": "drag"},
            )
            col = next_col
            break

    # Dependencies between consecutive cards
    for i in range(0, 99, 2):
        api_json(
            conn,
            "POST",
            f"/api/cards/{card_ids[i]}/dependencies",
            {
                "source_card_id": card_ids[i],
                "target_card_id": card_ids[i + 1],
                "relation_type": "blocks",
            },
        )
    return project_id


def bench(conn: HTTPConnection, path: str, n: int = 1000) -> list[float]:
    # Warmup
    for _ in range(20):
        conn.request("GET", path, headers={"Connection": "keep-alive"})
        resp = conn.getresponse()
        resp.read()
        if resp.status != 200:
            raise RuntimeError(f"warmup failed {resp.status}")
    samples = []
    for _ in range(n):
        t0 = time.perf_counter()
        conn.request("GET", path, headers={"Connection": "keep-alive"})
        resp = conn.getresponse()
        resp.read()
        dt = (time.perf_counter() - t0) * 1000.0
        if resp.status != 200:
            raise RuntimeError(f"bench request failed {resp.status}")
        samples.append(dt)
    return samples


def summarize(name: str, samples: list[float]) -> dict:
    ordered = sorted(samples)
    row = {
        "endpoint": name,
        "n": len(samples),
        "p50_ms": round(percentile(ordered, 50), 3),
        "p95_ms": round(percentile(ordered, 95), 3),
        "p99_ms": round(percentile(ordered, 99), 3),
        "max_ms": round(max(samples), 3),
        "mean_ms": round(statistics.fmean(samples), 3),
    }
    return row


def main() -> int:
    if not BIN.is_file():
        print(f"missing binary: {BIN}", file=sys.stderr)
        return 1
    if not (WEB_DIST / "index.html").is_file():
        print(f"missing web dist: {WEB_DIST}", file=sys.stderr)
        return 1

    host = "127.0.0.1"
    port = int(os.environ.get("EXISTAN_BENCH_PORT", "18765"))
    db_path = Path(tempfile.mkdtemp(prefix="existan-bench-")) / "bench.db"

    env = os.environ.copy()
    env.update(
        {
            "EXISTAN_DB_PATH": str(db_path),
            "EXISTAN_WEB_DIST": str(WEB_DIST),
            "EXISTAN_HOST": host,
            "EXISTAN_PORT": str(port),
            "RUST_LOG": "warn",
        }
    )
    proc = subprocess.Popen(
        [str(BIN)],
        cwd=str(ROOT / "server-rs"),
        env=env,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.PIPE,
    )
    try:
        wait_health(host, port)
        conn = HTTPConnection(host, port, timeout=30)
        print("Seeding 100 enriched cards...", flush=True)
        project_id = seed(conn)
        print(f"Seeded project_id={project_id}", flush=True)

        cards_path = f"/api/cards?project_id={project_id}"
        metrics_path = f"/api/projects/{project_id}/metrics?days=30"

        print("Benchmarking list cards (1000)...", flush=True)
        card_samples = bench(conn, cards_path, 1000)
        print("Benchmarking metrics (1000)...", flush=True)
        metrics_samples = bench(conn, metrics_path, 1000)
        conn.close()

        rows = [
            summarize(cards_path, card_samples),
            summarize(metrics_path, metrics_samples),
        ]
        out = {
            "binary": str(BIN),
            "binary_bytes": BIN.stat().st_size,
            "db": str(db_path),
            "cards_seeded": 100,
            "results": rows,
        }
        out_path = Path(os.environ.get("EXISTAN_BENCH_OUT", "/opt/cursor/artifacts/rust-step3-bench.json"))
        out_path.parent.mkdir(parents=True, exist_ok=True)
        out_path.write_text(json.dumps(out, indent=2) + "\n")
        print(json.dumps(out, indent=2))
        print("\n| Endpoint | p50 (ms) | p95 (ms) | p99 (ms) | max (ms) |")
        print("| --- | ---: | ---: | ---: | ---: |")
        for r in rows:
            print(
                f"| `{r['endpoint']}` | {r['p50_ms']} | {r['p95_ms']} | {r['p99_ms']} | {r['max_ms']} |"
            )
        return 0
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()


if __name__ == "__main__":
    raise SystemExit(main())
