#!/usr/bin/env python3
"""Build the macOS drag-to-install disk image with a laid-out Finder window.

    python packaging/macos/dmg.py [--name NAME] PAYLOAD OUTPUT.dmg

PAYLOAD is an .app bundle or a folder holding exactly one; anything else in
the folder (READMEs, licences) is left out of the image. The image holds only
the app, renamed NAME.app, and an Applications link, over a background drawn
here at 1x and 2x.

NAME defaults to the PRODUCT_NAME environment variable, else BlazeFast. It names
the volume, the app in the image and the background's line of text.

Needs dmgbuild and Pillow, which a virtual environment can provide:

    python3 -m venv ~/.cache/blazefast-dmg-venv
    ~/.cache/blazefast-dmg-venv/bin/pip install dmgbuild Pillow

dmgbuild writes the Finder layout (.DS_Store) itself, so this runs headless and
never scripts Finder. Scratch files go beside OUTPUT, not in the system's
temporary folder: the writable image is the size of the app.
"""

import argparse
import os
import plistlib
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

WIDTH, HEIGHT = 640, 400
ICON_SIZE = 128
ICON_Y = 172
LABEL_SIZE = 13
# Finder draws icon labels in the system appearance's text colour, black in
# Light mode, whatever the background. A plate of middle luminance under each
# label keeps black and white text both near 4.5:1.
PLATE = (100, 124, 117)
APP_X, APPLICATIONS_X = 170, 470

INK = (11, 14, 13)
TOP = (24, 31, 29)
ACCENT = (0, 168, 132)
HIGHLIGHT = (62, 211, 176)
FONT = "/System/Library/Fonts/SFNS.ttf"


def find_app(payload: Path) -> Path:
    if payload.suffix == ".app":
        return payload
    apps = sorted(payload.glob("*.app"))
    if len(apps) != 1:
        sys.exit(f"expected exactly one .app in {payload}, found {len(apps)}")
    return apps[0]


def volume_icon(app: Path) -> Path:
    with open(app / "Contents/Info.plist", "rb") as source:
        name = plistlib.load(source).get("CFBundleIconFile", "")
    if not name:
        sys.exit(f"{app} names no CFBundleIconFile")
    if not name.endswith(".icns"):
        name += ".icns"
    icon = app / "Contents/Resources" / name
    if not icon.is_file():
        sys.exit(f"missing app icon {icon}")
    return icon


def font(size: float, weight: int):
    from PIL import ImageFont

    face = ImageFont.truetype(FONT, round(size))
    try:
        axes = face.get_variation_axes()
        face.set_variation_by_axes(
            [weight if axis["name"] in (b"Weight", "Weight") else axis["default"] for axis in axes]
        )
    except OSError:
        pass
    return face


def glow(size, centre, radius, colour, strength):
    from PIL import Image, ImageDraw, ImageFilter

    # Blur a small ellipse and scale it up: a soft falloff with no edges.
    shrink = 8
    small = Image.new("L", (size[0] // shrink, size[1] // shrink), 0)
    cx, cy = centre[0] / shrink, centre[1] / shrink
    rx, ry = radius[0] / shrink / 2, radius[1] / shrink / 2
    ImageDraw.Draw(small).ellipse([cx - rx, cy - ry, cx + rx, cy + ry], fill=round(255 * strength))
    small = small.filter(ImageFilter.GaussianBlur(max(rx, ry) * 0.8))
    return Image.new("RGB", size, colour), small.resize(size, Image.BICUBIC)


def background(scale: int, name: str, path: Path) -> None:
    from PIL import Image, ImageChops, ImageDraw

    size = (WIDTH * scale, HEIGHT * scale)
    vertical = Image.linear_gradient("L").resize(size, Image.BICUBIC)
    image = Image.composite(Image.new("RGB", size, INK), Image.new("RGB", size, TOP), vertical)

    def s(value):
        return round(value * scale)

    middle = (APP_X + APPLICATIONS_X) // 2
    for centre, radius, colour, strength in (
        ((s(middle), s(ICON_Y)), (s(330), s(190)), ACCENT, 0.16),
        ((s(APP_X), s(ICON_Y)), (s(120), s(120)), ACCENT, 0.12),
    ):
        colour_layer, mask = glow(size, centre, radius, colour, strength)
        image = Image.composite(colour_layer, image, mask)

    # Supersample the arrow: Pillow draws lines without antialiasing.
    over = 4
    big = (size[0] * over, size[1] * over)
    arrow = Image.new("L", big, 0)
    draw = ImageDraw.Draw(arrow)

    def b(value):
        return round(value * scale * over)

    start, end, y = APP_X + 96, APPLICATIONS_X - 96, ICON_Y
    stroke = b(3)
    draw.line([(b(start), b(y)), (b(end), b(y))], fill=255, width=stroke)
    head = 11
    for dy in (-head, head):
        draw.line([(b(end - head), b(y + dy)), (b(end), b(y))], fill=255, width=stroke)
    for x, yy in ((start, y), (end, y), (end - head, y - head), (end - head, y + head)):
        r = stroke // 2
        draw.ellipse([b(x) - r, b(yy) - r, b(x) + r, b(yy) + r], fill=255)
    fade = Image.linear_gradient("L").rotate(90)
    fade = fade.resize((b(end - start) + stroke, big[1]), Image.BICUBIC)
    ramp = Image.new("L", big, 0)
    ramp.paste(fade.point(lambda value: round(40 + value * 215 / 255)), (b(start) - stroke // 2, 0))
    ramp.paste(255, (b(end) + stroke // 2, 0, big[0], big[1]))
    arrow = ImageChops.multiply(arrow, ramp).resize(size, Image.LANCZOS)
    image = Image.composite(Image.new("RGB", size, HIGHLIGHT), image, arrow)

    plates = Image.new("L", size, 0)
    draw = ImageDraw.Draw(plates)
    label = font(s(LABEL_SIZE), 400)
    # Finder shows "NAME.app" when "Show all filename extensions" is on.
    for x, words in ((APP_X, f"{name}.app"), (APPLICATIONS_X, "Applications")):
        half = label.getlength(words) / 2 + s(10)
        top = s(ICON_Y + ICON_SIZE / 2 + 2)
        draw.rounded_rectangle(
            [s(x) - half, top, s(x) + half, top + s(21)], radius=s(10.5), fill=255
        )
    image = Image.composite(Image.new("RGB", size, PLATE), image, plates)

    text = Image.new("L", size, 0)
    draw = ImageDraw.Draw(text)
    line = f"Drag {name} to Applications to install"
    draw.text((size[0] / 2, s(306)), line, font=font(s(14), 500), fill=150, anchor="mm")
    image = Image.composite(Image.new("RGB", size, (236, 244, 241)), image, text)

    # Fine noise keeps the gradients from banding.
    noise = Image.effect_noise(size, 6).convert("RGB")
    image = Image.blend(image, ImageChops.add(image, noise, 1, -128), 0.5)
    image.save(path, dpi=(72 * scale, 72 * scale))


def build(name: str, app: Path, output: Path, work: Path) -> None:
    import dmgbuild

    art = work / "background"
    art.mkdir()
    background(1, name, art / "background.png")
    background(2, name, art / "background@2x.png")

    # Finder counts the title bar inside the window's bounds.
    title_bar = 28
    left_x = 200
    settings = {
        "format": "UDZO",
        "filesystem": "HFS+",
        "files": [(str(app), f"{name}.app")],
        "symlinks": {"Applications": "/Applications"},
        "icon": str(volume_icon(app)),
        "background": str(art / "background.png"),
        "window_rect": ((left_x, 120), (WIDTH, HEIGHT + title_bar)),
        "default_view": "icon-view",
        "show_status_bar": False,
        "show_tab_view": False,
        "show_toolbar": False,
        "show_pathbar": False,
        "show_sidebar": False,
        "show_icon_preview": False,
        "show_item_info": False,
        "arrange_by": None,
        "icon_size": ICON_SIZE,
        "text_size": LABEL_SIZE,
        "label_pos": "bottom",
        "icon_locations": {
            f"{name}.app": (APP_X, ICON_Y),
            "Applications": (APPLICATIONS_X, ICON_Y),
        },
        "include_list_view_settings": False,
    }
    dmgbuild.build_dmg(str(output), name, settings=settings)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--name", default=os.environ.get("PRODUCT_NAME") or "BlazeFast")
    parser.add_argument("payload", type=Path)
    parser.add_argument("output", type=Path)
    arguments = parser.parse_args()

    name = arguments.name.strip()
    if not name or "/" in name or ":" in name:
        sys.exit(f"unusable product name {arguments.name!r}")
    output = arguments.output.resolve()
    if output.exists():
        sys.exit(f"output already exists: {output}")
    app = find_app(arguments.payload.resolve())
    output.parent.mkdir(parents=True, exist_ok=True)

    work = Path(tempfile.mkdtemp(prefix=".dmg-work-", dir=output.parent))
    tempfile.tempdir = str(work)
    try:
        build(name, app, output, work)
    finally:
        tempfile.tempdir = None
        shutil.rmtree(work, ignore_errors=True)
    if subprocess.run(["hdiutil", "verify", str(output)]).returncode:
        sys.exit("DMG verification failed")
    print(output)


if __name__ == "__main__":
    main()
