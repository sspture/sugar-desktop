"""Create the original Sugar S mark using only the Python standard library."""

import struct
from pathlib import Path
import zlib

APP = Path(__file__).resolve().parents[1] / "apps/sugar-desktop"
GLYPH = (
    "01111",
    "11000",
    "11000",
    "01110",
    "00011",
    "00011",
    "11110",
)
SIDE = 64


def chunk(name, data):
    body = name + data
    return struct.pack(">I", len(data)) + body + struct.pack(">I", zlib.crc32(body))


def pixel(x, y):
    # Keep a transparent margin and rounded corners inside the icon's square.
    nearest_x = max(14, min(49, x))
    nearest_y = max(14, min(49, y))
    if (x - nearest_x) ** 2 + (y - nearest_y) ** 2 > 10**2:
        return bytes(4)
    col, row = (x - 19) // 5, (y - 14) // 5
    if 0 <= col < 5 and 0 <= row < 7 and GLYPH[row][col] == "1":
        return bytes((251, 245, 231, 255))
    return bytes((44, 81, 76, 255))


def main():
    pixel_rows = b"".join(b"\0" + b"".join(pixel(x, y) for x in range(SIDE)) for y in range(SIDE))
    png = (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", struct.pack(">IIBBBBB", SIDE, SIDE, 8, 6, 0, 0, 0))
        + chunk(b"IDAT", zlib.compress(pixel_rows))
        + chunk(b"IEND", b"")
    )
    ico = struct.pack("<HHHBBBBHHII", 0, 1, 1, SIDE, SIDE, 0, 0, 1, 32, len(png), 22) + png
    (APP / "icons").mkdir(exist_ok=True)
    (APP / "icons/icon.ico").write_bytes(ico)
    (APP / "icons/icon.png").write_bytes(png)
    (APP / "ui/app-icon.png").write_bytes(png)


if __name__ == "__main__":
    main()
