# Everscribble

A minimalist Linux desktop application in **Rust + GTK4** for drawing 2D vector art on an infinite canvas with a graphics tablet.

![Everscribble infinite canvas with Pen, Brush, Calligraphy Quill, Flood Fill, and Eraser tools](docs/screenshots/01-canvas-overview.png)

## Screenshots

| Export Areas (`V`) | Timeline Explorer (`T`) & Dark Theme |
| :---: | :---: |
| ![Named Export Areas sidebar with 1-click SVG re-export](docs/screenshots/02-export-areas.png) | ![Timeline Explorer scrubbing historical edits in native dark mode](docs/screenshots/03-timeline-dark.png) |
| *Define named export regions with remembered `.svg` paths and partial-object toggles.* | *Scrub and jump to any historical step stored inside the `.escr` file, with native light & dark themes.* |

<details>
<summary><strong>Vector Tools & Guide Grid Showcase (Pen · Brush · Quill · Fill · Partial Eraser)</strong></summary>

![Side-by-side comparison of Pen, Brush, Calligraphy Quill, bounded Flood Fill with holes, and partial Vector Eraser on a Pure White grid](docs/screenshots/04-tools-and-grid.png)

*Left to right: **Pen** (pressure taper & crisp corners), **Brush** (dynamic bloom), **Calligraphy Quill** (broad-edge italic nib), **Flood Fill** (bounded fill preserving interior holes), and **Partial Eraser** (boolean vector carving).*

</details>

## Features

- **Infinite 64-bit Canvas:** Smooth pan & zoom with `rstar` spatial culling and zoomed-out LOD chunk caching.
- **Graphics Tablet First (Wayland & X11):** High-frequency `GestureStylus` motion backlog, pressure sensitivity, tilt modulation, stylus eraser tip, configurable barrel-button bindings, and touchscreen-only palm rejection — while always letting mice and trackpads draw seamlessly.
- **Cursor Radial Tool Menu (`Space` / Pen Button):** Hold-and-flick or tap-to-toggle a compact tool wheel right around the cursor, paired with a minimal floating bottom bar showing the active tool, wide brush-size slider with live `px` readout, `S`/`M`/`L` presets, and 6-color palette.
- **Customizable Input Bindings (`Settings → Input Bindings…`):** Rebind keyboard shortcuts, mouse buttons, and pen barrel buttons with live input capture (two slots per action plus one-click unbind).
- **Expressive Vector Tools:**
  - **Pen (`P`):** Crisp, responsive pressure- and tilt-modulated ink pen.
  - **Brush (`B`):** Wide dynamic pressure bloom, velocity thinning, and tilt-modulated elliptical tip.
  - **Calligraphy Quill (`C`):** Broad-edge italic nib with sharp directional thin/thick contrast and angled terminals.
  - **Fill (`F`):** Bounded vector flood-fill (including interior holes, placed cleanly beneath enclosing ink strokes) plus one-click recoloring of existing fills and strokes.
  - **Darken (`D`) & Brighten (`L`):** Brush-style vector shading and highlighting tools that apply strictly inside filled areas (staying cleanly behind ink outlines) with full pressure, velocity, and tilt response.
  - **Eraser (`E`):** Real-life partial vector eraser — smoothly carves, trims, splits, or punches holes through strokes and fills (works with mouse, trackpad, normal stylus tip, or flipped stylus eraser tip) while exporting cleanly as transparent SVG paths.
- **Object Selector (`S`):** Click or marquee-select strokes, fills, and imported assets (`Shift` for multi-select), move, resize, rotate, and delete with full undo/redo.
- **Multi-file `.escr` SQLite Documents:** Every `.escr` file is a self-contained SQLite database (WAL mode, toggleable **Autosave**, per-document flat background & configurable grid, per-document editable 6-color palette, and persistent undo/redo history).
- **Tabbed Right Sidebar (`Areas` | `Timeline`):**
  - **Export Areas (`V`):** Minimal focus-safe area list — click an area title to smoothly pan to it (preserving zoom), click the settings icon to rename/configure/delete in a dialog, or click Export for 1-click SVG re-export to its remembered path.
  - **Timeline Explorer (`T`):** Browse, scrub, and jump directly to any historical edit stored in the `.escr` database, backed by staggered history compaction (1:1 resolution for recent steps, coarser 10-step and 50-step checkpoints for older history) with automatic garbage collection of unreachable deleted elements and assets.
- **Clean SVG & Image I/O:** Export strictly transparent SVGs (no background, grid, or area frames); import PNG, JPEG, WebP, and SVG via file dialog, drag-and-drop, or clipboard paste (`Ctrl+V`).
- **Native Light & Dark Theme Support:** Adapts automatically to Breeze / Adwaita light & dark themes with symbolic icons and live-tinted tool SVGs.

## Prerequisites (Linux)

- Rust toolchain (`rustc >= 1.90`, `cargo`)
- GTK 4.14+ development headers:
  - **Debian / Ubuntu:** `sudo apt install libgtk-4-dev pkg-config build-essential`
  - **Fedora:** `sudo dnf install gtk4-devel pkgconf-pkg-config`
  - **Arch:** `sudo pacman -S gtk4 pkgconf`

## Build & Run

```bash
# Run in debug mode
cargo run

# Open a specific .escr file
cargo run -- path/to/sketch.escr

# Build optimized release binary
cargo build --release

# Run tests & stress benchmark (20,000 strokes)
cargo test --workspace
cargo run --release -p es-io --example stress_bench
```

## Optional: Linux Desktop & `.escr` File Association

Build and install the release binary, icon, `.desktop` entry, `.escr` MIME type, and metainfo into your user directory (`~/.local`) and refresh desktop/icon caches:

```bash
./install.sh
```

## Shortcuts & Controls

| Action | Shortcut / Input |
| :--- | :--- |
| **Radial Tool Menu** | `Space` · Pen 2nd barrel button (hold-and-flick or tap-to-toggle; rebindable) |
| **Tools** | `P` Pen · `B` Brush · `C` Quill · `F` Fill · `D` Darken · `L` Brighten · `E` Eraser · `S` Select · `A` Area |
| **Pan** | Middle mouse / Pen 1st barrel button · Right mouse drag (`H` for Hand pan mode; rebindable) |
| **Zoom** | Scroll wheel · Touchpad pinch · `+` / `-` / `0` (reset 100%) |
| **Brush / Eraser / Fill Size** | `[` / `]` · Slider · `S` / `M` / `L` presets (controls gap closing on Fill) |
| **Color Palette** | `1`–`6` select swatch · Right-click swatch to edit · Pencil icon for Palette Editor |
| **Erase** | Eraser tool (`E`) drag · or flip graphics tablet stylus to eraser tip |
| **Selection** | Drag body to move · Drag corners to resize (`Shift` free) · Drag top handle to rotate (`Shift` 15° snap) · `Delete`/`Backspace` to delete |
| **History** | `Ctrl+Z` Undo · `Ctrl+Shift+Z` / `Ctrl+Y` Redo · `T` Timeline Explorer |
| **Files & I/O** | `Ctrl+N` New · `Ctrl+O` Open · `Ctrl+S` Save · `Ctrl+Shift+S` Save As · `Ctrl+I` Import · `Ctrl+V` Paste Image · `Ctrl+E` Export SVG |
| **View & Settings** | `V` Export Areas sidebar · `G` Toggle Grid · `Ctrl+Shift+,` Input Bindings · `Ctrl+,` Document Settings · `Tab` Hide/Show Toolbar · `F11` Fullscreen (`Esc` exit) · `F3` Debug HUD |

## License

Licensed under the **ISC License** (`ISC`). See [LICENSE](./LICENSE).
