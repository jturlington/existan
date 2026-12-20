#!/usr/bin/env python3
"""Verify design-token contrast ratios meet WCAG 2.1 Level AA for both themes."""
from __future__ import annotations

import re
import sys
from pathlib import Path

CSS_PATH = Path(__file__).resolve().parent / "web" / "src" / "index.css"

# (name, fg_token, bg_token, minimum_ratio)
CHECKS = [
    ("ink on fog", "--color-ink", "--color-fog", 4.5),
    ("ink on mist", "--color-ink", "--color-mist", 4.5),
    ("ink on card", "--color-ink", "--color-card", 4.5),
    ("ink on sidebar", "--color-ink", "--color-sidebar", 4.5),
    ("ink-soft on fog", "--color-ink-soft", "--color-fog", 4.5),
    ("ink-soft on mist", "--color-ink-soft", "--color-mist", 4.5),
    ("ink-soft on panel", "--color-ink-soft", "--color-panel", 4.5),
    ("ink-soft on card", "--color-ink-soft", "--color-card", 4.5),
    ("ink-soft on drop", "--color-ink-soft", "--color-drop", 4.5),
    ("danger on danger-bg", "--color-danger", "--color-danger-bg", 4.5),
    ("danger on card", "--color-danger", "--color-card", 4.5),
    ("focus on card (badge)", "--color-focus", "--color-card", 4.5),
    ("focus on fog (badge)", "--color-focus", "--color-fog", 4.5),
    ("white on accent", "#ffffff", "--color-accent", 4.5),
    ("white on accent-hover", "#ffffff", "--color-accent-hover", 4.5),
    ("border on card (UI)", "--color-border", "--color-card", 3.0),
    ("border on fog (UI)", "--color-border", "--color-fog", 3.0),
    ("border on panel (UI)", "--color-border", "--color-panel", 3.0),
    ("border on sidebar (UI)", "--color-border", "--color-sidebar", 3.0),
    ("focus on card (UI)", "--color-focus", "--color-card", 3.0),
    ("focus on fog (UI)", "--color-focus", "--color-fog", 3.0),
    ("focus on panel (UI)", "--color-focus", "--color-panel", 3.0),
    ("col-todo on panel (UI)", "--color-col-todo", "--color-panel", 3.0),
    ("col-progress on panel (UI)", "--color-col-progress", "--color-panel", 3.0),
    ("col-done on panel (UI)", "--color-col-done", "--color-panel", 3.0),
    ("col-custom on panel (UI)", "--color-col-custom", "--color-panel", 3.0),
    ("warning on warning-bg", "--color-warning", "--color-warning-bg", 4.5),
    ("warning on card", "--color-warning", "--color-card", 4.5),
    ("ink-soft on mist (pill)", "--color-ink-soft", "--color-mist", 4.5),
]

# Light theme also uses ink as a high-contrast filled control in places.
LIGHT_EXTRA_CHECKS = [
    ("white on ink", "#ffffff", "--color-ink", 4.5),
    ("white on ink-hover", "#ffffff", "--color-ink-hover", 4.5),
]

REQUIRED = {
    "--color-ink",
    "--color-ink-hover",
    "--color-ink-soft",
    "--color-fog",
    "--color-mist",
    "--color-panel",
    "--color-card",
    "--color-sidebar",
    "--color-accent",
    "--color-accent-hover",
    "--color-drop",
    "--color-danger",
    "--color-danger-bg",
    "--color-border",
    "--color-focus",
    "--color-col-todo",
    "--color-col-progress",
    "--color-col-done",
    "--color-col-custom",
    "--color-warning",
    "--color-warning-bg",
}

THEME_SELECTORS = {
    "dark": (':root,\n[data-theme="dark"]', '[data-theme="dark"]'),
    "light": ('[data-theme="light"]',),
}


def extract_rule_body(css: str, selector: str) -> str | None:
    """Return the declaration block body for the first matching selector."""
    # Allow flexible whitespace in the selector we search for.
    parts = [re.escape(p) for p in selector.split()]
    pattern = r"\s+".join(parts) + r"\s*\{"
    match = re.search(pattern, css)
    if not match:
        return None
    start = match.end()
    depth = 1
    i = start
    while i < len(css) and depth:
        ch = css[i]
        if ch == "{":
            depth += 1
        elif ch == "}":
            depth -= 1
        i += 1
    return css[start : i - 1]


def parse_tokens(block: str) -> dict[str, str]:
    tokens = {}
    for match in re.finditer(r"(--color-[\w-]+)\s*:\s*(#[0-9a-fA-F]{6})\s*;", block):
        tokens[match.group(1)] = match.group(2).lower()
    return tokens


def hex_to_rgb(value: str) -> tuple[float, float, float]:
    value = value.lstrip("#")
    return tuple(int(value[i : i + 2], 16) / 255.0 for i in (0, 2, 4))


def channel(c: float) -> float:
    return c / 12.92 if c <= 0.04045 else ((c + 0.055) / 1.055) ** 2.4


def relative_luminance(hex_color: str) -> float:
    r, g, b = hex_to_rgb(hex_color)
    return 0.2126 * channel(r) + 0.7152 * channel(g) + 0.0722 * channel(b)


def contrast_ratio(fg: str, bg: str) -> float:
    l1 = relative_luminance(fg)
    l2 = relative_luminance(bg)
    lighter, darker = max(l1, l2), min(l1, l2)
    return (lighter + 0.05) / (darker + 0.05)


def resolve(token_or_hex: str, tokens: dict[str, str]) -> str:
    if token_or_hex.startswith("#"):
        return token_or_hex.lower()
    if token_or_hex not in tokens:
        raise KeyError(f"Missing token {token_or_hex}")
    return tokens[token_or_hex]


def load_theme_tokens(css: str, theme: str) -> dict[str, str]:
    for selector in THEME_SELECTORS[theme]:
        body = extract_rule_body(css, selector)
        if body is not None:
            return parse_tokens(body)
    raise KeyError(f"Could not find theme block for {theme}")


def run_checks(
    theme: str, tokens: dict[str, str], checks: list[tuple[str, str, str, float]]
) -> int:
    missing = sorted(REQUIRED - set(tokens))
    if missing:
        print(f"FAIL [{theme}] missing tokens:", ", ".join(missing))
        return len(missing)

    failed = 0
    print(f"\n=== {theme} theme ===")
    for name, fg_key, bg_key, minimum in checks:
        fg = resolve(fg_key, tokens)
        bg = resolve(bg_key, tokens)
        ratio = contrast_ratio(fg, bg)
        ok = ratio + 1e-9 >= minimum
        status = "PASS" if ok else "FAIL"
        print(
            f"{status} {ratio:5.2f}:1 (need {minimum:3.1f})  {name}  ({fg} on {bg})"
        )
        if not ok:
            failed += 1
    return failed


# Tag presets mirrored from web/src/types.ts TAG_COLOR_PRESETS.
TAG_PRESETS = [
    "#0B6E4F",
    "#1D4ED8",
    "#9A3412",
    "#0F766E",
    "#BE123C",
    "#334155",
    "#A16207",
    "#1E3A5F",
]


def tag_foreground(bg: str) -> str:
    white = contrast_ratio("#ffffff", bg)
    ink = contrast_ratio("#0b1220", bg)
    return "#ffffff" if white >= ink else "#0b1220"


def check_tag_presets() -> int:
    failed = 0
    print("\n=== tag preset AA contrast ===")
    for bg in TAG_PRESETS:
        fg = tag_foreground(bg)
        ratio = contrast_ratio(fg, bg)
        ok = ratio + 1e-9 >= 4.5
        status = "PASS" if ok else "FAIL"
        print(f"{status} {ratio:5.2f}:1  {fg} on {bg}")
        if not ok:
            failed += 1
    return failed


def main() -> int:
    css = CSS_PATH.read_text(encoding="utf-8")
    failed = 0
    total = 0

    dark_tokens = load_theme_tokens(css, "dark")
    failed += run_checks("dark", dark_tokens, CHECKS)
    total += len(CHECKS)

    light_tokens = load_theme_tokens(css, "light")
    light_checks = CHECKS + LIGHT_EXTRA_CHECKS
    failed += run_checks("light", light_tokens, light_checks)
    total += len(light_checks)

    tag_failed = check_tag_presets()
    failed += tag_failed
    total += len(TAG_PRESETS)

    if failed:
        print(f"\n{failed} contrast check(s) failed across themes.")
        return 1
    print(f"\nAll {total} contrast checks passed (WCAG 2.1 AA, dark + light).")
    return 0


if __name__ == "__main__":
    sys.exit(main())
