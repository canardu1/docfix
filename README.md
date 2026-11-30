# Aggiusta Documenti

A native macOS app written in **Rust** that "fixes" photos of documents: it detects
the edges, straightens the perspective, crops the document and cleans the
background to white — like a pocket scanner.

![platform](https://img.shields.io/badge/platform-macOS-blue)
![language](https://img.shields.io/badge/language-Rust-orange)
![license](https://img.shields.io/badge/license-MIT-green)

## Features

- **Automatic edge detection** using Apple Vision (`VNDetectRectanglesRequest`,
  with fallback to `VNDetectDocumentSegmentationRequest` on macOS 15+)
- **Perspective correction & cropping** with Core Image (`CIPerspectiveCorrection`)
- **White background**: a divide-by-estimated-background whitening algorithm
  (scanner-style) that is saturation-aware — paper turns white while saturated
  colors (ID card bands, logos, photos) are preserved
- **Manual crop adjustment**: drag the green corner handles in the preview to
  refine the crop; the document is re-processed on release
- **Rotation**: ↺/↻ buttons rotate the result in 90° steps
- **Save** as PNG or JPEG
- **Drag & drop**: drop a photo anywhere in the window
- **Batch CLI mode** for scripting

## Why native

The app is built entirely on Apple frameworks — AppKit, Vision and Core Image —
through the `objc2` Rust bindings. No Electron, no bundled OpenCV, no Python
runtime: a ~640 KB binary using the same technology that powers document
scanning in Apple Notes.

## Usage

```
open "Aggiusta Documenti.app"
```

or run directly:

```
cargo run --release
```

Drag a document photo into the window (or press «Apri immagine…», ⌘O).
The corrected result appears on the right, ready to save (⌘S).

- **Refine the crop**: drag the green dots on the corners in the left preview
- **Rotate**: use the ↺ 90° / ↻ 90° buttons

### Batch mode (terminal)

```
aggiusta-documenti input.jpg output.png
```

### Environment variables

- `DOCPIPE_ENGINE=docseg` — use Vision document segmentation as the primary
  detector instead of rectangle detection

## Building

```
cargo build --release        # binary in target/release/
./make_app.sh                # creates "Aggiusta Documenti.app"
```

Requirements: a recent Rust toolchain, macOS 13+ (the segmentation fallback
requires macOS 15+).

Note: the `.cargo-home/` folder is a local cargo cache created during
development; you can delete it safely (cargo will fall back to `~/.cargo`).

## Project layout

- `src/pipeline.rs` — detection (Vision), perspective correction (Core Image),
  whitening, rotation. Fully testable from the CLI.
- `src/app.rs` — AppKit UI via objc2: window, drag & drop, draggable corner
  overlay, open/save panels.
- `src/main.rs` — bootstrap + CLI mode.

## How the whitening works

1. Per-pixel luminance is computed
2. The image is divided into a coarse grid; for each cell the 85th luminance
   percentile estimates the local paper brightness (robust against text and photos)
3. Each pixel's channels are scaled by `255 / background` (bilinearly
   interpolated), but only for near-neutral colors — saturated pixels are left
   untouched so ID card artwork keeps its colors
4. A gentle curve pushes near-white tones to pure white

## License

MIT
