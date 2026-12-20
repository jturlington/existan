#!/usr/bin/env python3
"""Seed a realistic Existan demo SQLite board (humans + agents coexistence)."""

from __future__ import annotations

import json
import os
import sys
import urllib.error
import urllib.request
from typing import Any

BASE = os.environ.get("EXISTAN_API", "http://127.0.0.1:8765").rstrip("/")


def req(method: str, path: str, body: dict | None = None, token: str | None = None) -> Any:
    data = None if body is None else json.dumps(body).encode()
    headers = {"Accept": "application/json"}
    if body is not None:
        headers["Content-Type"] = "application/json"
    if token:
        headers["Authorization"] = f"Bearer {token}"
    request = urllib.request.Request(f"{BASE}{path}", data=data, headers=headers, method=method)
    try:
        with urllib.request.urlopen(request, timeout=30) as resp:
            raw = resp.read()
            if not raw:
                return None
            return json.loads(raw.decode())
    except urllib.error.HTTPError as exc:
        detail = exc.read().decode(errors="replace")
        raise SystemExit(f"{method} {path} -> {exc.code}: {detail}") from exc


def main() -> int:
    health = req("GET", "/api/health")
    assert health and health.get("ok"), health
    print("health ok:", health)

    projects = req("GET", "/api/projects")["projects"]
    # Rename default project if present; create a second product board.
    primary = projects[0]
    primary_id = primary["id"]
    req(
        "PATCH",
        f"/api/projects/{primary_id}",
        {
            "name": "Existan Core",
            "description": "Ship coexistence features for humans and agents.",
            "key_prefix": "EX",
        },
    )

    # Second project
    existing_names = {p["name"] for p in projects}
    if "Agent Ops" not in existing_names:
        created = req(
            "POST",
            "/api/projects",
            {"name": "Agent Ops", "key_prefix": "AO", "description": "Runbooks and MCP polish."},
        )
        ops_id = created["project"]["id"]
    else:
        ops_id = next(p["id"] for p in projects if p["name"] == "Agent Ops")

    # Custom fields (install-level)
    fields = req("GET", "/api/custom-fields")["fields"]
    keys = {f["key"] for f in fields}
    if "priority" not in keys:
        req(
            "POST",
            "/api/custom-fields",
            {
                "entity_type": "card",
                "label": "Priority",
                "key": "priority",
                "field_type": "select",
                "options": ["P0", "P1", "P2"],
                "show_on_card": True,
            },
        )
    if "area" not in keys:
        req(
            "POST",
            "/api/custom-fields",
            {
                "entity_type": "card",
                "label": "Area",
                "key": "area",
                "field_type": "select",
                "options": ["MCP", "Claims", "UI", "Auth", "Docs"],
                "show_on_card": True,
            },
        )
    if "owner_team" not in keys:
        req(
            "POST",
            "/api/custom-fields",
            {
                "entity_type": "project",
                "label": "Owner team",
                "key": "owner_team",
                "field_type": "text",
                "show_on_card": False,
            },
        )

    req(
        "PATCH",
        f"/api/projects/{primary_id}",
        {"metadata": {"owner_team": "Platform"}},
    )

    # Tags
    tags = req("GET", f"/api/tags?project_id={primary_id}")["tags"]
    tag_by_name = {t["name"]: t["id"] for t in tags}

    def ensure_tag(name: str, color: str) -> str:
        if name in tag_by_name:
            return tag_by_name[name]
        body = req(
            "POST",
            "/api/tags",
            {"project_id": primary_id, "name": name, "color_hex": color},
        )
        tid = body["tag"]["id"]
        tag_by_name[name] = tid
        return tid

    tag_agent = ensure_tag("agent", "#3b82f6")
    tag_human = ensure_tag("human", "#10b981")
    tag_docs = ensure_tag("docs", "#a855f7")
    tag_mcp = ensure_tag("mcp", "#f59e0b")

    cols = req("GET", f"/api/columns?project_id={primary_id}")["columns"]
    # Prefer stage-aware columns
    by_stage: dict[str, list] = {}
    for c in cols:
        by_stage.setdefault(c.get("stage_type") or "active", []).append(c)
    todo = next((c for c in cols if c.get("slug") == "todo" or "to do" in c["name"].lower()), cols[0])
    active = next(
        (c for c in cols if c.get("stage_type") == "active" and c["id"] != todo["id"]),
        cols[min(1, len(cols) - 1)],
    )
    done = next((c for c in cols if c.get("stage_type") == "done"), cols[-1])

    # Clear existing demo cards if re-seeding a fresh DB — only seed when few cards.
    existing_cards = req("GET", f"/api/cards?project_id={primary_id}")["cards"]
    if len(existing_cards) >= 8:
        print(f"project {primary_id} already has {len(existing_cards)} cards; skipping card seed")
    else:
        demo_cards = [
            {
                "title": "Polish MCP onboarding prompt",
                "description": "Tighten claim etiquette copy and include Streamable HTTP example config.",
                "column_id": active["id"],
                "work_type": "feature",
                "class_of_service": "standard",
                "estimate": 3,
                "acceptance_criteria": "Agents modal copies a valid MCP JSON snippet.",
                "tag_ids": [tag_mcp, tag_agent],
                "metadata": {"priority": "P0", "area": "MCP"},
                "claim": True,
                "comment": "Claimed — drafting the onboarding prompt next.",
            },
            {
                "title": "Atomic claim pill contrast check",
                "description": "Verify dark/light claim pills meet WCAG 2.1 AA.",
                "column_id": todo["id"],
                "work_type": "chore",
                "estimate": 1,
                "tag_ids": [tag_human, tag_docs],
                "metadata": {"priority": "P1", "area": "UI"},
            },
            {
                "title": "Datadog-style search typeahead",
                "description": "Support field:value chips for assignee, tag, and metadata.",
                "column_id": active["id"],
                "work_type": "feature",
                "estimate": 5,
                "tag_ids": [tag_human],
                "metadata": {"priority": "P1", "area": "UI"},
            },
            {
                "title": "Lease renewal heartbeat docs",
                "description": "Document renew-via-claim and done-column release behavior.",
                "column_id": todo["id"],
                "work_type": "chore",
                "tag_ids": [tag_docs, tag_agent],
                "metadata": {"priority": "P2", "area": "Docs"},
            },
            {
                "title": "HMAC webhook delivery log",
                "description": "Surface recent X-Existan-Signature deliveries in Agents.",
                "column_id": todo["id"],
                "work_type": "feature",
                "estimate": 2,
                "tag_ids": [tag_agent],
                "metadata": {"priority": "P2", "area": "Auth"},
            },
            {
                "title": "Seed flow metrics history",
                "description": "Move a few cards through done so CFD has signal.",
                "column_id": done["id"],
                "work_type": "chore",
                "tag_ids": [tag_human],
                "metadata": {"priority": "P2", "area": "UI"},
            },
            {
                "title": "Custom metadata on card face",
                "description": "Show Priority + Area chips when show_on_card is enabled.",
                "column_id": done["id"],
                "work_type": "feature",
                "tag_ids": [tag_human],
                "metadata": {"priority": "P1", "area": "UI"},
            },
            {
                "title": "claim-next skips blocked cards",
                "description": "Ensure BEGIN IMMEDIATE select ignores blocked work.",
                "column_id": active["id"],
                "work_type": "bug",
                "is_blocked": True,
                "blocker_reason": "Waiting on fixture for concurrent claim race.",
                "tag_ids": [tag_agent],
                "metadata": {"priority": "P0", "area": "Claims"},
            },
        ]

        agent = req("POST", "/api/agents", {"name": "Scout", "role": "member"})
        token = agent["token"]
        print("agent token prefix:", token[:16] + "...")
        with open("/tmp/existan_demo_agent_token.txt", "w", encoding="utf-8") as fh:
            fh.write(token)

        claim_card_id = None
        for spec in demo_cards:
            claim = spec.pop("claim", False)
            comment = spec.pop("comment", None)
            body = {"project_id": primary_id, **spec}
            # work_type "docs" may not be valid — map to chore if needed
            if body.get("work_type") == "docs":
                body["work_type"] = "chore"
            created = req("POST", "/api/cards", body)
            card = created["card"]
            cid = card["id"]
            if comment:
                req(
                    "POST",
                    f"/api/cards/{cid}/comments",
                    {"body": comment},
                    token=token,
                )
            if claim:
                claimed = req(
                    "POST",
                    f"/api/cards/{cid}/claim",
                    {"ttl_seconds": 3600},
                    token=token,
                )
                print("claimed:", claimed["card"]["display_key"], claimed["card"].get("claimed_by_label"))
                claim_card_id = cid
                # subtasks for the claimed card
                req(
                    "POST",
                    f"/api/cards/{cid}/subtasks",
                    {"title": "Draft MCP JSON example"},
                )
                req(
                    "POST",
                    f"/api/cards/{cid}/subtasks",
                    {"title": "Wire Copy Agent Prompt button"},
                )

        # Light seed on Agent Ops
        ops_cols = req("GET", f"/api/columns?project_id={ops_id}")["columns"]
        ops_todo = ops_cols[0]
        ops_cards = req("GET", f"/api/cards?project_id={ops_id}")["cards"]
        if len(ops_cards) < 3:
            for title in (
                "Rotate agent bearer tokens quarterly",
                "Document Docker EXISTAN_* env table",
                "Add walkthrough screenshots to README",
            ):
                req(
                    "POST",
                    "/api/cards",
                    {
                        "project_id": ops_id,
                        "column_id": ops_todo["id"],
                        "title": title,
                        "work_type": "chore",
                        "metadata": {"priority": "P2", "area": "Docs"},
                    },
                )

        print("claim_card_id:", claim_card_id)

    # Ensure an agent exists even on re-seed
    agents = req("GET", "/api/agents")["agents"]
    if not agents:
        agent = req("POST", "/api/agents", {"name": "Scout", "role": "member"})
        with open("/tmp/existan_demo_agent_token.txt", "w", encoding="utf-8") as fh:
            fh.write(agent["token"])
        print("created agent Scout")
    else:
        print("agents:", [a["name"] for a in agents])

    print("seed complete")
    return 0


if __name__ == "__main__":
    sys.exit(main())
