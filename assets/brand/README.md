# Slabvolt brand

Colours: signal orange `#ff5a14`, white `#f4f4f6` and rule grey `#4e4e54` on near-black `#060608`. The mark is a bolt inside four corner brackets with two pin leads either side, like a schematic part; the word is "SLAB" in white and "VOLT" in orange. Never recolour the word.

Cyan `#19f0ff`, magenta `#ff2bd6` and acid `#b4ff1e` are data colours for plots and UI only. They are not brand colours and never appear in the logo.

## Usage rules

1. SLAB is white, VOLT is orange. Never recolour the wordmark, swap the two tones or add a third.
2. Orange is the one accent. No gradient, glow, shadow, outline, stretch or tilt.
3. Use on `#060608` (or transparent over near-black). Do not place the logo on a light or busy background.
4. Clear space: keep X clear on all sides, where X is the height of the wordmark letters.
5. Minimum sizes: full mark 96 px, compact mark 48 px, mini mark (icons) 16 px, horizontal lockup 160 px wide, stacked lockup 120 px wide. Below 48 px use the compact or mini mark, not the full one.
6. The wordmark is drawn from polygons, not a font. Use the supplied files; do not retype it. Interface text is JetBrains Mono, capitals, tracked.

## Files

| File | Use |
|---|---|
| `slabvolt-mark.svg` | Full mark with pin leads, transparent. 96 px and up. |
| `slabvolt-mark-compact.svg` | Mark with short pin leads. 48 px and up; used in the horizontal lockup. |
| `slabvolt-mark-mini.svg` | Brackets and bolt only. Icons, avatars, 16 px and up. |
| `slabvolt-icon.svg`, `slabvolt-icon-small.svg` | App icon tile on `#060608`; the small one has heavier strokes for 16 to 64 px. |
| `slabvolt-horizontal.svg`, `-dark.svg` | Horizontal lockup: compact mark left, wordmark right. Transparent and on `#060608`. |
| `slabvolt-stacked.svg`, `-dark.svg` | Stacked lockup: mark above the word with a thin rule (white, grey, orange). Square, transparent and on `#060608`. |
| `slabvolt-header.svg` | README / app header lockup (mini mark and word), transparent. |
| `slabvolt-social-preview.svg` | GitHub social preview source, 1280x640. |
| `slabvolt-org-avatar.svg` | GitHub organisation picture source, 1024x1024. |
| `slabvolt-brand-sheet.svg` | One-page brand sheet source. |
| `png/slabvolt-mark{,-compact,-mini}-{512,1024}-{transparent,dark}.png` | Square canvases with the mark centred. |
| `png/slabvolt-icon-{512,192,64,48,32,16}.png`, `favicon.ico` (16, 32, 48), `apple-touch-icon.png` (180) | App icon, favicons. |
| `png/slabvolt-horizontal-{1x,2x}-{transparent,dark}.png` | 640 and 1280 px wide. |
| `png/slabvolt-stacked-{560,1120}.png`, `-dark.png` | Transparent and on `#060608`. |
| `png/slabvolt-social-preview.png` | 1280x640. Upload in the repo's Settings, Social preview. |
| `png/slabvolt-header-{1,2,3}x.png` | 24 / 48 / 72 px logical height, transparent. |
| `png/slabvolt-org-avatar-{1024,500}.png`, `slabvolt-org-avatar-circle-preview.png` | GitHub org picture; the mark sits well inside the centred circle. |
| `png/slabvolt-instagram-1080x1350.png` | Instagram post. |
| `png/slabvolt-brand-sheet.png` | One-page summary of colour, mark, lockups and clear space. |
| `tools/` | `build_kit.py` (all SVG and PNG, deterministic), `lib.py` and `theme.py` (geometry), `ig.py` (Instagram post), `JBM.ttf`. |

In this repository the kit lives in `assets/brand/`. The app uses `png/slabvolt-icon-256.png` (window icon, scaled from the 512 px icon), `png/slabvolt-header-{1,2,3}x.png` (Cyber-brutalist dashboard header) and `slabvolt.ico` (Windows exe icon: 16 to 64 px from the small-icon PNGs, 128 and 256 px scaled from the 512 px icon). `assets/social-preview.png`, `assets/favicon*`, `assets/icon-*.png`, `assets/apple-touch-icon.png` and `docs/theme/favicon.*` are copies of kit files.

The tools were written for a separate working folder: `tools/build_kit.py` writes to a hard-coded kit path (`K = '/workspace/slabvolt-brand/kit'` at the top; edit it to point at `assets/brand`) and needs a JetBrains Mono TTF named `JBM.ttf` next to it (use `assets/fonts/JetBrainsMonoNL-Regular.ttf`, OFL-1.1). To regenerate:

```sh
python3 -m venv .venv && .venv/bin/pip install shapely cairosvg pillow fonttools
.venv/bin/python tools/build_kit.py && (cd tools && python3 ig.py)
```
