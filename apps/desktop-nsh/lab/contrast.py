"""Audit opaque glyph interiors and actual row fills in AppKit backing PNGs."""

from collections import Counter
from io import BytesIO
from pathlib import Path
from PIL import Image, ImageCms
import json
import sys

root = Path(sys.argv[1])


def load(name):
    im = Image.open(root / ("shot-" + name + ".png"))
    assert im.size == (2560, 1720)
    if "icc_profile" in im.info:
        icc = ImageCms.ImageCmsProfile(BytesIO(im.info["icc_profile"]))
        return ImageCms.profileToProfile(
            im, icc, ImageCms.createProfile("sRGB"), outputMode="RGB"
        )
    return im.convert("RGB")


def sample(colors, target, minimum):
    rgb = bytes.fromhex(target)
    count, value = max(
        (n, c)
        for c, n in colors.items()
        if max(abs(x - y) for x, y in zip(c, rgb)) <= 4
    )
    assert count >= minimum, (target, count)
    return {"target": target, "sample": bytes(value).hex(), "pixels": count}


def lum(sample):
    def linear(c):
        v = c / 255
        return v / 12.92 if v <= 0.04045 else ((v + 0.055) / 1.055) ** 2.4

    return sum(
        linear(c) * w
        for c, w in zip(bytes.fromhex(sample["sample"]), (0.2126, 0.7152, 0.0722))
    )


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
    diff = load(theme + "-diff-fixed")
    colors = Counter(diff.crop((560, 370, 2480, 1660)).getdata())
    rows = [sample(colors, c, 10000) for c in bg.split()]
    tokens = {}
    for role, c in zip(
        "added removed keyword comment function string number body lineNumber addedStat removedStat".split(),
        fg.split() + [fg.split()[3]] + fg.split()[:2],
    ):
        region = {
            "lineNumber": (560, 540, 755, 1660),
            "addedStat": (560, 370, 2480, 470),
            "removedStat": (560, 370, 2480, 470),
        }.get(role)
        token = sample(
            Counter(diff.crop(region).getdata()) if region else colors, c, 10
        )
        a = lum(token)
        token["ratios"] = [
            round((max(a, lum(b)) + 0.05) / (min(a, lum(b)) + 0.05), 4) for b in rows
        ]
        assert min(token["ratios"]) >= 4.5, token
        tokens[role] = token
    focus = load(theme + "-focus")
    blue = sum(
        n
        for (r, g, b), n in Counter(focus.getdata()).items()
        if b - r > 48 and b - g > 24 and b > 130
    )
    assert blue == 0, blue
    result[theme] = dict(
        rows=rows,
        tokens=tokens,
        blueFocusPixels=blue,
        ring=sample(Counter(focus.crop((460, 210, 830, 725)).getdata()), ring, 1000),
    )
(root / "contrast-audit.json").write_text(json.dumps(result, indent=2) + "\n")
