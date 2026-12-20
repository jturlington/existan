#!/usr/bin/env python3
"""Smoke-check App.tsx for WCAG-oriented landmarks and dialog semantics."""
from __future__ import annotations

import sys
from pathlib import Path

APP = Path(__file__).resolve().parent / "web" / "src" / "App.tsx"
CSS = Path(__file__).resolve().parent / "web" / "src" / "index.css"


def main() -> int:
    app = APP.read_text(encoding="utf-8")
    css = CSS.read_text(encoding="utf-8")
    checks = [
        ("skip link", 'href="#board"' in app and "skip-link" in app),
        ("header landmark", "<header" in app),
        ("projects nav", 'aria-label="Projects"' in app and "<aside" in app),
        ("nav landmark", 'aria-label="Board actions"' in app and "<nav" in app),
        ("account nav", 'aria-label="Account"' in app),
        (
            "quiet role label",
            "Signed in as" in app
            and "border border-[color:var(--color-border)] bg-white px-1.5"
            not in app,
        ),
        ("main landmark", 'id="board"' in app and "<main" in app),
        ("h1 present", "<h1" in app),
        ("column h2", "<h2" in app and "-heading" in app),
        (
            "projects dialog",
            "<dialog" in app and 'aria-labelledby="projects-modal-title"' in app,
        ),
        (
            "agents dialog",
            "<dialog" in app and 'aria-labelledby="agents-modal-title"' in app,
        ),
        ("agent name label", 'for="new-agent-name"' in app and 'id="new-agent-name"' in app),
        ("agent role label", 'for="new-agent-role"' in app and 'id="new-agent-role"' in app),
        (
            "agent webhook label",
            'for="new-agent-webhook-url"' in app
            and 'id="new-agent-webhook-url"' in app,
        ),
        (
            "agent event filters",
            "Event filters" in app
            and 'id={`new-agent-event-${opt.id}`}' in app,
        ),
        (
            "agent project filters",
            "Project filters" in app
            and 'id={`new-agent-project-${project.id}`}' in app,
        ),
        (
            "recent deliveries",
            "Recent deliveries" in app and "fetchAgentDeliveries" in app,
        ),
        (
            "webhook secret label",
            'for="created-webhook-secret"' in app
            and 'id="created-webhook-secret"' in app,
        ),
        ("card dialog labelled", "aria-labelledby={dialogTitleId()}" in app),
        ("polite live region", 'aria-live="polite"' in app),
        ("assertive alert", 'role="alert"' in app and 'aria-live="assertive"' in app),
        ("auth email label", 'for="auth-email"' in app and 'id="auth-email"' in app),
        (
            "auth password label",
            'for="auth-password"' in app and 'id="auth-password"' in app,
        ),
        ("auth autocomplete", 'autocomplete="username"' in app and "current-password" in app),
        ("sign out control", "Sign out" in app),
        ("agents control", "Manage Agents" in app and "Agents" in app),
        ("account menu popup", 'aria-haspopup="menu"' in app and 'id="account-menu"' in app),
        ("sidebar toggle", "Toggle projects sidebar" in app),
        ("theme toggle", "Switch to light theme" in app and "Switch to dark theme" in app),
        ("column add control", "Add card to" in app),
        (
            "project key prefix label",
            'for="new-project-key-prefix"' in app
            and 'id="new-project-key-prefix"' in app,
        ),
        (
            "card column label",
            'for="modal-card-column"' in app and 'id="modal-card-column"' in app,
        ),
        (
            "card work type label",
            'for="modal-card-work-type"' in app
            and 'id="modal-card-work-type"' in app,
        ),
        (
            "card class of service label",
            'for="modal-card-class-of-service"' in app
            and 'id="modal-card-class-of-service"' in app,
        ),
        (
            "card estimate label",
            'for="modal-card-estimate"' in app and 'id="modal-card-estimate"' in app,
        ),
        (
            "card due date label",
            'for="modal-card-due-date"' in app and 'id="modal-card-due-date"' in app,
        ),
        (
            "card acceptance label",
            'for="modal-card-acceptance"' in app
            and 'id="modal-card-acceptance"' in app,
        ),
        (
            "card blocked control",
            'id="modal-card-blocked"' in app and "Blocked" in app,
        ),
        (
            "card assignee label",
            'for="modal-card-assignee"' in app
            and 'id="modal-card-assignee"' in app,
        ),
        (
            "card tags group",
            'id="modal-card-tags-label"' in app
            and 'aria-labelledby="modal-card-tags-label"' in app,
        ),
        (
            "new tag name label",
            'for="modal-new-tag-name"' in app and 'id="modal-new-tag-name"' in app,
        ),
        (
            "tag color radiogroup",
            'role="radiogroup"' in app and "TAG_COLOR_PRESETS" in app,
        ),
        (
            "assignee chip",
            "assignee-chip" in app and "assignee-chip" in css,
        ),
        (
            "tag pill",
            "tag-pill" in app and "tag-pill" in css,
        ),
        (
            "subtasks section",
            'id="modal-subtasks-heading"' in app
            and 'for="modal-new-subtask"' in app
            and 'id="modal-new-subtask"' in app,
        ),
        (
            "comments section",
            'id="modal-comments-heading"' in app
            and 'for="modal-new-comment"' in app
            and 'id="modal-new-comment"' in app,
        ),
        (
            "dependencies section",
            'id="modal-deps-heading"' in app
            and 'for="modal-dep-peer"' in app
            and 'id="modal-dep-peer"' in app,
        ),
        (
            "subtask progress badge",
            "subtask-progress-badge" in app and "subtask-progress-badge" in css,
        ),
        ("WIP badge", "wip-badge" in app and "wip-badge" in css),
        ("dynamic board columns", "fetchBoardColumns" in app and "orderedColumns()" in app),
        (
            "columns dialog",
            "<dialog" in app and 'aria-labelledby="columns-modal-title"' in app,
        ),
        ("columns control", ">Columns<" in app or "Columns\n" in app),
        (
            "board metrics switcher",
            'aria-label="Board view"' in app and "Metrics" in app,
        ),
        (
            "metrics heading",
            'id="metrics-heading"' in app and "Flow Metrics" in app,
        ),
        (
            "cfd chart",
            "CfdChart" in app or 'id="cfd-heading"' in app,
        ),
        (
            "column wip labels",
            'for={`column-wip-${draft.id}`}' in app
            and 'for="new-column-wip"' in app,
        ),
        ("focus-visible CSS", ":focus-visible" in css),
        ("AA border token", "--color-border:" in css),
        ("AA focus token", "--color-focus:" in css),
        ("dark theme tokens", '[data-theme="dark"]' in css),
        ("light theme tokens", '[data-theme="light"]' in css),
        (
            "card as button",
            "aria-label={`Edit card:" in app or "aria-label={`Edit card: " in app,
        ),
        ("no slate-400 muted text", "text-slate-400" not in app),
        (
            "no low-opacity ink-soft",
            "ink-soft)]/80" not in app and "ink-soft]/80" not in app,
        ),
    ]
    failed = 0
    for name, ok in checks:
        status = "PASS" if ok else "FAIL"
        print(f"{status}  {name}")
        if not ok:
            failed += 1

    # Ensure native dialog open path exists.
    if "showModal()" not in app:
        print("FAIL  dialog showModal()")
        failed += 1
    else:
        print("PASS  dialog showModal()")

    if failed:
        print(f"\n{failed} semantic check(s) failed.")
        return 1
    print(f"\nAll {len(checks) + 1} semantic checks passed.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
