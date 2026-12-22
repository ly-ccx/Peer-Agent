"""Verify actual 2x AppKit pixels from PEER_NSH_CAPTURE_SUITE=composer."""
from io import BytesIO
import json
from pathlib import Path
import sys
from PIL import Image, ImageCms

def load(root, file):
    with Image.open(root / f"{file}-2x.png") as frame:
        assert frame.size == (2560, 1720), frame.size
        # AppKit embeds the display profile. Compare the fixture in sRGB.
        icc = frame.info.get("icc_profile")
        if icc:
            return ImageCms.profileToProfile(
                frame, ImageCms.ImageCmsProfile(BytesIO(icc)),
                ImageCms.createProfile("sRGB"), outputMode="RGB")
        return frame.convert("RGB")

def check_pair(frame, y, left, right):
    actual = []
    for x, expected in [(left, (229, 57, 53)), (right, (30, 136, 229))]:
        pixels = frame.crop((x - 6, y - 6, x + 6, y + 6))
        for color in pixels.getdata():
            assert all(abs(a-b) <= 3 for a,b in zip(color, expected)), (x,y,color,expected)
        actual.append({"xy": [x,y], "rgb": frame.getpixel((x,y))})
    return actual

def check(root):
    report = json.loads((root / "capture-report.json").read_text())
    assert report["activationPolicy"] == "Prohibited"
    assert report["connected"] and report["ready"]
    assert not any(report[k] for k in ("windowVisible","windowFocused","appActive"))
    result = {}
    for theme in ("paper", "obsidian"):
        frame = load(root, f"images-{theme}")
        preview = load(root, f"preview-{theme}")
        close = preview.crop((2485, 45, 2515, 75)).convert("L")
        low, high = close.getextrema()
        assert high - low >= 80, (theme, low, high)
        result[theme] = {
            "composerBitmap60": check_pair(frame, 1432, 620, 676),
            "composerPath60": check_pair(frame, 1432, 749, 808),
            "bubbleBitmap112": check_pair(frame, 1101, 1341, 1450),
            "bubblePath112": check_pair(frame, 1101, 1581, 1699),
            "lightbox": check_pair(preview, 860, 700, 1860),
            "closeGlyphLumaRange": [low, high],
        }
    return result

if __name__ == "__main__":
    print(json.dumps(check(Path(sys.argv[1])), indent=2))
