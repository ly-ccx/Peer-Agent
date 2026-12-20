#!/usr/bin/env python3
"""Rasterize Frost TestBackend cells and the real settled PTY frame.

Requires Pillow and pyte. Use a mono font with box drawing and a CJK font,
for example Menlo and Hiragino Sans GB. Face indices can select bold TTC faces.
"""
import argparse
from functools import lru_cache
from dataclasses import dataclass
from pathlib import Path
import subprocess

from PIL import Image, ImageDraw, ImageFont
import pyte
from wcwidth import wcswidth


@dataclass
class Cell:
    text: str
    fg: str
    bg: str
    bold: bool


def backend_frames(root):
    result = subprocess.run([
        "cargo", "test", "--locked", "-p", "peer-tui", "--test", "frost",
        "capture_frames", "--", "--ignored", "--nocapture",
    ], cwd=root, check=True, stdout=subprocess.PIPE, text=True)
    frames = []
    for line in result.stdout.splitlines():
        if line.startswith("FRAME\t"):
            _, name, width, height = line.split("\t")
            frames.append((name, int(width), int(height), []))
        elif line.startswith("CELL\t"):
            _, fg, bg, bold, symbol = line.split("\t")
            frames[-1][3].append(Cell(bytes.fromhex(symbol).decode(), fg, bg, bold == "1"))
    return frames


def pty_frame(path):
    width, height = 120, 34
    screen = pyte.Screen(width, height)
    pyte.ByteStream(screen).feed(path.read_bytes())
    text = "\n".join(
        "".join(screen.buffer[y][x].data for x in range(width)) for y in range(height)
    )
    assert "已决定" in text and "Needs You · 快捷决策" not in text, text
    cells = []
    for y in range(height):
        for x in range(width):
            cell = screen.buffer[y][x]
            fg = "eceef2" if cell.fg == "default" else cell.fg
            bg = "141417" if cell.bg == "default" else cell.bg
            cells.append(Cell(cell.data, fg, bg, cell.bold))
    return ("03-dark-std-120-matter-settled", width, height, cells)


def rasterize(frame, output, fonts):
    name, cols, rows, cells = frame
    assert len(cells) == cols * rows, name
    mono, mono_bold, cjk, cjk_bold, symbols, emoji = fonts
    cw, ch = round(mono.getlength("M")), 53
    baseline = 39
    image = Image.new("RGB", (cols * cw, rows * ch))
    draw = ImageDraw.Draw(image)
    placements = []
    for y in range(rows):
        x = 0
        while x < cols:
            cell = cells[y * cols + x]
            cell_width = min(cols - x, max(1, wcswidth(cell.text)))
            left, top = x * cw, y * ch
            draw.rectangle((left, top, left + cell_width * cw - 1, top + ch - 1), fill="#" + cell.bg)
            if cell.text.strip():
                placements.append((left, top, cell_width, cell))
            x += cell_width
    @lru_cache
    def glyph_face(text, width, bold):
        face = (cjk_bold if bold else cjk) if width > 1 else (mono_bold if bold else mono)
        for candidate in (face, symbols, cjk):
            if candidate is not None and bytes(candidate.getmask(text)) != bytes(candidate.getmask("\U0010ffff")):
                return candidate
        return face

    for left, top, width, cell in placements:
        if cell.text == "🐱" and emoji is not None:
            draw.text((left, top + 6), cell.text, font=emoji, embedded_color=True)
            continue
        face = glyph_face(cell.text, width, cell.bold)
        draw.text((left, top + baseline), cell.text, fill="#" + cell.fg, font=face, anchor="ls")
    destination = output / f"{name}.png"
    image.save(destination)
    return destination


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--settled-pty", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--mono", default="/System/Library/Fonts/Menlo.ttc")
    parser.add_argument("--mono-bold-index", type=int, default=1)
    parser.add_argument("--cjk", default="/System/Library/Fonts/Hiragino Sans GB.ttc")
    parser.add_argument("--cjk-bold-index", type=int, default=1)
    parser.add_argument("--symbols", default="/System/Library/Fonts/Apple Symbols.ttf")
    parser.add_argument("--emoji", default="/System/Library/Fonts/Apple Color Emoji.ttc")
    args = parser.parse_args()
    root = Path(__file__).resolve().parents[2]
    fonts = (
        ImageFont.truetype(args.mono, 40),
        ImageFont.truetype(args.mono, 40, index=args.mono_bold_index),
        ImageFont.truetype(args.cjk, 38),
        ImageFont.truetype(args.cjk, 38, index=args.cjk_bold_index),
        ImageFont.truetype(args.symbols, 40) if Path(args.symbols).exists() else None,
        ImageFont.truetype(args.emoji, 40) if Path(args.emoji).exists() else None,
    )
    args.output.mkdir(parents=True, exist_ok=True)
    for frame in sorted(backend_frames(root) + [pty_frame(args.settled_pty)]):
        print(rasterize(frame, args.output, fonts))


if __name__ == "__main__":
    main()
