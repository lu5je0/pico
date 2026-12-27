#!/usr/bin/env bash
# Re-export after changing Android's launcher. The checked-in assets keep
# desktop builds independent of Android tooling and ImageMagick.
set -euo pipefail
cd "$(dirname "$0")/.."
tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT

python3 - "$tmp/panel.svg" >"$tmp/pico.svg" <<'PY'
import sys
from pathlib import Path
from xml.etree import ElementTree as xml

res = Path("android/src/main/res")
a = "{http://schemas.android.com/apk/res/android}"
launcher = xml.parse(res / "drawable/ic_launcher.xml")
mark = launcher.find("foreground").attrib[a + "drawable"].removeprefix("@drawable/")
color = launcher.find("background").attrib[a + "drawable"].removeprefix("@color/")
background = xml.parse(res / "values/styles.xml").find(f"color[@name='{color}']").text
vector = xml.parse(res / f"drawable/{mark}.xml").getroot()
if [vector.get(a + key) for key in ("viewportWidth", "viewportHeight")] != ["108", "108"]:
    raise SystemExit("Expected Android's 108dp adaptive icon viewport")

# Android reserves 18dp on each side for launcher movement. Use the inner
# 72dp for a static rounded tile. Copy each foreground path verbatim.
svg = xml.Element("svg", xmlns="http://www.w3.org/2000/svg",
                  width="1024", height="1024", viewBox="18 18 72 72")
xml.SubElement(svg, "rect", x="18", y="18", width="72", height="72", rx="17", fill=background)
for path in vector:
    if path.tag != "path" or set(path.attrib) != {a + "pathData", a + "fillColor"}:
        raise SystemExit("Unsupported launcher vector node")
    xml.SubElement(svg, "path", d=path.attrib[a + "pathData"], fill=path.attrib[a + "fillColor"])
xml.indent(svg)
print(xml.tostring(svg, encoding="unicode"))

# Use the same paths without the tile in the smaller title bar button.
svg.remove(svg[0])
svg.attrib.update(width="21", height="21", viewBox="23 23 62 62")
Path(sys.argv[1]).write_text(xml.tostring(svg, encoding="unicode") + "\n")
PY
for size in 1024 256; do
    magick -background none "RSVG:$tmp/pico.svg" -resize "${size}x${size}" -strip \
        "PNG32:$tmp/pico-$size.png"
done
install -m644 "$tmp/pico.svg" branding/pico.svg
install -m644 "$tmp/panel.svg" desktop/assets/panel.svg
install -m644 "$tmp/pico-256.png" branding/pico-256.png
install -m644 "$tmp/pico-1024.png" desktop/packaging/pico-1024.png
