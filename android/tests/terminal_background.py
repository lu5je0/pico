"""Pixel regression check for TerminalView on a phone or emulator.

Run this file without arguments in an SSH shell of at least 32x12 cells.
Capture 'adb exec-out screencap -p > grid.png' from the host, then run
'python3 android/tests/terminal_background.py grid.png'. Repeat at a different
font size and with a wider desktop session attached to the phone in preview.
Use the original PNG, with no resampling, compression to JPEG or overlays.
"""

from pathlib import Path
import subprocess
import sys

GREEN = bytes((54, 81, 59))
RED = bytes((91, 48, 43))


def fixture():
    def block(rgb):
        color = ";".join(map(str, rgb))
        return f"\033[48;2;{color}m" + " " * 14

    row = block(GREEN) + block(RED) + "\033[0m"
    return "\033[2J" + "".join(f"\033[{y};2H{row}" for y in range(2, 10)) + "\033[10;1H"


def check(path):
    # ImageMagick decodes the screenshot at native resolution.
    image = subprocess.check_output(["magick", str(path), "-depth", "8", "ppm:-"])
    fmt, dims, depth, pixels = image.split(b"\n", 3)
    width, height = map(int, dims.split())
    if fmt != b"P6" or depth != b"255" or len(pixels) != width * height * 3:
        raise ValueError("Expected an 8-bit RGB screenshot")
    spans = []
    for y in range(height):
        line = pixels[y * width * 3:(y + 1) * width * 3]
        start = line.find(GREEN * 2)
        end = line.rfind(RED * 2) + 6
        if start < 0 or end <= start:
            continue
        mid = line.find(RED, start)
        if min(mid - start, end - mid) < 14 * 3 or any(x % 3 for x in (start, mid, end)):
            raise ValueError(f"Unexpected cell boundaries at y={y}")
        if line[start:mid] != GREEN * ((mid - start) // 3) or line[mid:end] != RED * ((end - mid) // 3):
            raise ValueError(f"Gap or blended background at y={y}")
        spans.append((y, start // 3, mid // 3, end // 3))
    if len(spans) < 8:
        raise ValueError("No solid green/red fixture was found")
    top, left, split, right = spans[0]
    for i, span in enumerate(spans):
        if span != (top + i, left, split, right):
            raise ValueError(f"Broken row or inconsistent horizontal boundaries at y={top+i}")
    print(f"OK: {right-left}x{len(spans)} contiguous pixels at ({left}, {top}), split at x={split}")


if __name__ == "__main__":
    if len(sys.argv) == 1:
        sys.stdout.write(fixture())
    else:
        for filename in sys.argv[1:]:
            check(Path(filename))
