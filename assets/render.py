#!/usr/bin/env python3
"""Render the SVG sources in assets/ to the PNG/ICO files the app embeds.

Needs rsvg-convert (librsvg2-bin) and Pillow. Run from the repository root:
    python3 assets/render.py
Outputs are committed, so building the app does not need these tools.
"""
import subprocess
import tempfile
from pathlib import Path

from PIL import Image, ImageDraw

ROOT = Path(__file__).resolve().parent
OUT_ICON = ROOT / "icon"
OUT_TRAY = ROOT / "tray"
OUT_LOGO = ROOT / "logo"

ICO_SIZES = [16, 20, 24, 32, 40, 48, 64, 128, 256]
TRAY_SIZES = [16, 20, 24, 32, 40, 48]
# State -> status-dot colour (None = no dot). Keep in sync with the app's tray states.
TRAY_STATES = {
    "idle": None,
    "meeting": "#E5383B",
    "muted": "#F59E0B",
    "disconnected": "#8A96A3",
}


def svg_to_png(svg: str, size: int, height: int | None = None) -> Image.Image:
    with tempfile.TemporaryDirectory() as tmp:
        src = Path(tmp) / "in.svg"
        dst = Path(tmp) / "out.png"
        src.write_text(svg, encoding="utf-8")
        args = ["rsvg-convert", "-w", str(size)]
        if height:
            args += ["-h", str(height)]
        subprocess.run(args + ["-o", str(dst), str(src)], check=True)
        return Image.open(dst).convert("RGBA").copy()


def tray_svg(state_colour: str | None) -> str:
    svg = (OUT_TRAY / "tray.svg").read_text(encoding="utf-8")
    if state_colour is None:
        start = svg.index('<g id="status">')
        end = svg.index("</g>", start) + len("</g>")
        return svg[:start] + svg[end:]
    return svg.replace("STATUS", state_colour)


def main() -> None:
    app_svg = (OUT_ICON / "app.svg").read_text(encoding="utf-8")
    # Small sizes use the pixel-tuned tray glyph without dot; large sizes the detailed icon.
    small_svg = tray_svg(None)
    frames = [svg_to_png(small_svg if s <= 32 else app_svg, s) for s in ICO_SIZES]
    frames[-1].save(OUT_ICON / "app.ico", sizes=[(s, s) for s in ICO_SIZES],
                    append_images=frames[:-1])
    frames[-1].save(OUT_ICON / "app-256.png")
    svg_to_png(app_svg, 512).save(OUT_ICON / "app-512.png")

    for state, colour in TRAY_STATES.items():
        svg = tray_svg(colour)
        imgs = [svg_to_png(svg, s) for s in TRAY_SIZES]
        imgs[-1].save(OUT_TRAY / f"tray-{state}.ico", sizes=[(s, s) for s in TRAY_SIZES],
                      append_images=imgs[:-1])
        imgs[TRAY_SIZES.index(32)].save(OUT_TRAY / f"tray-{state}-32.png")

    logo_svg = (OUT_LOGO / "logo.svg").read_text(encoding="utf-8")
    svg_to_png(logo_svg, 2260).save(OUT_LOGO / "logo.png")

    # Preview sheet (not committed): tray states at real sizes on light and dark taskbars.
    sheet = Image.new("RGBA", (900, 520), "#FFFFFF")
    draw = ImageDraw.Draw(sheet)
    sheet.alpha_composite(svg_to_png(logo_svg, 700), (20, 10))
    for row, bg in enumerate(["#F3F3F3", "#202020"]):
        y0 = 230 + row * 140
        draw.rectangle([0, y0, 900, y0 + 120], fill=bg)
        x = 20
        for state, colour in TRAY_STATES.items():
            for s in (16, 24, 32):
                sheet.alpha_composite(svg_to_png(tray_svg(colour), s), (x, y0 + 60 - s // 2))
                x += s + 14
            x += 40
    sheet.alpha_composite(svg_to_png(app_svg, 128), (750, 40))
    sheet.save(ROOT.parent / "target-preview.png")


if __name__ == "__main__":
    main()
