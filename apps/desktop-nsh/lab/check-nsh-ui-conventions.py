#!/usr/bin/env python3
"""Rust Frost v2 static UI conventions gate for apps/desktop-nsh/src/.

Enforces six ADR 166 / Frost v2 invariants:
1. Zero Emoji / Unicode symbol glyphs in UI source strings (use SVG icons instead).
2. Zero blue focus rings (focus rings must stay neutral graphite / warm white).
3. Zero forbidden hardcoded borders on segmented controls, menu items, chips, or badges.
4. Zero bare hex color literals (`0xRRGGBB` / `#RRGGBB`) outside the three authorized
   single-source-of-truth palette/art files (`src/ui/theme.rs`, `src/ui/cat_avatar.rs`,
   `src/ui/icons.rs`).
5. Zero blue / Azure backgrounds on CTA / active keycap / active row fills
   (`keycap_bg`, `primary_button`, `row_active_bg`).
6. Zero internal engineering jargon (`ADR <N>`, `Frost v2`, `19°`, `nsh-updater`,
   `Item #<N>`) inside user-visible production string literals.

Python 3.9+ stdlib only.
"""

import argparse
import re
import sys
from pathlib import Path

# UI symbol / arrow / pictographic characters forbidden as ad-hoc text icons
# (mirrors scripts/check-ui-conventions.mjs).
FORBIDDEN_GLYPHS_RE = re.compile(
    r"[\u2190-\u2199\u25B2\u25B6\u25B8\u25BA\u25BC\u25BE\u25C0\u25C6\u25C7\u25CB\u25CF"
    r"\u2605\u2606\u2699\u26A0\u2630\u2713\u2714\u2715\u2716\u2717\u2718"
    r"\uE000-\uF8FF"
    r"\U0001F300-\U0001FAFF\U00002600-\U000027BF]"
)

HEX_LITERAL_RE = re.compile(
    r"0x([0-9a-fA-F]{6})(?:[0-9a-fA-F]{2})?\b|#([0-9a-fA-F]{6})(?:[0-9a-fA-F]{2})?\b"
)
BLUE_NAME_RE = re.compile(
    r"\b(?:blue|sky|cyan|indigo|azure|dodgerblue|royalblue|deepskyblue|steelblue)\b",
    re.I,
)
FOCUS_LINE_RE = re.compile(
    r"\bfocus(?:_ring|_color|_border|_outline)?\b|\boutline_color\b", re.I
)
CTA_OR_ACTIVE_LINE_RE = re.compile(
    r"\b(?:keycap_bg|row_active_bg|chrome_glass_row_active|segment_active_bg)\b", re.I
)
PRIMARY_BTN_FN_RE = re.compile(r"\bfn\s+\w*primary_button\w*\b", re.I)
SEGMENT_OR_BADGE_FN_RE = re.compile(
    r"\bfn\s+\w*(?:segment|badge|pill|chip|menu_item|roster_context_menu)\w*\b", re.I
)
BORDER_CALL_RE = re.compile(r"\.border(?:_[0-9]+|_color|_width)?\s*\(")
STRING_LITERAL_RE = re.compile(r'"((?:[^"\\]|\\.)*)"')
# Rule 6: Zero internal engineering terminology or raw RPC method names inside user-visible production strings.
FORBIDDEN_INTERNAL_TERMS_RE = re.compile(
    r"(?:\bADR[\s_-]*\d+\b|\bFrost\s+v2\b|19°|\bnsh-updater\b|\bItem\s*#\d+\b)",
    re.I,
)
# Raw internal RPC method / protocol names forbidden inside user-visible UI files (`src/ui/**/*.rs`).
FORBIDDEN_UI_RPC_NAMES_RE = re.compile(
    r"(?:\boauth\.prompt\b|\bclassic\.(?:llm|usage|skills|mcp)\.[A-Za-z0-9_.]+"
    r"|\bproject\.(?:bot|profile|matter|git|files|documents|terminal)\.[A-Za-z0-9_.]+"
    r"|\busage\.channelBudget\b|\bmodel_routing\.[A-Za-z0-9_.]+"
    r"|\bremoteAccess\.[A-Za-z0-9_.]+|\bcomputerUse\.[A-Za-z0-9_.]+"
    r"|\bvault\.(?:rules|summary|global_rules)\b|\bsandbox\.hooks\b)",
)

# Only these three single-source palette / artwork files may define raw hex color literals.
HEX_ALLOWLIST_SUFFIXES = (
    "src/ui/theme.rs",
    "src/ui/cat_avatar.rs",
    "src/ui/icons.rs",
)


def is_blue_rgb(hex6: str) -> bool:
    r = int(hex6[0:2], 16)
    g = int(hex6[2:4], 16)
    b = int(hex6[4:6], 16)
    hi = max(r, g, b)
    lo = min(r, g, b)
    spread = hi - lo
    if spread <= 7 or hi == r:
        return False
    if hi == g:
        hue = 120.0 + (b - r) * 60.0 / spread
    else:
        hue = 240.0 + (r - g) * 60.0 / spread
    return 165.0 <= hue <= 260.0


def strip_cfg_test_tail(source: str) -> str:
    """Exclude inline #[cfg(test)] mod tests { ... } blocks from UI production checks."""
    marker = re.search(r"(?m)^\s*#\[cfg\(test\)\]\s*$", source)
    return source[: marker.start()] if marker else source


def is_hex_allowed_path(rel_path: str) -> bool:
    norm = rel_path.replace("\\", "/")
    return any(norm.endswith(suffix) for suffix in HEX_ALLOWLIST_SUFFIXES)


def is_ui_source_path(rel_path: str) -> bool:
    norm = rel_path.replace("\\", "/")
    return norm.startswith("src/ui/") or "/src/ui/" in norm


def check_rust_source(rel_path: str, source: str) -> list:
    errors = []
    prod = strip_cfg_test_tail(source)
    lines = prod.splitlines()
    allow_hex = is_hex_allowed_path(rel_path)
    is_ui_file = is_ui_source_path(rel_path)

    in_borderless_fn = False
    seen_borderless_open = False
    borderless_depth = 0

    in_primary_btn_fn = False
    seen_primary_open = False
    primary_depth = 0

    for lineno, raw_line in enumerate(lines, start=1):
        code_part = raw_line.split("//", 1)[0]
        if "nsh-ui-allow:" in raw_line:
            continue

        # 1. Zero Emoji / Unicode symbol icons in UI string literals.
        # 6. Zero internal engineering terms in user-visible string literals.
        for match in STRING_LITERAL_RE.finditer(code_part):
            literal = match.group(1)
            bad = FORBIDDEN_GLYPHS_RE.search(literal)
            if bad:
                errors.append(
                    f"{rel_path}:{lineno}: forbidden Emoji/Unicode symbol glyph U+{ord(bad.group(0)):04X} in UI string; use SVG icon"
                )
            bad_term = FORBIDDEN_INTERNAL_TERMS_RE.search(literal)
            if bad_term:
                errors.append(
                    f"{rel_path}:{lineno}: forbidden internal engineering term {bad_term.group(0)!r} in user-visible string; use clean product copy"
                )
            if is_ui_file:
                bad_rpc = FORBIDDEN_UI_RPC_NAMES_RE.search(literal)
                if bad_rpc:
                    errors.append(
                        f"{rel_path}:{lineno}: forbidden raw internal RPC method name {bad_rpc.group(0)!r} in UI string; use human-readable product copy"
                    )

        # 2. Zero blue focus rings.
        if FOCUS_LINE_RE.search(code_part):
            if BLUE_NAME_RE.search(code_part):
                errors.append(
                    f"{rel_path}:{lineno}: blue focus ring color name forbidden; use neutral Frost v2 focus token"
                )
            for hm in HEX_LITERAL_RE.finditer(code_part):
                hex6 = hm.group(1) or hm.group(2)
                if hex6 and is_blue_rgb(hex6):
                    errors.append(
                        f"{rel_path}:{lineno}: blue focus ring literal #{hex6.upper()} forbidden; use neutral Frost v2 focus token"
                    )

        # 3. Zero hardcoded borders inside segmented controls / badges / pills / menu items.
        if not in_borderless_fn and SEGMENT_OR_BADGE_FN_RE.search(code_part):
            in_borderless_fn = True
            seen_borderless_open = False
            borderless_depth = 0
        if in_borderless_fn:
            if BORDER_CALL_RE.search(code_part):
                errors.append(
                    f"{rel_path}:{lineno}: forbidden border stroke inside segmented control / badge / chip / menu surface"
                )
            opens = code_part.count("{")
            closes = code_part.count("}")
            if opens > 0:
                seen_borderless_open = True
            borderless_depth += opens - closes
            if seen_borderless_open and borderless_depth <= 0:
                in_borderless_fn = False
                seen_borderless_open = False

        # 4. Zero bare hex color literals outside theme.rs / cat_avatar.rs / icons.rs.
        if not allow_hex:
            for hm in HEX_LITERAL_RE.finditer(code_part):
                hex6 = hm.group(1) or hm.group(2)
                if hex6:
                    errors.append(
                        f"{rel_path}:{lineno}: bare hex color literal #{hex6.upper()} forbidden outside theme.rs/cat_avatar.rs/icons.rs; use FrostPalette token"
                    )

        # 5. Zero blue / Azure on CTA / keycap / active row fills.
        if CTA_OR_ACTIVE_LINE_RE.search(code_part):
            if BLUE_NAME_RE.search(code_part):
                errors.append(
                    f"{rel_path}:{lineno}: Azure/blue CTA or active-row token name forbidden; use neutral Frost v2 keycap/row fill"
                )
            for hm in HEX_LITERAL_RE.finditer(code_part):
                hex6 = hm.group(1) or hm.group(2)
                if hex6 and is_blue_rgb(hex6):
                    errors.append(
                        f"{rel_path}:{lineno}: Azure/blue CTA or active-row literal #{hex6.upper()} forbidden"
                    )

        if not in_primary_btn_fn and PRIMARY_BTN_FN_RE.search(code_part):
            in_primary_btn_fn = True
            seen_primary_open = False
            primary_depth = 0
        if in_primary_btn_fn:
            if BLUE_NAME_RE.search(code_part) or "state_info" in code_part:
                errors.append(
                    f"{rel_path}:{lineno}: Azure/blue color forbidden inside primary_button; use keycap_bg/keycap_fg"
                )
            for hm in HEX_LITERAL_RE.finditer(code_part):
                hex6 = hm.group(1) or hm.group(2)
                if hex6 and is_blue_rgb(hex6):
                    errors.append(
                        f"{rel_path}:{lineno}: Azure/blue literal #{hex6.upper()} forbidden inside primary_button"
                    )
            opens = code_part.count("{")
            closes = code_part.count("}")
            if opens > 0:
                seen_primary_open = True
            primary_depth += opens - closes
            if seen_primary_open and primary_depth <= 0:
                in_primary_btn_fn = False
                seen_primary_open = False

    return errors


def run_self_tests() -> None:
    assert check_rust_source("src/ui/shell.rs", 'let x = text("Peer Agent");') == []
    assert len(check_rust_source("src/ui/shell.rs", 'let x = text("Cat \U0001F431");')) == 1
    assert len(check_rust_source("src/ui/shell.rs", 'let x = text("Next \u2192");')) == 1
    assert len(check_rust_source("src/ui/theme.rs", "let focus_ring = rgb(0x2563EB);")) == 1
    assert check_rust_source("src/ui/theme.rs", "let focus_ring = rgba(0x1A1B1E8F);") == []
    seg_bad = "fn theme_segmented_control() -> View {\n    view().border_1()\n}\n"
    assert len(check_rust_source("src/ui/controls.rs", seg_bad)) == 1
    seg_ok = "fn theme_segmented_control() -> View {\n    view().bg(fill)\n}\n"
    assert check_rust_source("src/ui/controls.rs", seg_ok) == []
    # Rule 4: bare hex forbidden outside allowlisted files.
    assert len(check_rust_source("src/ui/roster.rs", "let bad = rgb(0x1A1B1E);")) == 1
    assert check_rust_source("src/ui/theme.rs", "let ok = rgb(0x1A1B1E);") == []
    assert check_rust_source("src/ui/cat_avatar.rs", 'const INK: &str = "#241F1E";') == []
    assert check_rust_source("src/ui/icons.rs", "let hex = 0x18191B;") == []
    # Rule 5: Azure/blue forbidden on keycap_bg / row_active_bg / primary_button.
    assert len(check_rust_source("src/ui/theme.rs", "keycap_bg: c(0x2563EB),")) == 1
    assert len(check_rust_source("src/ui/theme.rs", "row_active_bg: c(0x1D4ED8),")) == 1
    cta_bad = "fn primary_button() -> View {\n    view().bg(p.state_info)\n}\n"
    assert len(check_rust_source("src/ui/controls.rs", cta_bad)) == 1
    assert check_rust_source("src/ui/theme.rs", "keycap_bg: c(0x1A1B1E),") == []
    # Rule 6: Zero internal engineering jargon in user-visible strings (comments & #[cfg(test)] allowed).
    for jargon in (
        'let x = text("Qoder 市场（ADR 136）");',
        'let x = text("ADR 142 Channel Budget");',
        'let x = text("Frost v2 Paper / Obsidian");',
        'let x = text("Head tilt 19°");',
        'let x = text("Powered by nsh-updater");',
        'let x = text("Item #593 release");',
        'let x = text("OAuth 订阅授权（oauth.prompt 统一回路）");',
        'let x = text("由 usage.channelBudget RPC 驱动");',
        'let x = text("调用 classic.llm.providers.list");',
        'let x = text("等待 project.bot.send 响应");',
    ):
        assert len(check_rust_source("src/ui/settings/personal.rs", jargon)) == 1, jargon
    # RPC method names remain allowed inside src/rpc/ and src/state*.rs (non-UI layer).
    assert (
        check_rust_source(
            "src/rpc/settings.rs",
            'let method = "classic.llm.providers.list"; let oauth = "oauth.prompt";',
        )
        == []
    )
    assert (
        check_rust_source(
            "src/ui/settings/personal.rs",
            '// ADR 166 / Frost v2 / nsh-updater / Item #593 comment allowed\n'
            'let ok = text("Qoder 技能市场 · 渠道预算与隔离账单校准");\n'
            '#[cfg(test)]\n'
            'mod tests {\n'
            '    const OK_TEST: &str = "ADR 166 Frost v2 19° nsh-updater Item #593";\n'
            '}\n',
        )
        == []
    )


def check_directory(src_dir: Path) -> list:
    if not src_dir.is_dir():
        return [f"Source directory not found: {src_dir}"]
    errors = []
    for path in sorted(src_dir.rglob("*.rs")):
        rel = path.relative_to(src_dir.parent.parent.parent).as_posix()
        errors.extend(check_rust_source(rel, path.read_text(encoding="utf-8")))
    return errors


def main() -> int:
    for stream in (sys.stdout, sys.stderr):
        if hasattr(stream, "reconfigure"):
            stream.reconfigure(encoding="utf-8")

    parser = argparse.ArgumentParser(description="Check Rust Frost v2 UI conventions")
    parser.add_argument(
        "src_dir",
        nargs="?",
        default=None,
        help="Path to apps/desktop-nsh/src",
    )
    args = parser.parse_args()

    run_self_tests()
    nsh_dir = Path(__file__).resolve().parents[1]
    src_dir = Path(args.src_dir) if args.src_dir else nsh_dir / "src"

    errors = check_directory(src_dir)
    if errors:
        print("NSH UI convention check FAILED:", file=sys.stderr)
        for err in errors:
            print(f"  - {err}", file=sys.stderr)
        return 1

    rs_count = len(list(src_dir.rglob("*.rs")))
    print(f"NSH Frost v2 UI conventions passed ({rs_count} Rust files scanned, 0 violations).")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
