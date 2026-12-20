#!/bin/sh
# Record a real UEFI boot and render it as the README's animated boot capture,
# using the HexGuard palette and a square terminal header.
# Needs qemu, asciinema's agg and ffmpeg.
#
# Usage: scripts/brand/boot_gif.sh [out.gif]   (after `cargo xtask iso`)
set -eu
out=${1:-docs/assets/boot.gif}
tmp=build/boot-gif
mkdir -p "$tmp"

# The brand palette as an agg theme: bg, fg, then ANSI 0 to 15.
theme() {
    echo "$1,ede9e1,000000,f2555a,4cc38a,f2b33d,ff5a1f,4d4840,5aa9f0,ede9e1,a39c90,f2555a,4cc38a,f2b33d,ff5a1f,a39c90,5aa9f0,f7f5f0"
}
render() { # cast, gif, background
    agg --theme "$(theme "$3")" --font-dir build/fonts --font-dir /System/Library/Fonts --font-dir /usr/share/fonts \
        --font-family "IBM Plex Mono,SF Mono,Menlo,DejaVu Sans Mono" --font-size 14 --line-height 1.36 \
        --idle-time-limit 3 --last-frame-duration 4 "$1" "$2" >/dev/null 2>&1
}

[ -n "${REUSE_CAST:-}" ] || python3 scripts/brand/record_boot.py "$tmp/boot.cast"
render "$tmp/boot.cast" "$tmp/body.gif" 000000

# Set the product name and boot environment at opposite ends of the bar.
cols=$(head -1 "$tmp/boot.cast" | sed 's/.*"width": \([0-9]*\).*/\1/')
python3 - "$cols" "$tmp/title.cast" <<'PY'
import json, sys
cols, out = int(sys.argv[1]), sys.argv[2]
title = "  MAGNETITE"
context = "QEMU / Q35   UEFI / OVMF   SERIAL  "
gap = " " * (cols - len(title) - len(context))
line = f"\x1b[?25l\x1b[34m{title}\x1b[0m{gap}\x1b[90m{context}\x1b[0m"
with open(out, "w") as f:
    f.write(json.dumps({"version": 2, "width": cols, "height": 1}) + "\n")
    f.write(json.dumps([0.0, "o", line]) + "\n")
PY
render "$tmp/title.cast" "$tmp/title.gif" 121212

# Stack the bar on the boot and use one shared palette to keep the GIF small.
ffmpeg -v error -y -i "$tmp/body.gif" -i "$tmp/title.gif" -filter_complex "
[1:v]loop=-1:1:0,format=rgba[bar];
[0:v]format=rgba[b];
[bar][b]vstack=shortest=1,split[s0][s1];
[s0]palettegen=stats_mode=diff[p];
[s1][p]paletteuse=dither=none:diff_mode=rectangle" "$out"
ls -l "$out"
