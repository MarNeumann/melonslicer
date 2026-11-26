# 🍉 melonslicer

**Prepare artwork for screen printing — from a scan or an SVG to film positives and screen placement guides.**

melonslicer separates a design into its inks, lets you slice each ink into pieces that fit your
films, packs those pieces onto as few transparency sheets as possible and tells you how big you
can print with the screens you have. It runs natively (macOS, Windows, Linux) and in the browser.

[![CI](https://github.com/MarNeumann/melonslicer/actions/workflows/ci.yml/badge.svg)](https://github.com/MarNeumann/melonslicer/actions/workflows/ci.yml)
[![Pages](https://github.com/MarNeumann/melonslicer/actions/workflows/pages.yml/badge.svg)](https://MarNeumann.github.io/melonslicer/)
[![License: GPL v3](https://img.shields.io/badge/license-GPL--3.0-blue.svg)](LICENSE)

**[▶ Open the web app](https://MarNeumann.github.io/melonslicer/)** — no install; files stay on your machine.

| Import & vectorize | Size against your screens |
| --- | --- |
| ![Vectorizing a 1900 poster scan into two inks](docs/screenshots/1-import.png) | ![Print size, screen and film limits](docs/screenshots/2-size.png) |
| **Slice inks into pieces** | **Pack pieces onto films** |
| ![Layer tree with pieces, slicing tools](docs/screenshots/3-slice.png) | ![Pieces packed onto three A4 films](docs/screenshots/4-films.png) |

---

## Why

Screen printing a multi-colour design means one film positive and one screen per ink. In practice
that raises the same questions every time:

- *How do I get clean, separated colours out of a scan or a JPEG?*
- *How large can I print with my screens — and my printer only takes A4 or A3 film?*
- *How do I fit everything onto as few films as possible, and get it back together on the screen?*

melonslicer answers those in one workflow: films never limit the print size, because colours are
sliced into pieces and spread over several sheets; only the screen is a hard limit.

## Features

| Step | What you do |
| --- | --- |
| **1 Import** | Open an SVG (fills and strokes become colour layers) or a PNG/JPG, which is vectorized: choose the number of printed inks, click the original to pin exact ink colours, tune grain and edge smoothing. Original and vector side by side with a linked zoom. |
| **2 Size** | Describe your screens (outer size, frame profile, side and head clearance) and your largest film. Pick *Max*, a custom size or a DIN format (A6–A0). A calculator shows the screen limit and what fits on a film without slicing. |
| **3 Slice** | A layer tree with every ink and its pieces. Each ink starts as one piece — cut it with the **Path**, **Rectangle** or **Razor** tool, combine pieces again, hide pieces or whole inks. Pieces that are still larger than the film get a warning. Black overprints by default; other inks knock out the colours below. |
| **4 Films** | Pieces are packed onto as few film sheets as possible (max-rects, with rotation). Drag to rearrange with snapping to edges, centres and neighbours. Every piece carries configurable L-shaped corner marks and a label. |
| **5 Screens** | Each ink's complete design centred in the print area (optionally rotated 90°), or pieces ganged freely onto screens. The screen guide shows where each film piece goes. |
| **6 Export** | Film positives (black, optionally mirrored), screen placement guides and a colour proof — SVG in real millimetres. |

Also: projects (`.melon`) with the full slicing and arrangement, global undo/redo that jumps to
where a change happened, 65 colour themes, and a headless CLI.

## Getting started

### In the browser

Open **[MarNeumann.github.io/melonslicer](https://MarNeumann.github.io/melonslicer/)**. The
import page has two bundled examples: a sliced two-ink project and a 1900 poster scan.

### Native

Requires a recent stable [Rust](https://rustup.rs) toolchain.

```sh
git clone https://github.com/MarNeumann/melonslicer.git
cd melonslicer
cargo run --release                                   # opens the app
cargo run --release -- assets/examples/moser-1900.png # opens a file directly
```

On Linux you need the usual egui system libraries (`libxkbcommon-dev`, `libgtk-3-dev`, …; see
[`ci.yml`](.github/workflows/ci.yml)).

### Command line

Vectorize, size, slice-free arrange and export in one go — handy for batch jobs:

```sh
cargo run --release -- --export out/ --colors 2 --max --film A4 --screen Standard assets/examples/moser-1900.png
```

Options: `--colors N` printed inks, `--dpi D`, `--width MM` or `--max`, `--film NAME`,
`--screen NAME` (preset name prefixes). Output: `*-film-N.svg`, `*-screen-N-guide.svg`, `*-proof.svg`.

## How it works

**Colours.** SVG fills are grouped by colour. Raster images are upsampled, lightly blurred and
quantised in Lab colour space (pinned inks stay exact), small specks are absorbed by their
surroundings, and each ink is traced pixel-exact, then smoothed and simplified.

**Knockout and overprint.** By default a later ink removes its area from the inks below, so they
butt instead of stacking. Black-ish inks *overprint*: the colours below stay complete, which hides
small registration errors. Both are per ink.

**Print size.** The max print size is what fits the screen's print area (inner size minus side and
head clearance, plus registration marks). Films don't limit it — anything larger than a film is
sliced and spread over several sheets.

**Slicing.** An ink is one piece until you cut it. Cuts and combines are stored in design
coordinates, so they survive size changes; pieces are identified by the cuts they lie in.

**Registration.** Whole-ink films carry registration targets around the design; sliced pieces carry
corner marks that match the screen guide, so film pieces can be taped onto the screen exactly.

## Keyboard shortcuts

| | |
| --- | --- |
| `⌘O` / `⌘S` / `Shift+⌘S` | Open, save, save as |
| `⌘Z` / `Shift+⌘Z` | Undo / redo (jumps to the change) |
| `V` `P` `M` `K` | Select, Path, Rectangle, Razor (Slice page) |
| `⌘G` / `Shift+⌘G` | Combine / split apart pieces |
| `Enter`, `Esc`, `Backspace` | Close, cancel, remove last point of a path |
| `R` | Rotate the selected piece (Films / Screens) |
| `Alt` while dragging | Drag without snapping |
| `⌘`-scroll, drag, double-click | Zoom, pan, fit |

## Development

```sh
cargo test                                   # 29 tests: import, slicing, packing, limits, projects…
cargo clippy --all-targets -- -D warnings
cargo check --target wasm32-unknown-unknown  # web build
trunk serve                                  # local web version (cargo install trunk)
```

| File | Role |
| --- | --- |
| [`src/import.rs`](src/import.rs) | SVG import (usvg); raster vectorizing (Lab k-means, label smoothing, tracing via visioncortex) |
| [`src/doc.rs`](src/doc.rs) | Document, inks, pieces, knockout/overprint processing, production settings |
| [`src/layout.rs`](src/layout.rs) | Slicing (cuts/combines), size limits, max-rects packing, snapping, registration marks |
| [`src/geom.rs`](src/geom.rs) | Polygon geometry in mm; booleans and offsets via i_overlay |
| [`src/app.rs`](src/app.rs) | The egui UI (pages, layer tree, canvases, tools) |
| [`src/history.rs`](src/history.rs) | Global undo/redo with change descriptions |
| [`src/project.rs`](src/project.rs) | `.melon` project files |
| [`src/export.rs`](src/export.rs) | SVG output |
| [`src/theme.rs`](src/theme.rs), [`src/themes_bearded.rs`](src/themes_bearded.rs) | Colour themes |

Every push to `main` runs [CI](.github/workflows/ci.yml) and deploys the web app to GitHub Pages
via [Trunk](https://trunkrs.dev) ([`pages.yml`](.github/workflows/pages.yml)).

## Roadmap

- PDF export (multi-page films)
- Halftones for gradients, white underbase for dark garments
- Vectorizing in a web worker (large scans currently block the browser tab briefly)
- Tiling a single piece that is larger than the film

## License and credits

melonslicer is free software under the **[GNU GPL v3.0 or later](LICENSE)**.

- Colour themes from **[Bearded Theme](https://github.com/BeardedBear/bearded-theme)** by BeardedBear (GPL-3.0).
- Built with [egui](https://github.com/emilk/egui) and [egui-shadcn](https://github.com/FerrisMind/shadcn-rs),
  [visioncortex](https://github.com/visioncortex/visioncortex) (the engine behind vtracer),
  [i_overlay](https://github.com/iShape-Rust/iOverlay), [lyon](https://github.com/nical/lyon),
  [usvg](https://github.com/linebender/resvg) and [image](https://github.com/image-rs/image).
- Example poster: Koloman Moser, cover of *Deutsche Kunst und Dekoration*, Heft 6, 1900 —
  public domain, via [Wikimedia Commons](https://commons.wikimedia.org/wiki/File:Kolo_Moser_-_Deutsche_Kunst_und_Dekoration,_Heft_6,_1900.png).
