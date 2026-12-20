<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="brand/banner-dark.svg">
    <img src="brand/banner-light.svg" alt="Magnetite by HexGuard Security" width="440">
  </picture>
</p>

# Magnetite artwork

The **M** is cut out of a flat-topped hexagon. Keep the cutout transparent
and the mark upright. Use Magnetite in prose and MAGNETITE in the wordmark.
The [HexGuard family](https://github.com/HexGuard-Security/hexguard-brand)
uses Archivo ExtraBold (weight 800, width 75) for the name and IBM Plex Mono
Medium for the endorsement. The SVG lettering consists of paths.

| Colour | Use |
|---|---|
| Signal `#FF5A1F` | Mark and highlights on dark backgrounds |
| Void `#000000`, Ink `#121212` | Background, panels and dark text |
| Bone `#EDE9E1` | Text on dark backgrounds |
| Stone `#A39C90` / `#4D4840` | Secondary text on dark / light backgrounds |

## Choosing artwork

The suffix names the background. Use the plain logo at small sizes and
the [icon](brand/icon.svg) alone below 24 px in height.

| File | What | Source |
|---|---|---|
| `brand/logo-{light,dark}.svg` | Horizontal mark and wordmark | `scripts/brand/build_brand.py` |
| `brand/banner-{light,dark}.svg` | Document header with the HexGuard endorsement | `scripts/brand/build_brand.py` |
| `brand/icon.svg` | Standalone mark for favicons and avatars | `scripts/brand/build_brand.py` |
| `brand/social-preview.{svg,png}` | 1280×640 GitHub social preview | `scripts/brand/build_brand.py` |
| `boot.gif` | A real UEFI boot, recorded from the serial console, with repetitive lines left out | `scripts/brand/boot_gif.sh` |
| `architecture.svg` | Layer diagram of the kernel | `scripts/brand/arch_svg.py` |
| `boot-sequence.svg` | Boot flow from firmware to `kmain`'s steps | `scripts/brand/boot_svg.py` |
| `dev-toolchain.svg`, `interrupt-flow.svg`, `timer-preemption.svg` | Step-by-step flows in the development and interrupts docs | `scripts/brand/flow_svg.py` |
| `capabilities.svg`, `memory-layout.svg` | The capability model and the virtual address space | `scripts/brand/model_svg.py` |

## Rebuilding the assets

Run from the repository root. The brand generator uses Python, fontTools,
[resvg](https://github.com/linebender/resvg) and two OFL fonts from
[Google Fonts](https://github.com/google/fonts). The seven technical diagrams
share drawing code in `scripts/brand/diagram.py` and require only Python.
The boot recording also needs QEMU, OVMF, agg and ffmpeg.

```sh
python3 -m venv build/brand-env
build/brand-env/bin/pip install fonttools==4.69.1
mkdir -p build/fonts
fonts=https://raw.githubusercontent.com/google/fonts/ba5b6e57f9ba58c967fbe54dafb5eaa12fcc77c9/ofl
curl -fsSL "$fonts/archivo/Archivo%5Bwdth,wght%5D.ttf" -o 'build/fonts/Archivo[wdth,wght].ttf'
curl -fsSL "$fonts/ibmplexmono/IBMPlexMono-Medium.ttf" -o build/fonts/IBMPlexMono-Medium.ttf
build/brand-env/bin/python scripts/brand/build_brand.py build/fonts docs/assets/brand

# boot recording (needs qemu, agg from asciinema, and ffmpeg); build from a
# clean tree so the banner's version is not marked dirty
KERNEL_PROFILE=release cargo xtask iso && MAGNETITE_FONT_DIR=build/fonts scripts/brand/boot_gif.sh docs/assets/boot.gif

python3 scripts/brand/arch_svg.py docs/assets/architecture.svg
python3 scripts/brand/boot_svg.py docs/assets/boot-sequence.svg
python3 scripts/brand/flow_svg.py docs/assets
python3 scripts/brand/model_svg.py docs/assets
```

Upload [social-preview.png](brand/social-preview.png) under the repository's
**Settings → Social preview**. GitHub stores this setting separately from Git.
