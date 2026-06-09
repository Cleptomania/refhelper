# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

refhelper is a Rust (2024 edition) desktop app: a pan/zoom canvas for arranging
reference images and text boxes, built directly on **winit** (windowing),
**wgpu** (GPU) and **egui** (UI) — not eframe.

## Commands

```sh
cargo build                 # debug build
cargo run --release         # run (defaults to the X11 backend on Linux — see below)
cargo test                  # unit tests (network test is #[ignore]d)
cargo test add_undo_redo    # run a single test by name substring
cargo test fetch_image_url_downloads_and_decodes -- --ignored   # the network test
cargo clippy
```

Runtime env var (Linux/BSD): `REFHELPER_BACKEND` = `x11` (default) | `wayland` |
`auto`. X11 is the default because winit's Wayland backend has no drag-and-drop;
see `build_event_loop` in `src/main.rs`.

## ⚠️ Dependency API drift — verify against installed source

The pinned graphics stack (wgpu 29, winit 0.30, egui/egui-wgpu/egui-winit 0.34,
ureq 3, arboard 3) is **newer than the training cutoff**, so many signatures
differ from memory. Before editing GPU/UI/HTTP/clipboard code, read the actual
installed source under `~/.cargo/registry/src/index.crates.io-*/<crate>-<ver>/`
and let the compiler be ground truth. Examples already hit here:
`wgpu::Instance::default()`, `Surface::get_current_texture()` returns a
`CurrentSurfaceTexture` enum (not `Result`), `DeviceDescriptor.experimental_features`,
`RenderPassColorAttachment.depth_slice`, `RenderPassDescriptor.multiview_mask`;
egui uses `ctx.run_ui(|ui| …)` + `Panel::top/bottom/left/right(...).show_inside(ui, …)`
+ `MenuBar::new().ui(...)` + `ui.close()` (the old `TopBottomPanel`/`SidePanel`/
`menu::bar`/`Context::run`/`Context::style` are deprecated).

## Architecture

**Frame loop (`app.rs`).** `App: ApplicationHandler` owns wgpu (`Gfx`), the egui
context/`egui_winit::State`/`egui_wgpu::Renderer`, and the `Editor`. Each frame:
`run_ui(|ui| editor.ui(ui))` → tessellate → upload texture deltas → one render
pass clearing to the theme color, with egui painting everything (including the
canvas) on top. The window is `Arc<Window>` so the wgpu surface is `'static`.

**`Editor` (`editor.rs`) is the hub.** It holds the `Document`, `Camera`,
`UndoStack`, `Config`, selection/drag/edit state, and the runtime
`TextureHandle` map. `Editor::ui` orchestrates a frame: apply theme, lazily
upload image textures (`sync_textures`), drain background downloads
(`poll_fetches`), draw the egui chrome (delegated to `ui.rs`), then the central
canvas panel which both runs pointer interaction (`canvas_interaction`) and
paints items (`draw_canvas`).

**Model vs. runtime state.** `Document` (`document.rs`) is the serializable model:
`items: Vec<Item>` plus `blobs: HashMap<Uuid, ImageBlob>` (original image bytes,
kept so the canvas is self-contained and any image can be copied/exported out).
GPU textures are *not* part of the model — `sync_textures` rebuilds them from
blobs each frame and prunes textures for items that no longer exist (so undo of
an image add just works). `Camera` maps canvas↔screen coords.

**Undo/redo (`command.rs`) — everything routes through it.** Every mutation is a
`Command` enum variant (`Add`/`Remove`/`Transform`/`SetText`/`SetTextStyle`)
applied forward or backward over a `Document`. Two entry points:
`UndoStack::execute` applies then records (for adds/deletes/paste);
`UndoStack::record` records *without* applying — used when a live mouse
drag/resize or inline text edit already mutated the item, so the gesture
collapses into a single undo step (see `canvas_interaction`'s `drag_stopped`
handling and `commit_edit`/`commit_style_if_idle`).

**Keyboard shortcuts bypass egui (`input.rs` + `Editor::handle_key`).** Global
shortcuts are detected at the **winit** `KeyboardInput` layer, not via egui
input, because egui-winit swallows the standard cut/copy/paste keys (and emits
*nothing* for an image-only clipboard). `app.rs` tracks modifiers, translates
the physical key (`input::translate_key`), builds a `config::Shortcut`, and calls
`Editor::handle_key`, which routes to rebind-capture, text-edit Escape, or
`KeyMap::action_for(...)` → `Editor::perform(action)`. egui still owns
typing/clipboard *inside* a focused text box. Shortcuts are configurable and
persisted; settings UI lives in `ui.rs::settings_window`.

**Clipboard & image import (`io.rs`).** Paste tries, in order: raw image data →
copied image *file* (`text/uri-list`) → text; a pasted single http(s) URL is
downloaded on a background thread (`Editor::start_url_fetch` → `fetch_image_url`,
result delivered via mpsc and collected in `poll_fetches`). arboard needs the
`wayland-data-control` feature to read the Wayland clipboard. Save format
(`save_bundle`/`load_bundle`) is a self-contained `.ref` ZIP: `canvas.json` +
`images/<uuid>.<ext>` with the original files.

## Conventions

- `Config` persists to `$XDG_CONFIG_HOME/refhelper/config.json`; save it
  (`editor.config.save()`) right after any settings mutation.
- `Shortcut.command` maps to Ctrl on Windows/Linux and Cmd on macOS.
- Serialized geometry uses plain `f32` / `[f32; N]`; convert to egui
  `Pos2`/`Rect` at use sites (egui types aren't in the on-disk format).
