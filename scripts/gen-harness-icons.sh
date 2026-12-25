#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
SRC="$ROOT/vendor/t3code/apps/mobile-nitro/src/features/modelPicker/icons"
OUT="$ROOT/assets/harness-icons"

[ -d "$SRC" ] || { echo "Missing $SRC — run scripts/upstream.sh setup first" >&2; exit 1; }
command -v rsvg-convert >/dev/null || { echo "Missing rsvg-convert" >&2; exit 1; }
command -v magick >/dev/null || { echo "Missing magick (ImageMagick 7)" >&2; exit 1; }

mkdir -p "$OUT"
rm -f "$OUT"/*.png

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

render_svg() {
  local in_svg="$1"
  local out_png="$2"
  local raw_png="$TMP/raw.png"
  # Render high-res preserving aspect ratio inside 56x56, then center on a 64x64 transparent canvas.
  rsvg-convert --keep-aspect-ratio --width=56 --height=56 "$in_svg" -o "$raw_png"
  magick "$raw_png" -background none -gravity center -extent 64x64 -strip "PNG32:$out_png"
}

for driver in claudeAgent codex cursor pi opencode kiro muse fx acpRegistry; do
  for scheme in dark light; do
    src_svg="$SRC/${driver}-${scheme}.svg"
    if [[ -f "$src_svg" ]]; then
      render_svg "$src_svg" "$OUT/${driver}-${scheme}.png"
    fi
  done
done

# Antigravity ships as a 128x128 RGBA PNG; resize with the same 56x56-in-64x64 framing.
magick "$SRC/antigravity.png" -resize 56x56 -background none -gravity center -extent 64x64 -strip "PNG32:$OUT/antigravity.png"

ls -lh "$OUT"
