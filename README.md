# refhelper

A minimalist canvas for collecting and arranging reference images and notes.

Built in Rust (2024 edition) with **wgpu** (rendering), **winit** (windowing), and
**egui** (UI). Image textures are uploaded to the GPU through `egui-wgpu`.

## Features

- **Add images** from disk (Insert ▸ Add image…) or by **pasting** from the
  clipboard. Paste handles raw image data ("Copy Image"), copied image *files*
  (`text/uri-list`), and **image URLs** ("Copy Image Address") — a pasted image
  URL is downloaded in the background and placed on the canvas.
  (Note: dragging an image directly from a web page isn't supported — the winit
  windowing layer only exposes file-path drops, and none at all on Wayland.)
- **Arrange freely** — move items and resize them with corner/edge handles (image
  corners keep their aspect ratio; hold <kbd>Shift</kbd> to toggle).
- **Text boxes** — add a box, double-click to edit, and style font size / color /
  background in the inspector.
- **Pan & zoom** — scroll to zoom toward the cursor, drag empty space (or
  middle-mouse) to pan.
- **Full undo/redo** — every operation (add, paste, move, resize, delete, text
  edits, style changes) is reversible.
- **Save & load** — canvases are stored as self-contained `.ref` bundles (a ZIP of
  `canvas.json` plus the original image files), so they stay portable.
- **Copy / export an image back out** — copy any image to the clipboard, or export
  it to a standalone file to use in another program.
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

(On macOS, Ctrl maps to ⌘.)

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

Use `auto` once winit's Wayland backend gains drag-and-drop support. If the
preferred backend is unavailable, the app falls back to auto-detection.
(Dragging an image straight from a web page still isn't possible on any backend
— the OS only hands winit file paths, not URLs; use Copy Image / paste a URL.)

## Architecture

| Module | Responsibility |
|---|---|
| `app` | winit `ApplicationHandler`, wgpu surface, egui frame loop |
| `document` | the canvas model (items, image blobs) + camera transform |
| `command` | `Command` enum + `UndoStack` — every mutation is reversible |
| `editor` | canvas rendering, pointer/keyboard interaction, action dispatch |
| `ui` | egui chrome: menus, status bar, inspector, settings dialog |
| `io` | `.ref` save/load, image import, clipboard paste/copy, export |
| `config` | theme + keymap, persisted to disk |
