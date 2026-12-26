#!/usr/bin/env python3
"""Peer Native OS Design System static UI conventions & zero-dead-control gate for apps/desktop-nsh/src/.

Enforces fourteen ADR 166 / ADR 174 / Peer Native OS Design System invariants:
1. Zero Emoji / Unicode symbol glyphs in UI source strings (use SVG icons instead).
2. Zero blue focus rings (focus rings must stay neutral graphite / warm white).
3. Zero forbidden hardcoded borders on segmented controls, menu items, chips, or badges.
4. Zero bare hex color literals (`0xRRGGBB` / `#RRGGBB`) outside the three authorized
   single-source-of-truth palette/art files (`src/ui/theme.rs`, `src/ui/cat_avatar.rs`,
   `src/ui/icons.rs`).
5. Zero blue / Azure backgrounds on CTA / active keycap / active row fills
   (`keycap_bg`, `primary_button`, `row_active_bg`).
6. Zero internal engineering jargon (`ADR <N>`, `Frost v2`, `19°`, `nsh-updater`,
   `Item #<N>`) inside user-visible production string literals (retains single-word
   ambient background option `"Frost"` / `"霜白"`).
7. Ratchet: business UI (`src/ui/` outside `src/ui/controls/`) must not add bare
   `.on_press` calls bypassing `ui/controls/*` (or explicit `nsh-ui-allow: dead-control=<reason>`).
8. Ratchet: raw button closures must not add unwrapped mutating `AppCommand::*` dispatches.
9. Zero positive success literals ("已复制", "已保存", "Copied", "Saved") written to `command_error`.
10. Every visible interactive primitive defined in `src/ui/controls/` must declare
    `hover`, `active`, `focus_visible`, `disabled_style`, and `label`.
11. Hard gate: business UI (excluding `theme.rs`/`surface_effects.rs`) must never stack
    4-side `.border_1(` on `glass_effect` / `island(` / `floating(` / `floating_tinted(` / `popover(`
    chains (unless `nsh-ui-allow: glass-border=<reason>`).
12. Ratchet: business UI bare `.border_1(` (outside the 6 documented native-semantics
    exemptions: QR white card, avatar anti-melt rim, unchecked Checkbox, keyboard keycaps)
    and `.shadow(card_shadow(` calls outside `theme.rs` may only go down (target = 0).
13. Hard gate + ratchet: forbid opaque `.bg(` overrides immediately chained onto `popover_card(`,
    forbid nested `raised_section_card(` inside `raised_section_card(`/`settings_section_card(`,
    and ratchet direct `popover_card(` callers.
14. Ratchet: bare `.rounded(px(N))` literals outside `theme.rs`/`surface_effects.rs` may only
    go down (use `RADIUS_*` tokens from `src/ui/theme.rs`).

Python 3.9+ stdlib only.
"""

import argparse
import json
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
FORBIDDEN_INTERNAL_TERMS_RE = re.compile(
    r"(?:\bADR[\s_-]*\d+\b|\bFrost\s+v2\b|19°|\bnsh-updater\b|\bItem\s*#\d+\b"
    r"|义务确认授权|\bno_recorder_tuple\b|\bdispatch_registration_absent\b"
    r"|\backnowledge_unknown\b|\bevidenceRevision\b|\bcontrolRevision\b|\bclaimRevision\b)",
    re.I,
)
FORBIDDEN_UI_RPC_NAMES_RE = re.compile(
    r"(?:\boauth\.prompt\b|\bclassic\.(?:llm|usage|skills|mcp|conversations|chat)\.[A-Za-z0-9_.]+"
    r"|\bproject\.(?:bot|profile|matter|git|files|documents|terminal)\.[A-Za-z0-9_.]+"
    r"|\bgetSession\b|·\s*TIMEOUT\b"
    r"|\busage\.channelBudget\b|\bmodel_routing\.[A-Za-z0-9_.]+"
    r"|\bremoteAccess\.[A-Za-z0-9_.]+|\bcomputerUse\.[A-Za-z0-9_.]+"
    r"|\bvault\.(?:rules|summary|global_rules)\b|\bsandbox\.hooks\b)",
)

# Rule 9: positive confirmation phrases forbidden inside command_error assignments.
SUCCESS_IN_COMMAND_ERROR_RE = re.compile(
    r'command_error\s*=\s*Some\([^;]*(?:已复制|已保存|"Copied|"Saved)[^;]*',
    re.S,
)
# Rule 7: bare `.on_press(` call detection (excluding `ui/controls/*` builders).
BARE_ON_PRESS_RE = re.compile(r"\.on_press\s*\(")
CONTROL_BUILDER_RE = re.compile(
    r"(?:PeerButton|PeerSelectableRow|PeerOverlayBackdrop)::[A-Za-z_][A-Za-z0-9_]*"
)
# Rule 8: mutating AppCommand dispatch directly inside button callback without feedback contract.
MUTATING_CMD_BTN_RE = re.compile(
    r"(?:primary_button|secondary_button|icon_button)\s*\([^;]{0,360}AppCommand::"
    r"(?:Delete|Uninstall|Archive|Forget|Remove|CloseMatter|ResolveWorktreeHandoff|"
    r"AnswerDecisionGate|DecideToolApproval|ActHandoff|Create|Update|Save|Install|"
    r"ToggleAllAutomations|RunAutomation|Stop|Retry|Reset|Revoke|Confirm)",
    re.S,
)
# Rule 10: primitives in src/ui/controls/ that must define all 5 interaction requirements.
CONTROL_PRIMITIVE_FN_RE = re.compile(
    r"(?:pub(?:\(crate\))?\s+)?fn\s+(segmented_with_palette|choice_strip_on_change|"
    r"frost_switch_on_change|frost_checkbox|busy_button|inline_confirm_icon|peer_pressable)\b"
)

HEX_ALLOWLIST_SUFFIXES = (
    "src/ui/theme.rs",
    "src/ui/cat_avatar.rs",
    "src/ui/icons.rs",
)
MATERIAL_SEAM_SUFFIXES = (
    "src/ui/theme.rs",
    "src/ui/surface_effects.rs",
)
# Rule 12 explicit native-semantics `.border_1()` exemptions (ADR 174 §1.2).
BORDER_1_EXEMPT_MAX = {
    "src/ui/qr.rs": 1,  # high-contrast QR white card safety margin
    "src/ui/cat_avatar.rs": 2,  # subtle avatar crop anti-melt rim
    "src/ui/controls/mod.rs": 1,  # unchecked Checkbox semantic outline
    "src/ui/group/group_editor.rs": 1,  # unchecked Checkbox semantic outline
    "src/ui/settings/personal.rs": 1,  # physical keyboard keycap edge cue
    "src/ui/settings/security.rs": 1,  # physical keyboard keycap edge cue
}
GLASS_CHAIN_RE = re.compile(
    r"(?:\.glass_effect\s*\(|\bisland\s*\(|\bfloating(?:_tinted)?\s*\(|\bpopover\s*\()"
)
BORDER_1_RE = re.compile(r"\.border_1\s*\(")
CARD_SHADOW_CALL_RE = re.compile(r"\bcard_shadow\s*\(")
POPOVER_CARD_CALL_RE = re.compile(r"\bpopover_card\s*\(")
POPOVER_OPAQUE_BG_RE = re.compile(r"\bpopover_card\s*\([^)]*\)\s*\.bg\s*\(")
BARE_ROUNDED_PX_RE = re.compile(r"\.rounded\s*\(\s*px\s*\(\s*\d+(?:\.\d*)?\s*\)\s*\)")
NESTED_CARD_RE = re.compile(
    r"\b(?:raised_section_card|settings_section_card)\s*\("
)
RATCHET_PATH = Path(__file__).resolve().parent / "ui-conventions-ratchet.json"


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


def _skip_string_or_comment(source: str, i: int, n: int):
    """If source[i] begins a comment, string, raw string, or char literal, return end index."""
    ch = source[i]
    if ch == "/" and i + 1 < n:
        nxt = source[i + 1]
        if nxt == "/":
            nl = source.find("\n", i + 2)
            return n if nl == -1 else nl
        if nxt == "*":
            depth = 1
            j = i + 2
            while j < n and depth > 0:
                if source[j] == "/" and j + 1 < n and source[j + 1] == "*":
                    depth += 1
                    j += 2
                elif source[j] == "*" and j + 1 < n and source[j + 1] == "/":
                    depth -= 1
                    j += 2
                else:
                    j += 1
            return j
    if ch == "r" and i + 1 < n and (source[i + 1] == '"' or source[i + 1] == "#"):
        j = i + 1
        hashes = 0
        while j < n and source[j] == "#":
            hashes += 1
            j += 1
        if j < n and source[j] == '"':
            end_pat = '"' + ("#" * hashes)
            end = source.find(end_pat, j + 1)
            return n if end == -1 else end + len(end_pat)
    if ch == '"':
        j = i + 1
        while j < n:
            if source[j] == "\\":
                j += 2
                continue
            if source[j] == '"':
                return j + 1
            j += 1
        return n
    if ch == "'":
        # Avoid confusing lifetimes like `'static` with char literals.
        if i + 2 < n and source[i + 1] == "\\" and source.find("'", i + 2) <= i + 6:
            end = source.find("'", i + 2)
            return end + 1 if end != -1 else i + 1
        if i + 2 < n and source[i + 2] == "'":
            return i + 3
    return None


def _blank_preserving_newlines(text: str) -> str:
    return re.sub(r"[^\n]", " ", text)


def _find_item_end(source: str, start: int) -> int:
    """Given offset immediately after an attribute block, return end offset of the Rust item."""
    n = len(source)
    i = start
    depth = 0
    seen_brace = False
    while i < n:
        skipped = _skip_string_or_comment(source, i, n)
        if skipped is not None:
            i = skipped
            continue
        ch = source[i]
        if ch == "{":
            depth += 1
            seen_brace = True
        elif ch == "}":
            if seen_brace:
                depth -= 1
                if depth == 0:
                    return i + 1
        elif ch == ";" and not seen_brace and depth == 0:
            return i + 1
        i += 1
    return n


def strip_cfg_test_items(source: str) -> str:
    """Mask ONLY individual #[cfg(test)] items and standalone #[test] functions,
    preserving exact line numbers and scanning all subsequent production code.

    Fixes the historical strip_cfg_test_tail truncation bug that blinded ui:check
    to the bottom 98% of controls.rs and matter/timeline.rs.
    """
    out = []
    n = len(source)
    i = 0
    attr_re = re.compile(r"#\[\s*(?:cfg\s*\(\s*test\s*\)|test)\s*\]")
    while i < n:
        skipped = _skip_string_or_comment(source, i, n)
        if skipped is not None:
            out.append(source[i:skipped])
            i = skipped
            continue
        m = attr_re.match(source, i)
        if m:
            # Skip any stacked attributes immediately preceding the item.
            j = m.end()
            while j < n:
                while j < n and source[j] in " \t\r\n":
                    j += 1
                if source[j : j + 2] == "//":
                    nl = source.find("\n", j)
                    j = n if nl == -1 else nl + 1
                    continue
                if source[j : j + 2] == "#[":
                    end_attr = source.find("]", j + 2)
                    j = n if end_attr == -1 else end_attr + 1
                    continue
                break
            item_end = _find_item_end(source, j)
            out.append(_blank_preserving_newlines(source[i:item_end]))
            i = item_end
            continue
        out.append(source[i])
        i += 1
    return "".join(out)


def is_hex_allowed_path(rel_path: str) -> bool:
    norm = rel_path.replace("\\", "/")
    return any(norm.endswith(suffix) for suffix in HEX_ALLOWLIST_SUFFIXES)


def is_ui_source_path(rel_path: str) -> bool:
    norm = rel_path.replace("\\", "/")
    return norm.startswith("src/ui/") or "/src/ui/" in norm


def is_controls_path(rel_path: str) -> bool:
    norm = rel_path.replace("\\", "/")
    return "/src/ui/controls/" in norm or norm.startswith("src/ui/controls/")


def is_test_only_file(rel_path: str) -> bool:
    norm = rel_path.replace("\\", "/")
    return (
        norm.endswith("_tests.rs")
        or norm.endswith("/tests.rs")
        or norm.endswith("/fixture.rs")
        or norm.endswith("/interaction_gates.rs")
    )


def _is_control_builder_on_press(prod: str, match_start: int) -> bool:
    """Return True when `.on_press(` is chained directly onto a `ui/controls/*` builder
    (`PeerButton::*`, `PeerSelectableRow::*`, `PeerOverlayBackdrop::*`)."""
    # Walk backwards tracking delimiter depth until we hit the start of the expression.
    depth = 0
    i = match_start - 1
    while i >= 0:
        ch = prod[i]
        if ch in ")]}":
            depth += 1
        elif ch in "([{":
            if depth == 0:
                break
            depth -= 1
        elif depth == 0 and ch in ";=,\n":
            # Keep scanning across newlines if the next non-space token before it continues the chain.
            if ch == "\n":
                j = i - 1
                while j >= 0 and prod[j] in " \t\r":
                    j -= 1
                if j >= 0 and prod[j] in ")}":
                    i -= 1
                    continue
                # Or if the line itself starts with `.` (method chain continuation).
                k = i + 1
                while k < match_start and prod[k] in " \t\r":
                    k += 1
                if k < match_start and prod[k] == ".":
                    i -= 1
                    continue
            break
        i -= 1
    expr = prod[i + 1 : match_start]
    return bool(CONTROL_BUILDER_RE.search(expr)) and ".build()" not in expr


def count_rule_7_and_8(rel_path: str, prod: str) -> tuple:
    """Count Rule 7 (bare .on_press) and Rule 8 (raw AppCommand button) per business UI file."""
    if not is_ui_source_path(rel_path) or is_controls_path(rel_path) or is_test_only_file(rel_path):
        return (0, 0)
    bare_press = 0
    for m in BARE_ON_PRESS_RE.finditer(prod):
        line_start = prod.rfind("\n", 0, m.start()) + 1
        line_end = prod.find("\n", m.start())
        line = prod[line_start : len(prod) if line_end == -1 else line_end]
        if "nsh-ui-allow:" in line and "dead-control" in line:
            continue
        code_part = line.split("//", 1)[0]
        if m.start() - line_start >= len(code_part):
            continue
        if _is_control_builder_on_press(prod, m.start()):
            continue
        bare_press += 1
    mut_cmd = len(MUTATING_CMD_BTN_RE.findall(prod))
    return (bare_press, mut_cmd)


def check_controls_completeness(rel_path: str, prod: str) -> list:
    """Rule 10: every visible interactive primitive in src/ui/controls/ must define
    hover, active, focus_visible, disabled_style, and label."""
    if not is_controls_path(rel_path):
        return []
    errors = []
    for m in CONTROL_PRIMITIVE_FN_RE.finditer(prod):
        fn_name = m.group(1)
        end = _find_item_end(prod, m.end())
        body = prod[m.start() : end]
        missing = [
            req
            for req, pat in (
                ("hover", r"\.hover\s*\("),
                ("active", r"\.active\s*\("),
                ("focus_visible", r"\.focus_visible\s*\("),
                ("disabled_style", r"\.disabled_style\s*\("),
                ("label", r"\.label\s*\("),
            )
            if not re.search(pat, body)
        ]
        if missing:
            lineno = prod.count("\n", 0, m.start()) + 1
            errors.append(
                f"{rel_path}:{lineno}: Rule 10: primitive {fn_name!r} missing required interaction states: {', '.join(missing)}"
            )
    return errors


def is_material_seam_path(rel_path: str) -> bool:
    norm = rel_path.replace("\\", "/")
    return any(norm.endswith(suffix) for suffix in MATERIAL_SEAM_SUFFIXES)


def _statement_end(prod: str, start: int) -> int:
    n = len(prod)
    i = start
    depth = 0
    while i < n:
        skipped = _skip_string_or_comment(prod, i, n)
        if skipped is not None:
            i = skipped
            continue
        ch = prod[i]
        if ch in "([{":
            depth += 1
        elif ch in ")]}":
            if depth == 0:
                return i
            depth -= 1
        elif ch == ";" and depth == 0:
            return i
        i += 1
    return n


def check_native_os_rules(rel_path: str, prod: str) -> tuple:
    """Rules 11-14 (ADR 174 Peer Native OS Design System).

    Returns (hard_errors, r12_border1_card_shadow, r13_popover_card_calls, r14_bare_rounded).
    """
    if not is_ui_source_path(rel_path) or is_test_only_file(rel_path) or is_material_seam_path(rel_path):
        return ([], 0, 0, 0)
    errors = []

    # Rule 11: never stack `.border_1(` on glass / island / floating / popover chains.
    for m in GLASS_CHAIN_RE.finditer(prod):
        end = _statement_end(prod, m.start())
        expr = prod[m.start() : end]
        for bm in BORDER_1_RE.finditer(expr):
            abs_pos = m.start() + bm.start()
            line_start = prod.rfind("\n", 0, abs_pos) + 1
            line_end = prod.find("\n", abs_pos)
            line = prod[line_start : len(prod) if line_end == -1 else line_end]
            if "nsh-ui-allow:" in line and "glass-border" in line:
                continue
            lineno = prod.count("\n", 0, abs_pos) + 1
            errors.append(
                f"{rel_path}:{lineno}: Rule 11: 4-side .border_1() forbidden on glass/island/floating/popover chain (Peer Native OS Design System)"
            )

    # Rule 12: unexempted `.border_1()` + `card_shadow(` calls outside theme.rs/surface_effects.rs.
    norm = rel_path.replace("\\", "/")
    border_1_count = len(BORDER_1_RE.findall(prod))
    exempt_cap = 0
    for suffix, cap in BORDER_1_EXEMPT_MAX.items():
        if norm.endswith(suffix):
            exempt_cap = cap
            break
    unexempted_border1 = max(0, border_1_count - exempt_cap)
    card_shadow_count = len(CARD_SHADOW_CALL_RE.findall(prod))
    r12 = unexempted_border1 + card_shadow_count

    # Rule 13: forbid opaque `.bg(` immediately chained onto `popover_card(`, forbid nested
    # `raised_section_card(` inside a `raised_section_card`/`settings_section_card` chain,
    # and ratchet direct `popover_card(` callers.
    for m in POPOVER_OPAQUE_BG_RE.finditer(prod):
        lineno = prod.count("\n", 0, m.start()) + 1
        errors.append(
            f"{rel_path}:{lineno}: Rule 13: opaque .bg() override forbidden on popover_card(); rely on native glass/material"
        )
    if not is_controls_path(rel_path):
        for m in NESTED_CARD_RE.finditer(prod):
            end = _statement_end(prod, m.start())
            tail = prod[m.start() : end]
            if re.search(r"\.child\s*\([^;]*\braised_section_card\s*\(", tail):
                lineno = prod.count("\n", 0, m.start()) + 1
                errors.append(
                    f"{rel_path}:{lineno}: Rule 13: nested raised_section_card() forbidden (no box-in-box)"
                )
    r13 = 0 if is_controls_path(rel_path) else len(POPOVER_CARD_CALL_RE.findall(prod))

    # Rule 14: bare `.rounded(px(N))` ratchet.
    r14 = len(BARE_ROUNDED_PX_RE.findall(prod))

    return (errors, r12, r13, r14)


def check_rust_source(rel_path: str, source: str) -> list:
    errors = []
    if is_test_only_file(rel_path):
        return errors
    prod = strip_cfg_test_items(source)
    lines = prod.splitlines()
    allow_hex = is_hex_allowed_path(rel_path)
    is_ui_file = is_ui_source_path(rel_path)

    # Channel inputs outlive the provider list. Selection and Save handlers
    # must not turn a directory refresh or a click into an edit receipt.
    if rel_path.endswith("ui/settings/providers.rs"):
        for violation in re.finditer(
            r"\b(?:dirty\s*\.\s*set\s*\(\s*false\b|new_model_draft\s*\.\s*set\s*\(\s*String\s*::\s*new|ProviderBaseline\s*::\s*from\s*\()",
            prod,
        ):
            lineno = prod.count("\n", 0, violation.start()) + 1
            errors.append(
                f"{rel_path}:{lineno}: keep provider baselines and settlement in the channel draft owner"
            )

    # Rule 9: forbid writing positive confirmation phrases to command_error.
    for m in SUCCESS_IN_COMMAND_ERROR_RE.finditer(prod):
        lineno = prod.count("\n", 0, m.start()) + 1
        errors.append(
            f"{rel_path}:{lineno}: Rule 9: positive success phrase must NOT be written to command_error; use NoticeBus::success"
        )

    # Rule 10: controls/* primitive completeness.
    errors.extend(check_controls_completeness(rel_path, prod))
    # Rules 11 & 13 hard gates (Peer Native OS Design System).
    native_errs, _, _, _ = check_native_os_rules(rel_path, prod)
    errors.extend(native_errs)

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
                    f"{rel_path}:{lineno}: blue focus ring color name forbidden; use neutral Peer Native OS focus token"
                )
            for hm in HEX_LITERAL_RE.finditer(code_part):
                hex6 = hm.group(1) or hm.group(2)
                if hex6 and is_blue_rgb(hex6):
                    errors.append(
                        f"{rel_path}:{lineno}: blue focus ring literal #{hex6.upper()} forbidden; use neutral Peer Native OS focus token"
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
                        f"{rel_path}:{lineno}: bare hex color literal #{hex6.upper()} forbidden outside theme.rs/cat_avatar.rs/icons.rs; use NativePalette/FrostPalette token"
                    )

        # 5. Zero blue / Azure on CTA / keycap / active row fills.
        if CTA_OR_ACTIVE_LINE_RE.search(code_part):
            if BLUE_NAME_RE.search(code_part):
                errors.append(
                    f"{rel_path}:{lineno}: Azure/blue CTA or active-row token name forbidden; use neutral Peer Native OS keycap/row fill"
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


def load_ratchet(path: Path) -> dict:
    if not path.is_file():
        return {
            "rule7_bare_on_press": {},
            "rule8_raw_mutating_cmd": {},
            "rule12_border1_and_card_shadow": {},
            "rule13_popover_card_calls": {},
            "rule14_bare_rounded_px": {},
        }
    return json.loads(path.read_text(encoding="utf-8"))


def run_self_tests() -> None:
    providers = "src/ui/settings/providers.rs"
    assert len(check_rust_source(providers, "form.dirty.set(false); save_cb(row);")) == 1
    assert len(check_rust_source(providers, "original.set(ProviderBaseline::from(row, c));")) == 1
    assert len(check_rust_source(providers, "new_model_draft.set(String::new());")) == 1
    assert not check_rust_source(providers, "dirty.set(true); drafts.choose(src, row, false);")
    assert not check_rust_source("src/ui/settings/channel.rs", "form.dirty.set(false);")
    assert check_rust_source("src/ui/shell.rs", 'let x = text("Peer Agent");') == []
    assert len(check_rust_source("src/ui/shell.rs", 'let x = text("Cat \U0001F431");')) == 1
    assert len(check_rust_source("src/ui/shell.rs", 'let x = text("Next \u2192");')) == 1
    assert len(check_rust_source("src/ui/theme.rs", "let focus_ring = rgb(0x2563EB);")) == 1
    assert check_rust_source("src/ui/theme.rs", "let focus_ring = rgba(0x1A1B1E8F);") == []
    seg_bad = "fn theme_segmented_control() -> View {\n    view().border_1()\n}\n"
    assert len(check_rust_source("src/ui/controls.rs", seg_bad)) == 1
    seg_ok = "fn theme_segmented_control() -> View {\n    view().bg(fill)\n}\n"
    assert check_rust_source("src/ui/controls.rs", seg_ok) == []
    assert len(check_rust_source("src/ui/roster.rs", "let bad = rgb(0x1A1B1E);")) == 1
    assert check_rust_source("src/ui/theme.rs", "let ok = rgb(0x1A1B1E);") == []
    assert check_rust_source("src/ui/cat_avatar.rs", 'const INK: &str = "#241F1E";') == []
    assert check_rust_source("src/ui/icons.rs", "let hex = 0x18191B;") == []
    assert len(check_rust_source("src/ui/theme.rs", "keycap_bg: c(0x2563EB),")) == 1
    assert len(check_rust_source("src/ui/theme.rs", "row_active_bg: c(0x1D4ED8),")) == 1
    cta_bad = "fn primary_button() -> View {\n    view().bg(p.state_info)\n}\n"
    assert len(check_rust_source("src/ui/controls.rs", cta_bad)) == 1
    assert check_rust_source("src/ui/theme.rs", "keycap_bg: c(0x1A1B1E),") == []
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
    assert (
        check_rust_source(
            "src/rpc/settings.rs",
            'let method = "classic.llm.providers.list"; let oauth = "oauth.prompt";',
        )
        == []
    )
    # Verify strip_cfg_test_items skips ONLY the #[cfg(test)] item and keeps later production code!
    mixed = (
        "#[cfg(test)]\n"
        "static COUNTER: usize = 0;\n"
        'fn prod_after_cfg_test() { let x = text("Bad \u2192"); }\n'
        "#[cfg(test)]\n"
        'mod tests { const OK: &str = "ADR 166 \u2192"; }\n'
    )
    mixed_errs = check_rust_source("src/ui/controls/mod.rs", mixed)
    assert len(mixed_errs) == 1 and "U+2192" in mixed_errs[0], mixed_errs
    # Rule 9 self-test.
    assert (
        len(
            check_rust_source(
                "src/ui/action_feedback.rs",
                's.command_error = Some("已复制到剪贴板".into());',
            )
        )
        == 1
    )
    # Rule 10 self-test.
    bad_prim = "pub fn frost_checkbox() -> View { view().hover(|s| s) }\n"
    assert len(check_controls_completeness("src/ui/controls/mod.rs", bad_prim)) == 1
    # Rule 7 self-test: bare view().on_press flagged; PeerButton/PeerSelectableRow builder allowed.
    assert count_rule_7_and_8("src/ui/foo.rs", "view().on_press(|| {});") == (1, 0)
    assert count_rule_7_and_8(
        "src/ui/foo.rs",
        "PeerButton::primary(theme, \"Ok\").on_press(|| {}).build();",
    ) == (0, 0)
    assert count_rule_7_and_8(
        "src/ui/foo.rs",
        "PeerButton::primary(theme, \"Ok\").build().on_press(|| {});",
    ) == (1, 0)
    # Rule 11 self-test: glass/island/floating/popover chain with .border_1() forbidden.
    assert any(
        "Rule 11" in e
        for e in check_rust_source(
            "src/ui/composer/mod.rs",
            "fn f() { island(theme, 22.).w_full().border_1(); }",
        )
    )
    assert check_rust_source(
        "src/ui/composer/mod.rs",
        "fn f() { island(theme, 22.).w_full().border_1(); // nsh-ui-allow: glass-border=test\n}",
    ) == []
    # Rule 12 self-test: unexempted .border_1() or card_shadow() counted.
    assert check_native_os_rules("src/ui/foo.rs", "fn f() { view().border_1().shadow(card_shadow(t)); }")[1] == 2
    assert check_native_os_rules("src/ui/qr.rs", "fn f() { view().border_1(); }")[1] == 0
    # Rule 13 self-test: opaque .bg() override on popover_card() forbidden.
    assert any(
        "Rule 13" in e
        for e in check_rust_source(
            "src/ui/bot_settings/drawer.rs",
            "fn f() { let c = popover_card(theme).bg(p.paper_raised); }",
        )
    )
    # Rule 14 self-test: bare .rounded(px(N)) counted.
    assert check_native_os_rules("src/ui/foo.rs", "fn f() { view().rounded(px(12.)); }")[3] == 1
    assert check_native_os_rules("src/ui/foo.rs", "fn f() { view().rounded(px(RADIUS_INSET)); }")[3] == 0
    # Preserve single-word ambient preference "Frost".
    assert check_rust_source("src/ui/settings/personal.rs", 'let s = "Frost";') == []


def check_directory(src_dir: Path, write_ratchet: bool = False) -> list:
    if not src_dir.is_dir():
        return [f"Source directory not found: {src_dir}"]
    errors = []
    r7_counts = {}
    r8_counts = {}
    r12_counts = {}
    r13_counts = {}
    r14_counts = {}
    for path in sorted(src_dir.rglob("*.rs")):
        rel = path.relative_to(src_dir.parent.parent.parent).as_posix()
        source = path.read_text(encoding="utf-8")
        errors.extend(check_rust_source(rel, source))
        if not is_test_only_file(rel):
            prod = strip_cfg_test_items(source)
            r7, r8 = count_rule_7_and_8(rel, prod)
            if r7 > 0:
                r7_counts[rel] = r7
            if r8 > 0:
                r8_counts[rel] = r8
            _, r12, r13, r14 = check_native_os_rules(rel, prod)
            if r12 > 0:
                r12_counts[rel] = r12
            if r13 > 0:
                r13_counts[rel] = r13
            if r14 > 0:
                r14_counts[rel] = r14

    if write_ratchet:
        payload = {
            "rule7_bare_on_press": dict(sorted(r7_counts.items())),
            "rule8_raw_mutating_cmd": dict(sorted(r8_counts.items())),
            "rule12_border1_and_card_shadow": dict(sorted(r12_counts.items())),
            "rule13_popover_card_calls": dict(sorted(r13_counts.items())),
            "rule14_bare_rounded_px": dict(sorted(r14_counts.items())),
        }
        RATCHET_PATH.write_text(
            json.dumps(payload, indent=2, ensure_ascii=False) + "\n", encoding="utf-8"
        )
        return errors

    ratchet = load_ratchet(RATCHET_PATH)
    for label, counts, key, hint in (
        (
            "Rule 7",
            r7_counts,
            "rule7_bare_on_press",
            "bare .on_press; use ui/controls/* or nsh-ui-allow: dead-control=<reason>",
        ),
        (
            "Rule 8",
            r8_counts,
            "rule8_raw_mutating_cmd",
            "unwrapped mutating AppCommand button(s); wrap with PeerAsyncAction",
        ),
        (
            "Rule 12",
            r12_counts,
            "rule12_border1_and_card_shadow",
            "unexempted .border_1() / card_shadow(); use borderless Peer Native OS sheet/control_fill",
        ),
        (
            "Rule 13",
            r13_counts,
            "rule13_popover_card_calls",
            "direct popover_card() caller(s); prefer surface_effects::popover()",
        ),
        (
            "Rule 14",
            r14_counts,
            "rule14_bare_rounded_px",
            "bare .rounded(px(N)) literal(s); use theme::RADIUS_*",
        ),
    ):
        base = ratchet.get(key, {})
        for rel, count in sorted(counts.items()):
            allowed = base.get(rel, 0)
            if count > allowed:
                errors.append(
                    f"{rel}: {label} ratchet exceeded: {count} (max allowed {allowed}) {hint}"
                )
    return errors


def main() -> int:
    for stream in (sys.stdout, sys.stderr):
        if hasattr(stream, "reconfigure"):
            stream.reconfigure(encoding="utf-8")

    parser = argparse.ArgumentParser(
        description="Check Peer Native OS Design System UI conventions (R1-R14)"
    )
    parser.add_argument(
        "src_dir",
        nargs="?",
        default=None,
        help="Path to apps/desktop-nsh/src",
    )
    parser.add_argument(
        "--update-ratchet",
        action="store_true",
        help="Record current ratchet counts (R7/R8/R12/R13/R14) into ui-conventions-ratchet.json",
    )
    args = parser.parse_args()

    run_self_tests()
    nsh_dir = Path(__file__).resolve().parents[1]
    src_dir = Path(args.src_dir) if args.src_dir else nsh_dir / "src"

    errors = check_directory(src_dir, write_ratchet=args.update_ratchet)
    if errors:
        print("NSH UI convention check FAILED:", file=sys.stderr)
        for err in errors:
            print(f"  - {err}", file=sys.stderr)
        return 1

    rs_count = len(list(src_dir.rglob("*.rs")))
    ratchet = load_ratchet(RATCHET_PATH)
    r7_total = sum(ratchet.get("rule7_bare_on_press", {}).values())
    r8_total = sum(ratchet.get("rule8_raw_mutating_cmd", {}).values())
    r12_total = sum(ratchet.get("rule12_border1_and_card_shadow", {}).values())
    r13_total = sum(ratchet.get("rule13_popover_card_calls", {}).values())
    r14_total = sum(ratchet.get("rule14_bare_rounded_px", {}).values())
    print(
        f"NSH Peer Native OS UI conventions passed ({rs_count} Rust files scanned, "
        f"0 violations; R11=0, R7={r7_total}, R8={r8_total}, R12={r12_total}, R13={r13_total}, R14={r14_total})."
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
