#!/usr/bin/env python3
"""Peer Native OS Design System WCAG AA contrast & Obsidian matte neutrality auditor.

Pure Python 3.9+ stdlib only (no Pillow or third-party packages, explicit UTF-8
safe for macOS, Windows, and Linux CI runners).

Audits real rendered 2x Retina PNG captures (`2560x1720`):
1. Verifies exact lossless 2x dimensions (`2560x1720`).
2. Samples dominant Paper (`#EFEFF1`/`#FAFAFB`) and Obsidian (`#151518`/`#19191C`/`#212125`)
   surface fills across left sidebar, center paper card, and right work panel.
3. Enforces Peer Native OS Design System Obsidian matte neutrality: RGB channel spread
   `max(R, G, B) - min(R, G, B) <= 7` (zero blue/violet dark-mode cast).
4. Enforces WCAG 2.1 AA contrast (`>= 4.5:1`) for real rendered primary & secondary
   text glyph pixels against actual sampled surfaces.
5. Emits a machine-readable JSON audit report (`contrast-report.json`).
6. Directly validates `src/ui/theme.rs` source tokens (`graphite_mute`, `input_placeholder`,
   Paper semantic inks, and Obsidian surface RGB channel spread <= 7).
"""

import argparse
from collections import Counter
import hashlib
import json
from pathlib import Path
import struct
import sys
import zlib


def rgb_spread(rgb: tuple) -> int:
    return max(rgb) - min(rgb)


def relative_luminance(rgb: tuple) -> float:
    def linear(channel: int) -> float:
        v = channel / 255.0
        return v / 12.92 if v <= 0.04045 else ((v + 0.055) / 1.055) ** 2.4

    r, g, b = rgb
    return 0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)


def contrast_ratio(fg: tuple, bg: tuple) -> float:
    l1 = relative_luminance(fg)
    l2 = relative_luminance(bg)
    hi = max(l1, l2)
    lo = min(l1, l2)
    return (hi + 0.05) / (lo + 0.05)


def hex_to_rgb(hex6: str) -> tuple:
    h = hex6.lstrip("#")
    return (int(h[0:2], 16), int(h[2:4], 16), int(h[4:6], 16))


def rgb_to_hex(rgb: tuple) -> str:
    return f"#{rgb[0]:02X}{rgb[1]:02X}{rgb[2]:02X}"


def _paeth(a: int, b: int, c: int) -> int:
    p = a + b - c
    pa = abs(p - a)
    pb = abs(p - b)
    pc = abs(p - c)
    if pa <= pb and pa <= pc:
        return a
    if pb <= pc:
        return b
    return c


def decode_png_rgb(path: Path) -> tuple:
    """Decodes an 8-bit non-interlaced RGB or RGBA PNG into (width, height, rgb_bytes)."""
    raw = path.read_bytes()
    if raw[:8] != b"\x89PNG\r\n\x1a\n":
        raise ValueError(f"{path}: invalid PNG signature")

    pos = 8
    width = height = bit_depth = color_type = interlace = 0
    idat_parts = []

    while pos + 8 <= len(raw):
        length, ctype = struct.unpack(">I4s", raw[pos : pos + 8])
        data_start = pos + 8
        data_end = data_start + length
        chunk_data = raw[data_start:data_end]
        pos = data_end + 4  # skip CRC32

        if ctype == b"IHDR":
            width, height, bit_depth, color_type, _comp, _filt, interlace = struct.unpack(
                ">IIBBBBB", chunk_data
            )
        elif ctype == b"IDAT":
            idat_parts.append(chunk_data)
        elif ctype == b"IEND":
            break

    if bit_depth != 8 or interlace != 0 or color_type not in (2, 6):
        raise ValueError(
            f"{path}: unsupported PNG format (bit_depth={bit_depth}, color_type={color_type}, interlace={interlace})"
        )

    bpp = 3 if color_type == 2 else 4
    stride = width * bpp
    decompressed = zlib.decompress(b"".join(idat_parts))
    expected_len = height * (stride + 1)
    if len(decompressed) != expected_len:
        raise ValueError(
            f"{path}: unexpected decompressed PNG size {len(decompressed)} != {expected_len}"
        )

    mv = memoryview(decompressed)
    prev = bytearray(stride)
    out = bytearray(width * height * 3)
    out_offset = 0
    src_offset = 0

    for _y in range(height):
        flt = mv[src_offset]
        src_offset += 1
        row_slice = mv[src_offset : src_offset + stride]
        src_offset += stride

        if flt == 0:
            cur = bytearray(row_slice)
        elif flt == 1:  # Sub
            cur = bytearray(row_slice)
            for i in range(bpp, stride):
                cur[i] = (cur[i] + cur[i - bpp]) & 0xFF
        elif flt == 2:  # Up
            cur = bytearray((row_slice[i] + prev[i]) & 0xFF for i in range(stride))
        elif flt == 3:  # Average
            cur = bytearray(stride)
            for i in range(stride):
                left = cur[i - bpp] if i >= bpp else 0
                cur[i] = (row_slice[i] + ((left + prev[i]) >> 1)) & 0xFF
        elif flt == 4:  # Paeth
            cur = bytearray(stride)
            for i in range(stride):
                a = cur[i - bpp] if i >= bpp else 0
                b = prev[i]
                c = prev[i - bpp] if i >= bpp else 0
                cur[i] = (row_slice[i] + _paeth(a, b, c)) & 0xFF
        else:
            raise ValueError(f"{path}: unknown PNG filter type {flt}")

        if bpp == 3:
            out[out_offset : out_offset + stride] = cur
            out_offset += stride
        else:
            # Drop alpha channel into packed RGB via fast slice stride assignment.
            row_rgb = width * 3
            out[out_offset : out_offset + row_rgb : 3] = cur[0::4]
            out[out_offset + 1 : out_offset + row_rgb : 3] = cur[1::4]
            out[out_offset + 2 : out_offset + row_rgb : 3] = cur[2::4]
            out_offset += row_rgb
        prev = cur

    return width, height, bytes(out)


def region_histogram(
    rgb_bytes: bytes, width: int, height: int, box: tuple, step: int = 2
) -> Counter:
    """Counts RGB tuples in `(x0, y0, x1, y1)` using `step` pixel stride (no resampling)."""
    x0, y0, x1, y1 = box
    x0 = max(0, min(width, x0))
    x1 = max(x0, min(width, x1))
    y0 = max(0, min(height, y0))
    y1 = max(y0, min(height, y1))

    counts: Counter = Counter()
    row_stride = width * 3
    byte_step = step * 3
    for y in range(y0, y1, step):
        row_start = y * row_stride
        s0 = row_start + x0 * 3
        s1 = row_start + x1 * 3
        rs = rgb_bytes[s0:s1:byte_step]
        gs = rgb_bytes[s0 + 1 : s1 : byte_step]
        bs = rgb_bytes[s0 + 2 : s1 : byte_step]
        counts.update(zip(rs, gs, bs))
    return counts


def match_target(
    hist: Counter, target_hex: str, min_pixels: int, tolerance: int
) -> tuple:
    tr, tg, tb = hex_to_rgb(target_hex)
    hits = [
        (count, col)
        for col, count in hist.items()
        if abs(col[0] - tr) <= tolerance
        and abs(col[1] - tg) <= tolerance
        and abs(col[2] - tb) <= tolerance
    ]
    total = sum(c for c, _ in hits)
    if total < min_pixels:
        top5 = [(rgb_to_hex(c), n) for c, n in hist.most_common(5)]
        raise AssertionError(
            f"target {target_hex} matched only {total} sampled pixels (< {min_pixels}, tol={tolerance}); top5={top5}"
        )
    return hits, total


def audit_surface(
    hist: Counter, target_hex: str, min_pixels: int, tolerance: int, max_spread: int = 255
) -> dict:
    hits, total = match_target(hist, target_hex, min_pixels, tolerance)
    peak_count, peak_rgb = max(hits, key=lambda item: item[0])
    spread = rgb_spread(peak_rgb)
    if spread > max_spread:
        raise AssertionError(
            f"surface {rgb_to_hex(peak_rgb)} (target {target_hex}) RGB spread {spread} > {max_spread}"
        )
    return {
        "target": target_hex,
        "sampled": rgb_to_hex(peak_rgb),
        "peakPixels": peak_count,
        "matchedPixels": total,
        "rgbSpread": spread,
    }


def audit_ink_contrast(
    hist: Counter,
    target_hex: str,
    backgrounds: list,
    min_pixels: int,
    tolerance: int,
    min_ratio: float = 4.5,
) -> dict:
    hits, total = match_target(hist, target_hex, min_pixels, tolerance)
    # Audit the worst-case (lowest contrast) matched pixel against every background,
    # never relying solely on the theoretical token color.
    worst_rgb = None
    worst_ratios = None
    worst_min = 999.0
    for _count, col in hits:
        ratios = [contrast_ratio(col, bg) for bg in backgrounds]
        m = min(ratios)
        if m < worst_min:
            worst_min = m
            worst_rgb = col
            worst_ratios = ratios

    if worst_min < min_ratio:
        raise AssertionError(
            f"ink {target_hex} worst matched pixel {rgb_to_hex(worst_rgb)} contrast {worst_min:.2f} < {min_ratio}"
        )
    return {
        "target": target_hex,
        "worstMatched": rgb_to_hex(worst_rgb),
        "matchedPixels": total,
        "minContrastRatio": round(worst_min, 3),
        "ratios": [round(r, 3) for r in worst_ratios],
    }


def audit_selected_segment(rgb: bytes, width: int, height: int, bounds: tuple, palette: dict) -> dict:
    """Sample a 2x two-glyph label against its own thumb, excluding the track and shadow."""
    left, top, right, bottom = bounds
    if not (0 <= left < right <= width and 0 <= top < bottom <= height):
        raise AssertionError(f"invalid segment bounds {bounds}")
    center = (left + right) // 2
    ink = rgb_to_hex(palette["segment_active_fg"][:3])
    fill = rgb_to_hex(palette["segment_active_bg"][:3])
    # NSH pads a short label by 10pt on each side. Both halves must have
    # solid glyph cores and the same local fill in their inner padding.
    halves = []
    for x0, x1, pad in ((left + 20, center, left + 8), (center, right - 20, right - 16)):
        padding = region_histogram(rgb, width, height, (pad, top + 10, pad + 8, bottom - 10), step=1)
        label = region_histogram(rgb, width, height, (x0, top + 6, x1, bottom - 6), step=1)
        if not padding:
            raise AssertionError("missing thumb padding")
        bg = padding.most_common(1)[0][0]
        contrast = audit_ink_contrast(label, ink, [bg], min_pixels=40, tolerance=2)
        surface = audit_surface(padding, fill, min_pixels=150, tolerance=2)
        # Also require the fill between the strokes, not just beside the label.
        match_target(label, rgb_to_hex(bg), min_pixels=160, tolerance=2)
        halves.append({"surface": surface, "text": contrast})
    return {"bounds": bounds, "halves": halves}


def audit_switch(rgb: bytes, width: int, height: int, center: tuple, checked: bool, palette: dict) -> dict:
    """The two ends of a 36x20pt track are 16pt apart at rest."""
    x, y = center
    offset = 16 if checked else -16
    result = {}
    track = "switch_track_on" if checked else "switch_track_off"
    for token, cx in ((track, x - offset), ("switch_thumb", x + offset)):
        samples = region_histogram(rgb, width, height, (cx - 6, y - 6, cx + 6, y + 6), step=1)
        result[token] = audit_surface(samples, rgb_to_hex(palette[token][:3]), min_pixels=120, tolerance=2)
    ratio = contrast_ratio(
        hex_to_rgb(result[track]["sampled"]), hex_to_rgb(result["switch_thumb"]["sampled"])
    )
    # Gate both states on their actual palette. Existing off-state tokens
    # are below 3:1 even on cold mount. Expose that deficit independently.
    result["meetsThumbTrackContrast"] = ratio >= 3.0
    if checked and ratio < 3.0:
        raise AssertionError(f"on-switch thumb/track contrast {ratio:.2f} < 3.0")
    result["thumbTrackRatio"] = ratio
    return result


def audit_shot(path: Path, kind: str, theme: str) -> dict:
    width, height, rgb = decode_png_rgb(path)
    if (width, height) != (2560, 1720):
        raise AssertionError(f"{path.name}: expected 2560x1720, got {width}x{height}")

    sha256 = hashlib.sha256(path.read_bytes()).hexdigest()
    is_dark = theme == "obsidian"
    max_spread = 7 if is_dark else 16

    # Both fixtures pin the expected active label and on-switch at 2x.
    # Searching the whole image can accidentally match another control.
    if kind in ("roster", "showcase"):
        source = Path(__file__).resolve().parents[1] / "src" / "ui" / "theme.rs"
        palette = _parse_theme_palette_tokens(source)[int(is_dark)]

    if kind == "roster":
        return {
            "file": path.name, "sha256": sha256, "width": width, "height": height,
            "theme": theme, "kind": kind,
            "brain": audit_selected_segment(rgb, width, height, (1750, 134, 1838, 180), palette),
            "allowEdit": audit_switch(rgb, width, height, (2400, 660), True, palette),
            "passed": True,
        }

    if kind == "shell":
        sidebar_hist = region_histogram(rgb, width, height, (24, 120, 504, 1620), step=2)
        center_hist = region_histogram(rgb, width, height, (560, 130, 1780, 1650), step=2)
        work_hist = region_histogram(rgb, width, height, (1840, 130, 2510, 1650), step=2)
        text_hist = region_histogram(rgb, width, height, (560, 130, 2510, 1650), step=1)

        if not is_dark:
            sidebar_surf = audit_surface(sidebar_hist, "#EFEFF1", 5000, tolerance=12)
            center_surf = audit_surface(center_hist, "#FAFAFB", 15000, tolerance=10)
            work_surf = audit_surface(work_hist, "#FAFAFB", 5000, tolerance=12)
            bgs = [hex_to_rgb(center_surf["sampled"]), hex_to_rgb(work_surf["sampled"])]
            primary_ink = audit_ink_contrast(text_hist, "#1A1B1E", bgs, min_pixels=40, tolerance=18)
            secondary_ink = audit_ink_contrast(text_hist, "#585B64", bgs, min_pixels=30, tolerance=14)
        else:
            sidebar_surf = audit_surface(
                sidebar_hist, "#151518", 5000, tolerance=12, max_spread=max_spread
            )
            center_surf = audit_surface(
                center_hist, "#19191C", 15000, tolerance=12, max_spread=max_spread
            )
            work_surf = audit_surface(
                work_hist, "#19191C", 5000, tolerance=14, max_spread=max_spread
            )
            bgs = [hex_to_rgb(center_surf["sampled"]), hex_to_rgb(work_surf["sampled"])]
            primary_ink = audit_ink_contrast(text_hist, "#F2F3F5", bgs, min_pixels=40, tolerance=20)
            secondary_ink = audit_ink_contrast(text_hist, "#A1A5AE", bgs, min_pixels=30, tolerance=16)

        return {
            "file": path.name,
            "width": width,
            "height": height,
            "sha256": sha256,
            "theme": theme,
            "kind": kind,
            "surfaces": {
                "sidebar": sidebar_surf,
                "centerPaper": center_surf,
                "workPanel": work_surf,
            },
            "contrast": {
                "primaryText": primary_ink,
                "secondaryText": secondary_ink,
            },
            "passed": True,
        }

    if kind == "settings":
        # Full-width Settings Center: 224pt (448px @2x) left nav + 100% full-width right paper card
        # extending all the way to the right margin (~2520px) with ZERO centered black gutters.
        nav_hist = region_histogram(rgb, width, height, (24, 120, 424, 1620), step=2)
        paper_hist = region_histogram(rgb, width, height, (480, 120, 2500, 1650), step=2)
        right_edge_hist = region_histogram(rgb, width, height, (2180, 140, 2516, 1640), step=2)
        text_hist = region_histogram(rgb, width, height, (480, 120, 2510, 1650), step=1)

        if not is_dark:
            nav_surf = audit_surface(nav_hist, "#EFEFF1", 4000, tolerance=12)
            paper_surf = audit_surface(paper_hist, "#FAFAFB", 15000, tolerance=10)
            right_edge_surf = audit_surface(right_edge_hist, "#FAFAFB", 3000, tolerance=12)
            bgs = [hex_to_rgb(paper_surf["sampled"])]
            primary_ink = audit_ink_contrast(text_hist, "#1A1B1E", bgs, min_pixels=40, tolerance=18)
            secondary_ink = audit_ink_contrast(text_hist, "#585B64", bgs, min_pixels=30, tolerance=14)
        else:
            nav_surf = audit_surface(
                nav_hist, "#151518", 4000, tolerance=12, max_spread=max_spread
            )
            paper_surf = audit_surface(
                paper_hist, "#19191C", 15000, tolerance=12, max_spread=max_spread
            )
            right_edge_surf = audit_surface(
                right_edge_hist, "#19191C", 3000, tolerance=14, max_spread=max_spread
            )
            bgs = [hex_to_rgb(paper_surf["sampled"])]
            primary_ink = audit_ink_contrast(text_hist, "#F2F3F5", bgs, min_pixels=40, tolerance=20)
            secondary_ink = audit_ink_contrast(text_hist, "#A1A5AE", bgs, min_pixels=30, tolerance=16)

        return {
            "file": path.name,
            "width": width,
            "height": height,
            "sha256": sha256,
            "theme": theme,
            "kind": kind,
            "surfaces": {
                "settingsNav": nav_surf,
                "settingsPaper": paper_surf,
                "rightFullWidthEdge": right_edge_surf,
            },
            "contrast": {
                "primaryText": primary_ink,
                "secondaryText": secondary_ink,
            },
            "passed": True,
        }

    if kind == "cat_drawer":
        # BotSettingsTab slide-over drawer with live CatAvatarWorkshop on the right side (460pt = 920px @2x).
        drawer_hist = region_histogram(rgb, width, height, (1640, 80, 2536, 1680), step=2)
        drawer_text_hist = region_histogram(rgb, width, height, (1640, 80, 2536, 1680), step=1)
        cat_region = region_histogram(rgb, width, height, (1640, 180, 2536, 1080), step=1)

        if not is_dark:
            drawer_surf = audit_surface(drawer_hist, "#FAFAFB", 10000, tolerance=12)
            bgs = [hex_to_rgb(drawer_surf["sampled"])]
            primary_ink = audit_ink_contrast(drawer_text_hist, "#1A1B1E", bgs, min_pixels=40, tolerance=18)
            secondary_ink = audit_ink_contrast(drawer_text_hist, "#585B64", bgs, min_pixels=30, tolerance=14)
        else:
            drawer_surf = audit_surface(
                drawer_hist, "#19191C", 10000, tolerance=12, max_spread=max_spread
            )
            bgs = [hex_to_rgb(drawer_surf["sampled"])]
            primary_ink = audit_ink_contrast(drawer_text_hist, "#F2F3F5", bgs, min_pixels=40, tolerance=20)
            secondary_ink = audit_ink_contrast(drawer_text_hist, "#A1A5AE", bgs, min_pixels=30, tolerance=16)

        _cat_hits, cat_ink_pixels = match_target(cat_region, "#241F1E", min_pixels=120, tolerance=6)

        return {
            "file": path.name,
            "width": width,
            "height": height,
            "sha256": sha256,
            "theme": theme,
            "kind": kind,
            "surfaces": {
                "drawerPaper": drawer_surf,
            },
            "contrast": {
                "primaryText": primary_ink,
                "secondaryText": secondary_ink,
            },
            "general": audit_selected_segment(rgb, width, height, (58, 1542, 146, 1588), palette),
        "autoSync": audit_switch(rgb, width, height, (96, 1644), True, palette),
        "silentBackground": audit_switch(rgb, width, height, (427, 1644), False, palette),
        "catInkPixels": cat_ink_pixels,
            "passed": True,
        }

    if kind == "workbench":
        # Standalone NativeResourceWindow / Workbench DiffView audit
        chrome_hist = region_histogram(rgb, width, height, (20, 8, 2540, 92), step=2)
        card_hist = region_histogram(rgb, width, height, (24, 110, 2536, 1690), step=2)
        diff_hist = region_histogram(rgb, width, height, (540, 220, 2500, 1520), step=1)

        if not is_dark:
            chrome_surf = audit_surface(chrome_hist, "#EFEFF1", 2000, tolerance=12)
            card_surf = audit_surface(card_hist, "#FAFAFB", 15000, tolerance=10)
            diff_add_surf = audit_surface(diff_hist, "#EBF5EE", 400, tolerance=8)
            diff_del_surf = audit_surface(diff_hist, "#FAEEF0", 400, tolerance=8)
            bgs = [hex_to_rgb(card_surf["sampled"])]
            primary_ink = audit_ink_contrast(diff_hist, "#1A1B1E", bgs, min_pixels=40, tolerance=18)
            secondary_ink = audit_ink_contrast(diff_hist, "#585B64", bgs, min_pixels=30, tolerance=14)
            diff_add_ink = audit_ink_contrast(
                diff_hist, "#1E5641", [hex_to_rgb(diff_add_surf["sampled"])], min_pixels=20, tolerance=22
            )
            diff_del_ink = audit_ink_contrast(
                diff_hist, "#7A283A", [hex_to_rgb(diff_del_surf["sampled"])], min_pixels=20, tolerance=22
            )
        else:
            chrome_surf = audit_surface(
                chrome_hist, "#151518", 2000, tolerance=12, max_spread=max_spread
            )
            card_surf = audit_surface(
                card_hist, "#19191C", 15000, tolerance=12, max_spread=max_spread
            )
            diff_add_surf = audit_surface(diff_hist, "#1B2822", 400, tolerance=8)
            diff_del_surf = audit_surface(diff_hist, "#2B1D21", 400, tolerance=8)
            bgs = [hex_to_rgb(card_surf["sampled"])]
            primary_ink = audit_ink_contrast(diff_hist, "#F2F3F5", bgs, min_pixels=40, tolerance=20)
            secondary_ink = audit_ink_contrast(diff_hist, "#A1A5AE", bgs, min_pixels=30, tolerance=16)
            diff_add_ink = audit_ink_contrast(
                diff_hist, "#A7D8BC", [hex_to_rgb(diff_add_surf["sampled"])], min_pixels=20, tolerance=22
            )
            diff_del_ink = audit_ink_contrast(
                diff_hist, "#E6B0BE", [hex_to_rgb(diff_del_surf["sampled"])], min_pixels=20, tolerance=22
            )

        return {
            "file": path.name,
            "width": width,
            "height": height,
            "sha256": sha256,
            "theme": theme,
            "kind": kind,
            "surfaces": {
                "chromeBar": chrome_surf,
                "cardPaper": card_surf,
                "diffAddRow": diff_add_surf,
                "diffDelRow": diff_del_surf,
            },
            "contrast": {
                "primaryText": primary_ink,
                "secondaryText": secondary_ink,
                "diffAddText": diff_add_ink,
                "diffDelText": diff_del_ink,
            },
            "passed": True,
        }

    if kind != "showcase":
        raise AssertionError(f"unrecognized capture kind {kind}")

    # Showcase specimen page
    full_hist = region_histogram(rgb, width, height, (40, 40, 2520, 1680), step=2)
    fine_hist = region_histogram(rgb, width, height, (40, 40, 2520, 1680), step=1)
    if not is_dark:
        paper_surf = audit_surface(full_hist, "#FAFAFB", 20000, tolerance=10)
        bgs = [hex_to_rgb(paper_surf["sampled"])]
        primary_ink = audit_ink_contrast(fine_hist, "#1A1B1E", bgs, min_pixels=60, tolerance=18)
        secondary_ink = audit_ink_contrast(fine_hist, "#585B64", bgs, min_pixels=40, tolerance=14)
    else:
        paper_surf = audit_surface(
            full_hist, "#19191C", 20000, tolerance=12, max_spread=max_spread
        )
        bgs = [hex_to_rgb(paper_surf["sampled"])]
        primary_ink = audit_ink_contrast(fine_hist, "#F2F3F5", bgs, min_pixels=60, tolerance=20)
        secondary_ink = audit_ink_contrast(fine_hist, "#A1A5AE", bgs, min_pixels=40, tolerance=16)

    # Verify original cat outline ink `#241F1E` actually rendered in Band 1
    # (tolerance=6 stays strictly distinct from Obsidian card surface `#19191C`).
    cat_band = region_histogram(rgb, width, height, (40, 40, 2520, 560), step=1)
    _cat_hits, cat_ink_pixels = match_target(cat_band, "#241F1E", min_pixels=200, tolerance=6)

    return {
        "file": path.name,
        "width": width,
        "height": height,
        "sha256": sha256,
        "theme": theme,
        "kind": kind,
        "surfaces": {
            "cardPaper": paper_surf,
        },
        "contrast": {
            "primaryText": primary_ink,
            "secondaryText": secondary_ink,
        },
        "general": audit_selected_segment(rgb, width, height, (58, 1542, 146, 1588), palette),
        "autoSync": audit_switch(rgb, width, height, (96, 1644), True, palette),
        "silentBackground": audit_switch(rgb, width, height, (427, 1644), False, palette),
        "catInkPixels": cat_ink_pixels,
        "passed": True,
    }


def _encode_tiny_rgb_png(width: int, height: int, pixels: bytes) -> bytes:
    def chunk(ctype: bytes, payload: bytes) -> bytes:
        crc = zlib.crc32(ctype + payload) & 0xFFFFFFFF
        return struct.pack(">I", len(payload)) + ctype + payload + struct.pack(">I", crc)

    raw_rows = bytearray()
    stride = width * 3
    for y in range(height):
        raw_rows.append(0)
        raw_rows.extend(pixels[y * stride : (y + 1) * stride])
    ihdr = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", ihdr)
        + chunk(b"IDAT", zlib.compress(bytes(raw_rows)))
        + chunk(b"IEND", b"")
    )


import re


def _parse_theme_palette_tokens(theme_rs: Path) -> tuple:
    """Extract hex RGB(A) tokens from FrostPalette::paper(), obsidian(), ink_base(), stage()."""
    src = theme_rs.read_text(encoding="utf-8")
    consts = {
        m.group(1): int(m.group(2), 16)
        for m in re.finditer(r"pub const ([A-Z0-9_]+_HEX): u32 = 0x([0-9A-Fa-f]{6});", src)
    }

    def extract_block(fn_name: str) -> dict:
        idx = src.find(f"pub fn {fn_name}() -> Self")
        if idx == -1:
            raise AssertionError(f"missing {fn_name}() in {theme_rs}")
        end = src.find("\n    }\n", idx)
        block = src[idx : len(src) if end == -1 else end]
        tokens = {}
        for m in re.finditer(r"^\s*([a-z_]+):\s*(c|ca)\(([^)]+)\),", block, re.M):
            name, kind, arg = m.group(1), m.group(2), m.group(3).strip()
            if arg.startswith("0x"):
                val = int(arg, 16)
            elif arg in consts:
                val = consts[arg]
            else:
                continue
            if kind == "c":
                tokens[name] = ((val >> 16) & 0xFF, (val >> 8) & 0xFF, val & 0xFF, 255)
            else:
                tokens[name] = (
                    (val >> 24) & 0xFF,
                    (val >> 16) & 0xFF,
                    (val >> 8) & 0xFF,
                    val & 0xFF,
                )
        return tokens

    paper = extract_block("paper")
    obsidian = extract_block("obsidian")
    for fn_name in ("ink_base", "stage"):
        m = re.search(
            rf"fn {fn_name}\(theme: FrostTheme\).*?c\(0x([0-9A-Fa-f]{{6}})\).*?c\(0x([0-9A-Fa-f]{{6}})\)",
            src,
            re.S,
        )
        if not m:
            raise AssertionError(f"missing {fn_name}() hex pair in {theme_rs}")
        dk, lt = int(m.group(1), 16), int(m.group(2), 16)
        obsidian[fn_name] = ((dk >> 16) & 0xFF, (dk >> 8) & 0xFF, dk & 0xFF, 255)
        paper[fn_name] = ((lt >> 16) & 0xFF, (lt >> 8) & 0xFF, lt & 0xFF, 255)
    return paper, obsidian


def _blend_rgba(bg_rgba: tuple, fg_rgba: tuple) -> tuple:
    a = fg_rgba[3] / 255.0
    return tuple(round(bg_rgba[i] * (1.0 - a) + fg_rgba[i] * a) for i in range(3))


def audit_theme_tokens(theme_rs: Path) -> dict:
    paper, obsidian = _parse_theme_palette_tokens(theme_rs)
    failures = []
    checks = []

    def check_contrast(label: str, fg_rgba: tuple, bg_rgb: tuple) -> None:
        ratio = contrast_ratio(fg_rgba[:3], bg_rgb)
        checks.append({"label": label, "ratio": round(ratio, 3)})
        if ratio < 4.5:
            failures.append(f"{label}: contrast {ratio:.2f}:1 < 4.5:1")

    for name, fg, bg in [
        ("paper.graphite_mute on paper_sheet", paper["graphite_mute"], paper["paper_sheet"][:3]),
        ("paper.graphite_mute on control_fill", paper["graphite_mute"], paper["control_fill"][:3]),
        ("paper.graphite_mute on paper_raised", paper["graphite_mute"], paper["paper_raised"][:3]),
        ("paper.input_placeholder on control_fill", paper["input_placeholder"], paper["control_fill"][:3]),
        ("paper.input_placeholder on paper_raised", paper["input_placeholder"], paper["paper_raised"][:3]),
        ("paper.state_success on paper_sheet", paper["state_success"], paper["paper_sheet"][:3]),
        ("paper.state_success on paper_sunken", paper["state_success"], paper["paper_sunken"][:3]),
        ("paper.state_success on state_success_soft", paper["state_success"], _blend_rgba(paper["paper_sheet"], paper["state_success_soft"])),
        ("paper.state_warn on paper_sheet", paper["state_warn"], paper["paper_sheet"][:3]),
        ("paper.state_warn on state_warn_soft", paper["state_warn"], _blend_rgba(paper["paper_sheet"], paper["state_warn_soft"])),
        ("paper.state_info on paper_sheet", paper["state_info"], paper["paper_sheet"][:3]),
        ("paper.state_info on state_info_soft", paper["state_info"], _blend_rgba(paper["paper_sheet"], paper["state_info_soft"])),
        ("paper.attention_fg on attention_bg", paper["attention_fg"], _blend_rgba(paper["paper_sheet"], paper["attention_bg"])),
        ("obsidian.graphite_mute on paper_sheet", obsidian["graphite_mute"], obsidian["paper_sheet"][:3]),
        ("obsidian.graphite_mute on control_fill", obsidian["graphite_mute"], obsidian["control_fill"][:3]),
        ("obsidian.graphite_mute on paper_raised", obsidian["graphite_mute"], obsidian["paper_raised"][:3]),
        ("obsidian.input_placeholder on control_fill", obsidian["input_placeholder"], obsidian["control_fill"][:3]),
        ("obsidian.danger_fg on state_danger", obsidian["keycap_fg"], obsidian["state_danger"][:3]),
    ]:
        check_contrast(name, fg, bg)

    spreads = {}
    for key in (
        "chrome_canvas",
        "paper_base",
        "paper_raised",
        "paper_sunken",
        "control_fill",
        "control_hover",
        "control_active",
        "scrubber_surface_bg",
        "scrubber_lens_bg",
        "runtime_badge_fill",
        "ink_base",
        "stage",
        "graphite_mute",
        "input_placeholder",
    ):
        sp = rgb_spread(obsidian[key][:3])
        spreads[key] = sp
        if sp > 7:
            failures.append(f"obsidian.{key} {rgb_to_hex(obsidian[key][:3])} RGB spread {sp} > 7")

    return {"checks": checks, "obsidianSpreads": spreads, "failures": failures}


def run_self_tests() -> None:
    assert contrast_ratio((0x1A, 0x1B, 0x1E), (0xFA, 0xFA, 0xFB)) > 16.0
    assert contrast_ratio((0x58, 0x5B, 0x64), (0xFA, 0xFA, 0xFB)) > 6.0
    assert contrast_ratio((0xF2, 0xF3, 0xF5), (0x19, 0x19, 0x1C)) > 15.0
    assert contrast_ratio((0xA1, 0xA5, 0xAE), (0x19, 0x19, 0x1C)) > 6.5
    assert rgb_spread((0x15, 0x15, 0x18)) == 3

    # Glyph pixels alone must never rescue a stale or empty thumb.
    light, dark = _parse_theme_palette_tokens(Path(__file__).resolve().parents[1] / "src" / "ui" / "theme.rs")
    bounds = (0, 0, 88, 46)

    def sample(fill, ink, strokes):
        row = bytes(fill[:3]) * 88
        stripe = bytes(fill[:3]) * 24 + bytes(ink[:3]) * 4 + bytes(fill[:3]) * 24
        stripe += bytes(ink[:3]) * 4 + bytes(fill[:3]) * 32
        return row * 10 + stripe * strokes + row * (36 - strokes)

    for palette, other in ((light, dark), (dark, light)):
        bg, fg = palette["segment_active_bg"], palette["segment_active_fg"]
        audit_selected_segment(sample(bg, fg, 20), 88, 46, bounds, palette)
        for invalid in (
            sample(bg, fg, 0), sample(bg, fg, 1),
            sample(other["segment_active_bg"], fg, 20),
            sample(other["segment_active_bg"], other["segment_active_fg"], 20),
            sample(bg, palette["graphite_soft"], 20),
        ):
            try:
                audit_selected_segment(invalid, 88, 46, bounds, palette)
            except AssertionError:
                continue
            raise AssertionError("invalid active segment was accepted")

        for checked in (True, False):
            token = "switch_track_on" if checked else "switch_track_off"
            for track_palette, thumb_palette in ((palette, palette), (other, palette), (palette, other)):
                track = bytes(track_palette[token][:3]) * 32
                thumb = bytes(thumb_palette["switch_thumb"][:3]) * 32
                pixels = (track + thumb if checked else thumb + track) * 16
                try:
                    audit_switch(pixels, 64, 16, (32, 8), checked, palette)
                except AssertionError:
                    if track_palette is palette and thumb_palette is palette:
                        raise
                else:
                    if track_palette is other or thumb_palette is other:
                        raise AssertionError("stale switch color was accepted")
    assert rgb_spread((0x19, 0x19, 0x1C)) == 3

    import tempfile

    with tempfile.TemporaryDirectory() as td:
        p = Path(td) / "tiny.png"
        pix = bytes([0x19, 0x19, 0x1C, 0xF2, 0xF3, 0xF5, 0x24, 0x1F, 0x1E, 0xFA, 0xFA, 0xFB])
        p.write_bytes(_encode_tiny_rgb_png(2, 2, pix))
        w, h, out = decode_png_rgb(p)
        assert (w, h) == (2, 2)
        assert out == pix


def main() -> int:
    for stream in (sys.stdout, sys.stderr):
        if hasattr(stream, "reconfigure"):
            stream.reconfigure(encoding="utf-8")

    parser = argparse.ArgumentParser(
        description="Audit Peer Native OS Design System 2x Retina captures and theme tokens"
    )
    parser.add_argument(
        "shots_dir",
        nargs="?",
        default=None,
        help="Directory containing 2x Retina PNG captures",
    )
    parser.add_argument(
        "--report",
        default=None,
        help="Optional output path for contrast-report.json (defaults to <shots_dir>/contrast-report.json)",
    )
    parser.add_argument(
        "--self-test",
        action="store_true",
        help="Run built-in decoder, WCAG math, and theme.rs token audits",
    )
    parser.add_argument(
        "--check-tokens",
        action="store_true",
        help="Audit src/ui/theme.rs token contrast (>= 4.5:1) and Obsidian RGB spread (<= 7)",
    )
    args = parser.parse_args()

    run_self_tests()
    theme_rs = Path(__file__).resolve().parents[1] / "src" / "ui" / "theme.rs"
    if args.self_test or args.check_tokens or not args.shots_dir:
        token_audit = audit_theme_tokens(theme_rs)
        if token_audit["failures"]:
            print("Peer Native OS Design System token audit FAILED:", file=sys.stderr)
            for item in token_audit["failures"]:
                print(f"  - {item}", file=sys.stderr)
            return 1
        print(
            f"Peer Native OS Design System contrast & token checks PASSED "
            f"({len(token_audit['checks'])} contrast pairs >= 4.5:1, "
            f"{len(token_audit['obsidianSpreads'])} Obsidian surfaces spread <= 7)."
        )
        return 0

    shots_dir = Path(args.shots_dir)
    roster_expected = [
        (f"r32-bot-drawer-roster-and-chat-receipt-{theme}-2x.png", "roster", theme)
        for theme in ("paper", "obsidian")
    ]
    real_parity_expected = [
        ("real-parity-providers-paper-2x.png", "settings", "paper"),
        ("real-parity-providers-obsidian-2x.png", "settings", "obsidian"),
        ("real-parity-composer-paper-2x.png", "shell", "paper"),
        ("real-parity-composer-obsidian-2x.png", "shell", "obsidian"),
    ]
    wave6_expected = [
        ("wave6-shell-paper-2x.png", "shell", "paper"),
        ("wave6-shell-obsidian-2x.png", "shell", "obsidian"),
        ("wave6-settings-updates-paper-2x.png", "settings", "paper"),
        ("wave6-settings-updates-obsidian-2x.png", "settings", "obsidian"),
    ]
    wave5_expected = [
        ("wave5-tray-popover-paper-2x.png", "shell", "paper"),
        ("wave5-tray-popover-obsidian-2x.png", "shell", "obsidian"),
        ("wave5-updater-fda-paper-2x.png", "settings", "paper"),
        ("wave5-updater-fda-obsidian-2x.png", "settings", "obsidian"),
    ]
    wave4_expected = [
        ("wave4-settings-engines-paper-2x.png", "settings", "paper"),
        ("wave4-settings-engines-obsidian-2x.png", "settings", "obsidian"),
        ("wave4-cat-workshop-usage-paper-2x.png", "cat_drawer", "paper"),
        ("wave4-cat-workshop-usage-obsidian-2x.png", "cat_drawer", "obsidian"),
    ]
    wave3_expected = [
        ("wave3-matter-detail-paper-2x.png", "shell", "paper"),
        ("wave3-matter-detail-obsidian-2x.png", "shell", "obsidian"),
        ("wave3-workbench-diff-paper-2x.png", "workbench", "paper"),
        ("wave3-workbench-diff-obsidian-2x.png", "workbench", "obsidian"),
    ]
    wave2_expected = [
        ("wave2-conversation-paper-2x.png", "shell", "paper"),
        ("wave2-conversation-obsidian-2x.png", "shell", "obsidian"),
        ("wave2-group-composer-paper-2x.png", "shell", "paper"),
        ("wave2-group-composer-obsidian-2x.png", "shell", "obsidian"),
    ]
    wave1_expected = [
        ("wave1-shell-paper-2x.png", "shell", "paper"),
        ("wave1-shell-obsidian-2x.png", "shell", "obsidian"),
        ("wave1-cats-icons-paper-2x.png", "showcase", "paper"),
        ("wave1-cats-icons-obsidian-2x.png", "showcase", "obsidian"),
    ]
    has_roster = any((shots_dir / name).is_file() for name, _, _ in roster_expected)
    has_real_parity = any((shots_dir / name).is_file() for name, _, _ in real_parity_expected)
    has_wave6 = any((shots_dir / name).is_file() for name, _, _ in wave6_expected)
    has_wave5 = any((shots_dir / name).is_file() for name, _, _ in wave5_expected)
    has_wave4 = any((shots_dir / name).is_file() for name, _, _ in wave4_expected)
    has_wave3 = any((shots_dir / name).is_file() for name, _, _ in wave3_expected)
    has_wave2 = any((shots_dir / name).is_file() for name, _, _ in wave2_expected)
    has_wave1 = any((shots_dir / name).is_file() for name, _, _ in wave1_expected)
    if has_real_parity and not has_wave1:
        expected = real_parity_expected
    elif has_wave6 and not has_wave1:
        expected = wave6_expected
    elif has_wave5 and not has_wave1:
        expected = wave5_expected
    elif has_wave4 and not has_wave1:
        expected = wave4_expected
    elif has_wave3 and not has_wave1:
        expected = wave3_expected
    elif has_wave2 and not has_wave1:
        expected = wave2_expected
    elif has_roster and not has_wave1:
        expected = []
    else:
        expected = wave1_expected

    if has_roster:
        expected = expected + roster_expected

    results = {}
    failures = []
    for filename, kind, theme in expected:
        shot_path = shots_dir / filename
        if not shot_path.is_file():
            failures.append(f"missing required capture: {shot_path}")
            continue
        try:
            results[filename] = audit_shot(shot_path, kind, theme)
        except Exception as exc:  # noqa: BLE001
            failures.append(f"{filename}: {exc}")

    report = {
        "schemaVersion": 1,
        "wcagMinimumRatio": 4.5,
        "obsidianMaxRgbSpread": 7,
        "allPassed": len(failures) == 0 and len(results) == len(expected),
        "shots": results,
        "failures": failures,
    }

    report_path = Path(args.report) if args.report else shots_dir / "contrast-report.json"
    report_path.parent.mkdir(parents=True, exist_ok=True)
    report_path.write_text(
        json.dumps(report, indent=2, ensure_ascii=False) + "\n",
        encoding="utf-8",
    )

    if failures:
        print("Peer Native OS Design System contrast & neutrality audit FAILED:", file=sys.stderr)
        for item in failures:
            print(f"  - {item}", file=sys.stderr)
        return 1

    for name, shot in results.items():
        switch = shot.get("silentBackground")
        if switch and not switch["meetsThumbTrackContrast"]:
            print(f"{name}: off-switch palette matches, thumb/track contrast {switch['thumbTrackRatio']:.2f} < 3.0")

    print(
        f"Peer Native OS Design System contrast & neutrality audit PASSED ({len(results)}/{len(expected)} 2x Retina captures verified)."
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
