#!/usr/bin/env python3
"""Renders the icon's SVGs into the PNGs, cairn.ico and cairn.icns beside this script.

    python -m venv venv && venv/bin/pip install resvg-py==0.5.0 pillow==13.0.0
    venv/bin/python assets/icon/build.py

Below 48 pixels the stones and gaps of cairn.svg blur into each other, so those sizes come from
drawings of their own, made on the pixel grid. The results are committed: neither a build nor
the release workflow runs this.
"""

import io
import struct
from pathlib import Path

import resvg_py
from PIL import Image

HERE = Path(__file__).resolve().parent
PNG_SIZES = [16, 20, 24, 32, 40, 48, 64, 128, 256, 512, 1024]
ICO_SIZES = [16, 20, 24, 32, 40, 48, 64, 128, 256]
# icns type codes, with the pixels each holds. The second column of each pair is @2x.
ICNS_TYPES = [
    (b"ic04", 16), (b"ic11", 32),
    (b"ic05", 32), (b"ic12", 64),
    (b"ic07", 128), (b"ic13", 256),
    (b"ic08", 256), (b"ic14", 512),
    (b"ic09", 512), (b"ic10", 1024),
]  # fmt: skip
# Apple's grid: the shape fills 824 of 1024 pixels, and the Dock's shadow and badges use the rest.
MAC_FILL = 824 / 1024


def render(size: int) -> Image.Image:
    drawing = {16: "cairn-16", 20: "cairn-20", 24: "cairn-24", 32: "cairn-32", 40: "cairn-20"}
    svg = HERE / f"{drawing.get(size, 'cairn')}.svg"
    png = resvg_py.svg_to_bytes(
        svg_path=str(svg), width=size, height=size, skip_system_fonts=True
    )
    return Image.open(io.BytesIO(bytes(png))).convert("RGBA")


def render_mac(size: int) -> Image.Image:
    # An inset 16-pixel tile leaves 13 pixels to draw in, which no drawing survives. At the menu
    # and list sizes the full tile is used.
    if size <= 32:
        return render(size)
    inner = round(size * MAC_FILL / 2) * 2
    canvas = Image.new("RGBA", (size, size))
    canvas.paste(render(inner), ((size - inner) // 2,) * 2)
    return canvas


def png_bytes(image: Image.Image) -> bytes:
    out = io.BytesIO()
    image.save(out, "PNG", optimize=True)
    return out.getvalue()


def argb_bytes(image: Image.Image) -> bytes:
    """What macOS wants for 16 and 32 pixels in an app bundle, where it garbles PNGs. Each channel
    is run-length encoded, and a control byte below 128 means that many bytes, plus one, follow."""
    out = b"ARGB"
    red, green, blue, alpha = image.split()
    for channel in (alpha, red, green, blue):
        data = channel.tobytes()
        for start in range(0, len(data), 128):
            chunk = data[start : start + 128]
            out += bytes([len(chunk) - 1]) + chunk
    return out


def ico(sizes: list[int]) -> bytes:
    """PNG for 256 pixels only: Windows and its resource compiler want bitmaps below that."""
    images = []
    for size in sizes:
        image = render(size)
        if size >= 256:
            images.append(png_bytes(image))
            continue
        pixels = image.transpose(Image.Transpose.FLIP_TOP_BOTTOM).tobytes("raw", "BGRA")
        # The old one-bit mask, all opaque: 32-bit icons use their alpha.
        mask = bytes(((size + 31) // 32) * 4 * size)
        header = struct.pack("<IiiHHIIiiII", 40, size, size * 2, 1, 32, 0, len(pixels), 0, 0, 0, 0)
        images.append(header + pixels + mask)
    directory = struct.pack("<HHH", 0, 1, len(images))
    offset = 6 + 16 * len(images)
    for size, data in zip(sizes, images):
        side = size % 256  # 0 means 256
        directory += struct.pack("<BBBBHHII", side, side, 0, 0, 1, 32, len(data), offset)
        offset += len(data)
    return directory + b"".join(images)


def icns() -> bytes:
    entries = b""
    for code, size in ICNS_TYPES:
        encode = argb_bytes if code in (b"ic04", b"ic05") else png_bytes
        data = encode(render_mac(size))
        entries += code + struct.pack(">I", len(data) + 8) + data
    return b"icns" + struct.pack(">I", len(entries) + 8) + entries


def main() -> None:
    (HERE / "png").mkdir(exist_ok=True)
    for size in PNG_SIZES:
        (HERE / "png" / f"cairn-{size}.png").write_bytes(png_bytes(render(size)))
    (HERE / "cairn.ico").write_bytes(ico(ICO_SIZES))
    (HERE / "cairn.icns").write_bytes(icns())


if __name__ == "__main__":
    main()
