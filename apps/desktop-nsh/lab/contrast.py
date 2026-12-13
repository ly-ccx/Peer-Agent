"""Audit real glyph cores and row fills, including antialiased AppKit captures."""

from collections import Counter
from io import BytesIO
from pathlib import Path
from PIL import Image, ImageCms
import json
import sys

root = Path(sys.argv[1])


def load(name, prefix="shot-"):
    im = Image.open(root / (prefix + name + ".png"))
    assert im.width >= 1280 and im.width * 860 == im.height * 1280, im.size
    profile = "untagged, treated as sRGB"
    if "icc_profile" in im.info:
        icc = ImageCms.ImageCmsProfile(BytesIO(im.info["icc_profile"]))
        profile = ImageCms.getProfileName(icc).strip()
        im = ImageCms.profileToProfile(
            im, icc, ImageCms.createProfile("sRGB"), outputMode="RGB"
        )
    return im.convert("RGB"), profile


def region(im, box):
    # Coordinates refer to the 2x design. Never resample actual glyph pixels.
    bounds = tuple(round(c * scale) for c, scale in zip(
        box, (im.width / 2560, im.height / 1720) * 2
    ))
    return Counter(im.crop(bounds).getdata())


def sample(colors, target, minimum, tolerance=4, rows=None):
    rgb = bytes.fromhex(target)
    hits = [
        (n, value) for value, n in colors.items()
        if max(abs(x - y) for x, y in zip(value, rgb)) <= tolerance
    ]
    count = sum(n for n, _ in hits)
    assert count >= minimum, (target, count, minimum, tolerance)
    if rows:
        # On a 1x display, even a 2x bitmap can have antialiased glyph
        # interiors. Test the LOWEST contrast of all matched real pixels,
        # never the palette value or a reconstructed foreground.
        ratios, value = min(
            ((contrast(value, rows), value) for _, value in hits),
            key=lambda pair: min(pair[0]),
        )
        assert min(ratios) >= 4.5, (target, value, ratios)
    else:
        _, value = max(hits)
    result = dict(target=target, sample=bytes(value).hex(), pixels=colors[value],
                  matchedPixels=count, channelTolerance=tolerance)
    if rows:
        result["ratios"] = [round(v, 4) for v in ratios]
    return result


def contrast(value, rows):
    a = lum(value)
    return [(max(a, b) + 0.05) / (min(a, b) + 0.05) for b in rows]


def lum(sample):
    def linear(c):
        v = c / 255
        return v / 12.92 if v <= 0.04045 else ((v + 0.055) / 1.055) ** 2.4

    return sum(
        linear(c) * w
        for c, w in zip(sample, (0.2126, 0.7152, 0.0722))
    )


# DiffView starts in plain text, then highlights visible rows asynchronously.
# A missing keyword is a pending frame only during capture. The independent
# final audit below checks every role and fails on any missing sample.
if len(sys.argv) == 4 and sys.argv[2] == "--ready":
    theme = sys.argv[3]
    diff, _ = load(theme + "-diff-fixed")
    keyword = bytes.fromhex({"paper": "6639ba", "obsidian": "c9a4ff"}[theme])
    counts = [
        sum(n for color, n in region(diff, box).items()
            if max(abs(x - y) for x, y in zip(color, keyword)) <= 6)
        for box in [(675, 475, 1300, 920), (675, 1040, 1300, 1660)]
    ]
    print(theme, "highlight pixels by file", counts)
    sys.exit(0 if min(counts) > 0 else 3)


result = {}
for theme, bg, fg, ring in [
    (
        "paper",
        "f5f5f5 e6f4e9 fcebeb",
        "156f39 b3261e 6639ba 525860 0550ae 0f6258 8a4500 282825",
        "888a8a",
    ),
    (
        "obsidian",
        "1e2022 2a3a30 3d292c",
        "6cd490 f094a4 c9a4ff a8b0b9 8bc4ff 9fd68a f5b27a f2f1ee",
        "95979b",
    ),
]:
    diff, profile = load(theme + "-diff-fixed")
    colors = region(diff, (560, 370, 2480, 1660))
    rows = [sample(colors, c, 10000) for c in bg.split()]
    backgrounds = [lum(bytes.fromhex(row["sample"])) for row in rows]
    tokens = {}
    for role, c in zip(
        "added removed keyword comment function string number body lineNumber addedStat removedStat".split(),
        fg.split() + [fg.split()[3]] + fg.split()[:2],
    ):
        if role in ("addedStat", "removedStat"):
            # Only the digits in the first two file headers, excluding
            # the full-coverage green/red bars down the left margin.
            headers = [
                sample(region(diff, box), c, 2, 12, backgrounds)
                for box in [(2270, 370, 2480, 470), (2270, 930, 2480, 1020)]
            ]
            token = dict(min(headers, key=lambda h: min(h["ratios"])), headers=headers)
        else:
            area = region(diff, (560, 540, 755, 1660)) if role == "lineNumber" else colors
            token = sample(area, c, 10, 6, backgrounds)
        tokens[role] = token
    focus, focus_profile = load(theme + "-focus")
    assert focus.size == diff.size and focus_profile == profile
    blue = sum(
        n
        for (r, g, b), n in Counter(focus.getdata()).items()
        if b - r > 48 and b - g > 24 and b > 130
    )
    assert blue == 0, blue
    result[theme] = dict(
        dimensions=diff.size,
        sourceProfile=profile,
        rows=rows,
        tokens=tokens,
        blueFocusPixels=blue,
        ring=sample(region(focus, (460, 210, 830, 725)), ring, 1000),
    )
(root / "contrast-audit.json").write_text(json.dumps(result, indent=2) + "\n")

if sys.argv[2:] == ["--stage1"]:
    for theme, ink, soft, paper, wash, menu in [
        ("paper", "282825", "62625f", "ffffff", "f3f3f0", "eaeae6"),
        ("obsidian", "f2f1ee", "aaa9a5", "222224", "303033", "39393c"),
    ]:
        shots = {}
        for page in ["chat-paged", "engine-picker", "approval-handoff"]:
            image, profile = load(f"s1-{theme}-{page}", prefix="")
            assert image.size == (2560, 1720)
            colors = region(image, (540, 60, 2500, 1670))
            palette = [paper, wash] + ([menu] if page == "engine-picker" else [])
            surfaces = [sample(colors, fill, 3000) for fill in palette]
            backgrounds = [lum(bytes.fromhex(row["sample"])) for row in surfaces]
            shots[page] = dict(
                profile=profile, surfaces=surfaces,
                body=sample(colors, ink, 30, 4, backgrounds),
                secondary=sample(colors, soft, 10, 4, backgrounds),
            )
        result[theme]["companion"] = shots
    (root / "s1-contrast.json").write_text(json.dumps(result, indent=2) + "\n")

if sys.argv[2:] == ["--stage2"]:
    for theme, ink, soft, paper, wash, added, tokens in [
        ("paper", "282825", "62625f", "ffffff", "f3f3f0", "e6f4e9",
         "6639ba 0550ae 8a4500 525860 282825"),
        ("obsidian", "f2f1ee", "aaa9a5", "222224", "303033", "2a3a30",
         "c9a4ff 8bc4ff f5b27a a8b0b9 f2f1ee"),
    ]:
        shots = {}
        for page in ["usage-real", "runtime-settings", "matter-diff-gate"]:
            image, profile = load(f"s2-{theme}-{page}", prefix="")
            assert image.size == (2560, 1720)
            box = {
                "usage-real": (460, 210, 2100, 1510),
                "runtime-settings": (540, 160, 2500, 1650),
                "matter-diff-gate": (530, 110, 1530, 1640),
            }[page]
            colors = region(image, box)
            surfaces = [sample(colors, fill, 3000) for fill in (paper, wash)]
            backgrounds = [lum(bytes.fromhex(row["sample"])) for row in surfaces]
            blue = sum(n for (r, g, b), n in colors.items()
                       if b - r > 48 and b - g > 24 and b > 130)
            assert blue == 0, (page, blue)
            shots[page] = dict(
                profile=profile, surfaces=surfaces, blueFocusPixels=blue,
                body=sample(colors, ink, 30, 4, backgrounds),
                secondary=sample(colors, soft, 10, 4, backgrounds),
            )
            if page == "matter-diff-gate":
                patch = region(image, (1640, 835, 2480, 1620))
                bg_row = sample(patch, added, 30000)
                bg = lum(bytes.fromhex(bg_row["sample"]))
                syntax = [sample(patch, c, 10, 5, [bg]) for c in tokens.split()]
                minimum = min(row["ratios"][0] for row in syntax)
                assert minimum >= 5, (theme, minimum)
                shots[page].update(diffTokens=syntax, minDiffRatio=minimum)
        result[theme]["s2"] = shots
    (root / "s2-contrast.json").write_text(json.dumps(result, indent=2) + "\n")

if sys.argv[2:] == ["--stage3"]:
    audit = root / "s3-a11y-audit.json"
    evidence = json.loads(audit.read_text())
    evidence["contrast"] = {}
    for theme, ink, soft, paper, wash in [
        ("paper", "282825", "62625f", "ffffff", "f3f3f0"),
        ("obsidian", "f2f1ee", "aaa9a5", "222224", "303033"),
    ]:
        im, profile = load(f"s3-{theme}-companion-beta", prefix="")
        colors = region(im, (540, 60, 2500, 1670))
        surfaces = [sample(colors, fill, 3000) for fill in (paper, wash)]
        backgrounds = [lum(bytes.fromhex(row["sample"])) for row in surfaces]
        focus, _ = load(f"s3-{theme}-focus", prefix="")
        overlay = region(focus, (460, 210, 2100, 1510))
        blue = sum(n for (r, g, b), n in overlay.items()
                   if b - r > 48 and b - g > 24 and b > 130)
        assert blue == 0, (theme, blue)
        evidence["contrast"][theme] = dict(
            profile=profile, surfaces=surfaces,
            body=sample(colors, ink, 30, 4, backgrounds),
            secondary=sample(colors, soft, 10, 4, backgrounds),
            blueFocusPixels=blue,
            focusCapture="s3-" + theme + "-focus.png",
        )
    audit.write_text(json.dumps(evidence, indent=2, ensure_ascii=False) + "\n")
