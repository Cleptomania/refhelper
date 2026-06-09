# refhelper

A minimalist canvas for collecting and arranging reference images and notes.

Built in Rust with **wgpu** (rendering), **winit** (windowing), and
**egui** (UI).

## Features

- **Add images** from disk (Insert ▸ Add image…) or by **pasting** from the
  clipboard. Paste handles raw image data ("Copy Image"), copied image *files*
  (`text/uri-list`), and **image URLs** ("Copy Image Address") — a pasted image
  URL is downloaded in the background and placed on the canvas. Also supports file
  drag and drop.
- **Arrange freely** — move items and resize them with corner/edge handles (image
  corners keep their aspect ratio; hold <kbd>Shift</kbd> to toggle).
- **Text boxes** — add a box, double-click to edit, and style font size / color /
  background in the inspector.
- **Pan & zoom** — scroll to zoom, drag empty space (or
  middle-mouse) to pan.
- **Full undo/redo** — every operation (add, paste, move, resize, delete, text
  edits, style changes, etc) is reversible.
- **Save & load** — canvases are stored as self-contained `.ref` bundles (a ZIP of
  `canvas.json` plus the original image files), so they stay portable. Images are embedded
  within the .ref file. They can be extracted as if from a standard zip file, or extracted
  individually within refhelper itself.
- **Light & dark themes**, toggled from the menu bar or settings.
- **Configurable keyboard shortcuts** — rebind any action in Settings; config is
  persisted to `$XDG_CONFIG_HOME/refhelper/config.json`.

## Default shortcuts

| Action | Shortcut | Action | Shortcut |
|---|---|---|---|
| New | Ctrl+N | Undo | Ctrl+Z |
| Open | Ctrl+O | Redo | Ctrl+Shift+Z |
| Save | Ctrl+S | Cut | Ctrl+X |
| Save as | Ctrl+Shift+S | Copy | Ctrl+C |
| Add image | Ctrl+I | Paste | Ctrl+V |
| Add text | Ctrl+T | Delete | Delete |
| Zoom in / out | Ctrl+= / Ctrl+- | Reset zoom | Ctrl+0 |
| Select all | Ctrl+A | Deselect | Esc |

In the canvas:

* Hold shift to select multiple items when clicking. Hold ctrl to deselect.
* Hold alt and drag for a selection box

## Build & run

```sh
cargo run --release
```

### Windowing backend (Linux/BSD)

The app defaults to the **X11** backend (works under XWayland too), because
winit's Wayland backend currently has no drag-and-drop — so X11 is needed to
drag image **files** in from a file manager. Override with `REFHELPER_BACKEND`:

```sh
REFHELPER_BACKEND=wayland cargo run --release   # force native Wayland
REFHELPER_BACKEND=auto    cargo run --release   # winit auto-detection
REFHELPER_BACKEND=x11     cargo run --release   # force X11 (the default)
```

The native wayland backend works perfectly fine, with the exception of drag and drop
files. If this is not important to you, then the wayland backend is suitable for use,
and auto-selection with default native wayland will become the default if this feature
ever becomes posible in winit.
