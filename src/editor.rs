//! The editor: holds the document, view, undo stack and config, and drives all
//! canvas rendering and pointer/keyboard interaction each frame.

use std::collections::HashMap;
use std::path::PathBuf;

use egui::{
    Color32, FontId, Pos2, Rect, Sense, Stroke, TextureHandle, TextureId, TextureOptions, Vec2,
};
use uuid::Uuid;

use crate::command::Command;
use crate::command::UndoStack;
use crate::config::{Action, Config, Theme};
use crate::document::{Camera, Document, ImageBlob, ImageMeta, Item, ItemKind, TextItem};
use crate::io::{self, Pasted};

const HANDLE_SIZE: f32 = 9.0;
const MIN_ITEM_SIZE: f32 = 16.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Handle {
    NW,
    N,
    NE,
    E,
    SE,
    S,
    SW,
    W,
}

impl Handle {
    const ALL: [Handle; 8] = [
        Handle::NW,
        Handle::N,
        Handle::NE,
        Handle::E,
        Handle::SE,
        Handle::S,
        Handle::SW,
        Handle::W,
    ];

    /// Center of this handle for a given (screen-space) rect.
    fn pos(self, r: Rect) -> Pos2 {
        let c = r.center();
        match self {
            Handle::NW => r.left_top(),
            Handle::N => Pos2::new(c.x, r.top()),
            Handle::NE => r.right_top(),
            Handle::E => Pos2::new(r.right(), c.y),
            Handle::SE => r.right_bottom(),
            Handle::S => Pos2::new(c.x, r.bottom()),
            Handle::SW => r.left_bottom(),
            Handle::W => Pos2::new(r.left(), c.y),
        }
    }

    fn has_west(self) -> bool {
        matches!(self, Handle::NW | Handle::W | Handle::SW)
    }
    fn has_east(self) -> bool {
        matches!(self, Handle::NE | Handle::E | Handle::SE)
    }
    fn has_north(self) -> bool {
        matches!(self, Handle::NW | Handle::N | Handle::NE)
    }
    fn has_south(self) -> bool {
        matches!(self, Handle::SW | Handle::S | Handle::SE)
    }
    fn is_corner(self) -> bool {
        matches!(self, Handle::NW | Handle::NE | Handle::SE | Handle::SW)
    }
}

enum Drag {
    None,
    Panning,
    Moving { id: Uuid, start: [f32; 4] },
    Resizing { id: Uuid, handle: Handle, start: [f32; 4] },
}

struct EditState {
    id: Uuid,
    buffer: String,
    original: String,
}

/// Result of a background image-URL download, sent back to the UI thread.
struct FetchMsg {
    at: Pos2,
    result: Result<(ImageBlob, [f32; 2]), String>,
}

pub struct Editor {
    pub doc: Document,
    pub camera: Camera,
    pub undo: UndoStack,
    pub config: Config,

    pub selection: Option<Uuid>,
    drag: Drag,
    editing: Option<EditState>,

    textures: HashMap<Uuid, TextureHandle>,

    /// Screen rect of the canvas area, updated each frame.
    canvas_rect: Rect,

    // --- file state ---
    pub current_path: Option<PathBuf>,
    pub dirty: bool,

    // --- UI state ---
    pub settings_open: bool,
    pub rebinding: Option<Action>,
    /// Snapshot of a text item's style at the start of an edit session, so a
    /// continuous slider/color drag collapses into a single undo step.
    style_anchor: Option<(Uuid, TextStyle)>,

    // --- external drag-and-drop, fed from the windowing layer ---
    pub dropped_files: Vec<PathBuf>,
    pub status: Option<String>,

    // --- background image-URL downloads ---
    fetch_tx: std::sync::mpsc::Sender<FetchMsg>,
    fetch_rx: std::sync::mpsc::Receiver<FetchMsg>,
    pending_fetches: usize,
}

impl Editor {
    pub fn new(config: Config) -> Self {
        let (fetch_tx, fetch_rx) = std::sync::mpsc::channel();
        Self {
            doc: Document::default(),
            camera: Camera::default(),
            undo: UndoStack::default(),
            config,
            selection: None,
            drag: Drag::None,
            editing: None,
            textures: HashMap::new(),
            canvas_rect: Rect::NOTHING,
            current_path: None,
            dirty: false,
            settings_open: false,
            rebinding: None,
            style_anchor: None,
            dropped_files: Vec::new(),
            status: None,
            fetch_tx,
            fetch_rx,
            pending_fetches: 0,
        }
    }

    pub fn title(&self) -> String {
        let name = self
            .current_path
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "Untitled".to_string());
        let star = if self.dirty { "*" } else { "" };
        format!("{star}{name} — refhelper")
    }

    // ---- texture management ---------------------------------------------

    /// Upload any image blobs that don't yet have a GPU texture, and drop
    /// textures for items that no longer exist (e.g. after undo).
    fn sync_textures(&mut self, ctx: &egui::Context) {
        let present: std::collections::HashSet<Uuid> = self
            .doc
            .items
            .iter()
            .filter(|i| i.is_image())
            .map(|i| i.id)
            .collect();
        self.textures.retain(|id, _| present.contains(id));

        for item in &self.doc.items {
            if !item.is_image() || self.textures.contains_key(&item.id) {
                continue;
            }
            if let Some(blob) = self.doc.blobs.get(&item.id) {
                match decode_color_image(blob) {
                    Ok(img) => {
                        let handle = ctx.load_texture(item.id.to_string(), img, TextureOptions::LINEAR);
                        self.textures.insert(item.id, handle);
                    }
                    Err(e) => log::warn!("failed to decode image {}: {e}", item.id),
                }
            }
        }
    }

    // ---- document mutations (all routed through the undo stack) ----------

    fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    fn view_center_canvas(&self) -> Pos2 {
        let c = if self.canvas_rect.is_positive() {
            self.canvas_rect.center()
        } else {
            Pos2::new(400.0, 300.0)
        };
        self.camera.screen_to_canvas(c)
    }

    fn add_image(&mut self, blob: ImageBlob, natural: [f32; 2], at: Pos2) {
        let max_dim = 500.0;
        let longest = natural[0].max(natural[1]).max(1.0);
        let scale = (max_dim / longest).min(1.0);
        let (w, h) = (natural[0] * scale, natural[1] * scale);
        let id = Uuid::new_v4();
        let item = Item {
            id,
            x: at.x - w / 2.0,
            y: at.y - h / 2.0,
            w,
            h,
            kind: ItemKind::Image(ImageMeta { ext: blob.ext.clone(), natural }),
        };
        let index = self.doc.items.len();
        self.undo.execute(&mut self.doc, Command::Add { index, item, blob: Some(blob) });
        self.selection = Some(id);
        self.mark_dirty();
    }

    fn add_text(&mut self, at: Pos2) {
        let (w, h) = (220.0, 60.0);
        let id = Uuid::new_v4();
        let item = Item {
            id,
            x: at.x - w / 2.0,
            y: at.y - h / 2.0,
            w,
            h,
            kind: ItemKind::Text(TextItem::default()),
        };
        let index = self.doc.items.len();
        self.undo.execute(&mut self.doc, Command::Add { index, item, blob: None });
        self.selection = Some(id);
        self.editing =
            Some(EditState { id, buffer: String::new(), original: String::new() });
        self.mark_dirty();
    }

    pub fn delete_selection(&mut self) {
        let Some(id) = self.selection else { return };
        let Some(index) = self.doc.index_of(id) else { return };
        let item = self.doc.items[index].clone();
        let blob = self.doc.blobs.get(&id).cloned();
        self.undo.execute(&mut self.doc, Command::Remove { index, item, blob });
        self.selection = None;
        self.editing = None;
        self.mark_dirty();
    }

    // ---- clipboard / files ----------------------------------------------

    fn paste(&mut self) {
        match io::clipboard_paste() {
            Ok(Pasted::Image { blob, natural }) => {
                let at = self.view_center_canvas();
                self.add_image(blob, natural, at);
                self.status = Some("Pasted image".into());
            }
            Ok(Pasted::Text(text)) => {
                let at = self.view_center_canvas();
                if let Some(url) = url_candidate(&text) {
                    self.start_url_fetch(url.to_string(), at);
                } else {
                    self.add_text(at);
                    if let Some(edit) = &mut self.editing {
                        edit.buffer = text;
                    }
                }
            }
            Err(e) => self.status = Some(format!("Paste failed: {e}")),
        }
    }

    /// Kick off a background download of an image URL; the result is collected
    /// in `poll_fetches` on a later frame so the UI never blocks.
    fn start_url_fetch(&mut self, url: String, at: Pos2) {
        let tx = self.fetch_tx.clone();
        std::thread::spawn(move || {
            let result = io::fetch_image_url(&url).map_err(|e| e.to_string());
            let _ = tx.send(FetchMsg { at, result });
        });
        self.pending_fetches += 1;
        self.status = Some("Downloading image…".into());
    }

    /// Collect any finished downloads and keep repainting while some are pending.
    fn poll_fetches(&mut self, ctx: &egui::Context) {
        while let Ok(msg) = self.fetch_rx.try_recv() {
            self.pending_fetches = self.pending_fetches.saturating_sub(1);
            match msg.result {
                Ok((blob, natural)) => {
                    self.add_image(blob, natural, msg.at);
                    self.status = Some("Fetched image from URL".into());
                }
                Err(e) => self.status = Some(format!("Couldn't fetch image: {e}")),
            }
        }
        if self.pending_fetches > 0 {
            ctx.request_repaint();
        }
    }

    pub fn copy_selection(&mut self) {
        let Some(id) = self.selection else { return };
        let Some(item) = self.doc.item(id) else { return };
        match &item.kind {
            ItemKind::Image(_) => {
                if let Some(blob) = self.doc.blobs.get(&id) {
                    match io::clipboard_copy_image(blob) {
                        Ok(()) => self.status = Some("Copied image to clipboard".into()),
                        Err(e) => self.status = Some(format!("Copy failed: {e}")),
                    }
                }
            }
            ItemKind::Text(t) => {
                let _ = io::clipboard_copy_text(&t.text);
                self.status = Some("Copied text to clipboard".into());
            }
        }
    }

    fn cut_selection(&mut self) {
        self.copy_selection();
        self.delete_selection();
    }

    pub fn export_selected_image(&mut self) {
        let Some(id) = self.selection else { return };
        let Some(item) = self.doc.item(id) else { return };
        let ItemKind::Image(meta) = &item.kind else {
            self.status = Some("Select an image to export".into());
            return;
        };
        let ext = meta.ext.clone();
        let Some(blob) = self.doc.blobs.get(&id).cloned() else { return };
        if let Some(path) = rfd::FileDialog::new()
            .set_file_name(format!("image.{ext}"))
            .add_filter("Image", &[ext.as_str()])
            .save_file()
        {
            match io::export_image(&blob, &path) {
                Ok(()) => self.status = Some(format!("Exported to {}", path.display())),
                Err(e) => self.status = Some(format!("Export failed: {e}")),
            }
        }
    }

    fn open_image_dialog(&mut self) {
        if let Some(paths) = rfd::FileDialog::new()
            .add_filter("Images", &["png", "jpg", "jpeg", "gif", "bmp", "webp", "tiff", "avif"])
            .pick_files()
        {
            let at = self.view_center_canvas();
            for path in paths {
                match io::import_image_path(&path) {
                    Ok((blob, natural)) => self.add_image(blob, natural, at),
                    Err(e) => self.status = Some(format!("Couldn't load image: {e}")),
                }
            }
        }
    }

    pub fn import_dropped(&mut self, path: &std::path::Path, at_screen: Pos2) {
        match io::import_image_path(path) {
            Ok((blob, natural)) => {
                let at = self.camera.screen_to_canvas(at_screen);
                self.add_image(blob, natural, at);
            }
            Err(e) => self.status = Some(format!("Couldn't load dropped file: {e}")),
        }
    }

    fn new_canvas(&mut self) {
        self.doc = Document::default();
        self.undo.clear();
        self.selection = None;
        self.editing = None;
        self.current_path = None;
        self.camera = Camera::default();
        self.dirty = false;
        self.status = Some("New canvas".into());
    }

    fn save(&mut self, force_dialog: bool) {
        let path = if force_dialog || self.current_path.is_none() {
            rfd::FileDialog::new()
                .add_filter("refhelper canvas", &["ref"])
                .set_file_name("canvas.ref")
                .save_file()
        } else {
            self.current_path.clone()
        };
        let Some(path) = path else { return };
        match io::save_bundle(&self.doc, &path) {
            Ok(()) => {
                self.current_path = Some(path.clone());
                self.dirty = false;
                self.status = Some(format!("Saved {}", path.display()));
            }
            Err(e) => self.status = Some(format!("Save failed: {e}")),
        }
    }

    fn open(&mut self) {
        if let Some(path) =
            rfd::FileDialog::new().add_filter("refhelper canvas", &["ref"]).pick_file()
        {
            match io::load_bundle(&path) {
                Ok(doc) => {
                    self.doc = doc;
                    self.undo.clear();
                    self.selection = None;
                    self.editing = None;
                    self.camera = Camera::default();
                    self.current_path = Some(path.clone());
                    self.dirty = false;
                    self.status = Some(format!("Opened {}", path.display()));
                }
                Err(e) => self.status = Some(format!("Open failed: {e}")),
            }
        }
    }

    // ---- action dispatch -------------------------------------------------

    pub fn perform(&mut self, action: Action) {
        match action {
            Action::New => self.new_canvas(),
            Action::Open => self.open(),
            Action::Save => self.save(false),
            Action::SaveAs => self.save(true),
            Action::AddImage => self.open_image_dialog(),
            Action::AddText => {
                let at = self.view_center_canvas();
                self.add_text(at);
            }
            Action::Paste => self.paste(),
            Action::Copy => self.copy_selection(),
            Action::Cut => self.cut_selection(),
            Action::Delete => self.delete_selection(),
            Action::Undo => {
                self.undo.undo(&mut self.doc);
                self.editing = None;
                self.mark_dirty();
            }
            Action::Redo => {
                self.undo.redo(&mut self.doc);
                self.editing = None;
                self.mark_dirty();
            }
            Action::ZoomIn => {
                let anchor = self.canvas_rect.center();
                self.camera.zoom_at(anchor, 1.2);
            }
            Action::ZoomOut => {
                let anchor = self.canvas_rect.center();
                self.camera.zoom_at(anchor, 1.0 / 1.2);
            }
            Action::ZoomReset => {
                self.camera = Camera::default();
            }
            Action::SelectAll => {
                // Single-selection model: select the top-most item.
                self.selection = self.doc.items.last().map(|i| i.id);
            }
            Action::Deselect => {
                self.commit_edit();
                self.selection = None;
            }
        }
    }

    // ---- keyboard shortcuts (driven from the winit layer) ----------------

    pub fn is_editing(&self) -> bool {
        self.editing.is_some()
    }

    fn is_bare_escape(sc: crate::config::Shortcut) -> bool {
        sc.key == egui::Key::Escape && !sc.command && !sc.shift && !sc.alt
    }

    /// Dispatch a raw key combination from the windowing layer.
    pub fn handle_key(&mut self, sc: crate::config::Shortcut) {
        // Capturing a new binding in the settings dialog takes priority.
        if self.rebinding.is_some() {
            self.capture_rebind(sc);
            return;
        }
        // While editing a text box, let egui handle typing/clipboard; only
        // Escape (commit + stop editing) is intercepted.
        if self.is_editing() {
            if Self::is_bare_escape(sc) {
                self.commit_edit();
            }
            return;
        }
        if let Some(action) = self.config.keymap.action_for(sc) {
            self.perform(action);
        }
    }

    fn capture_rebind(&mut self, sc: crate::config::Shortcut) {
        let Some(action) = self.rebinding else { return };
        // Escape cancels; anything else becomes the new binding.
        if !Self::is_bare_escape(sc) {
            self.config.keymap.set(action, sc);
            self.config.save();
        }
        self.rebinding = None;
    }

    // ---- text editing ----------------------------------------------------

    fn commit_edit(&mut self) {
        let Some(edit) = self.editing.take() else { return };
        if edit.buffer != edit.original {
            self.undo.record(Command::SetText {
                id: edit.id,
                before: edit.original.clone(),
                after: edit.buffer.clone(),
            });
            if let Some(item) = self.doc.item_mut(edit.id) {
                if let ItemKind::Text(t) = &mut item.kind {
                    t.text = edit.buffer;
                }
            }
            self.mark_dirty();
        }
    }

    // ---- main frame entry ------------------------------------------------

    pub fn ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        self.apply_theme(&ctx);
        self.sync_textures(&ctx);
        self.poll_fetches(&ctx);

        crate::ui::menu_bar(self, ui);
        crate::ui::status_bar(self, ui);
        crate::ui::settings_window(self, &ctx);
        crate::ui::inspector(self, ui);

        let style = ctx.global_style();
        egui::CentralPanel::default()
            .frame(egui::Frame::canvas(&style))
            .show_inside(ui, |ui| {
                let size = ui.available_size();
                let (rect, response) = ui.allocate_exact_size(size, Sense::click_and_drag());
                self.canvas_rect = rect;
                self.canvas_interaction(ui, rect, &response);
                self.draw_canvas(ui, rect);
            });
    }

    fn apply_theme(&self, ctx: &egui::Context) {
        match self.config.theme {
            Theme::Light => ctx.set_visuals(egui::Visuals::light()),
            Theme::Dark => ctx.set_visuals(egui::Visuals::dark()),
        }
    }

    // ---- interaction -----------------------------------------------------

    fn handle_under(&self, screen: Pos2) -> Option<Handle> {
        let id = self.selection?;
        let item = self.doc.item(id)?;
        let r = self.camera.rect_to_screen(item.rect());
        Handle::ALL.into_iter().find(|h| {
            Rect::from_center_size(h.pos(r), Vec2::splat(HANDLE_SIZE * 2.0)).contains(screen)
        })
    }

    fn canvas_interaction(&mut self, _ui: &egui::Ui, rect: Rect, response: &egui::Response) {
        // Zoom with the scroll wheel, anchored at the cursor.
        if response.hovered() {
            let scroll = response.ctx.input(|i| i.smooth_scroll_delta.y);
            if scroll.abs() > 0.0 {
                if let Some(p) = response.hover_pos() {
                    self.camera.zoom_at(p, (scroll / 200.0).exp());
                }
            }
        }

        // Middle-button drag always pans.
        if response.dragged_by(egui::PointerButton::Middle) {
            self.camera.offset += response.drag_delta();
        }

        if response.drag_started_by(egui::PointerButton::Primary) {
            if let Some(p) = response.interact_pointer_pos() {
                if let Some(handle) = self.handle_under(p) {
                    if let Some(id) = self.selection {
                        if let Some(item) = self.doc.item(id) {
                            self.drag = Drag::Resizing {
                                id,
                                handle,
                                start: [item.x, item.y, item.w, item.h],
                            };
                        }
                    }
                } else {
                    let canvas_p = self.camera.screen_to_canvas(p);
                    match self.doc.hit_test(canvas_p) {
                        Some(id) => {
                            self.selection = Some(id);
                            let item = self.doc.item(id).unwrap();
                            self.drag =
                                Drag::Moving { id, start: [item.x, item.y, item.w, item.h] };
                        }
                        None => {
                            self.selection = None;
                            self.commit_edit();
                            self.drag = Drag::Panning;
                        }
                    }
                }
            }
        }

        if response.dragged_by(egui::PointerButton::Primary) {
            let delta = response.drag_delta();
            match &self.drag {
                Drag::Panning => self.camera.offset += delta,
                Drag::Moving { id, .. } => {
                    let id = *id;
                    let world_delta = delta / self.camera.zoom;
                    if let Some(item) = self.doc.item_mut(id) {
                        item.x += world_delta.x;
                        item.y += world_delta.y;
                    }
                }
                Drag::Resizing { id, handle, .. } => {
                    let (id, handle) = (*id, *handle);
                    if let Some(p) = response.interact_pointer_pos() {
                        let c = self.camera.screen_to_canvas(p);
                        let shift = response.ctx.input(|i| i.modifiers.shift);
                        self.apply_resize(id, handle, c, shift);
                    }
                }
                Drag::None => {}
            }
        }

        if response.drag_stopped() {
            match std::mem::replace(&mut self.drag, Drag::None) {
                Drag::Moving { id, start } | Drag::Resizing { id, start, .. } => {
                    if let Some(item) = self.doc.item(id) {
                        let after = [item.x, item.y, item.w, item.h];
                        if after != start {
                            self.undo.record(Command::Transform { id, before: start, after });
                            self.mark_dirty();
                        }
                    }
                }
                _ => {}
            }
        }

        // Double-click a text item to edit it.
        if response.double_clicked() {
            if let Some(p) = response.interact_pointer_pos() {
                let canvas_p = self.camera.screen_to_canvas(p);
                if let Some(id) = self.doc.hit_test(canvas_p) {
                    if let Some(item) = self.doc.item(id) {
                        if let ItemKind::Text(t) = &item.kind {
                            self.selection = Some(id);
                            self.editing = Some(EditState {
                                id,
                                buffer: t.text.clone(),
                                original: t.text.clone(),
                            });
                        }
                    }
                }
            }
        }

        let _ = rect;
    }

    fn apply_resize(&mut self, id: Uuid, handle: Handle, cursor: Pos2, lock_aspect: bool) {
        let Some(item) = self.doc.item(id) else { return };
        let r = item.rect();
        let (mut left, mut top, mut right, mut bottom) =
            (r.min.x, r.min.y, r.max.x, r.max.y);

        if handle.has_west() {
            left = cursor.x;
        }
        if handle.has_east() {
            right = cursor.x;
        }
        if handle.has_north() {
            top = cursor.y;
        }
        if handle.has_south() {
            bottom = cursor.y;
        }

        let mut new = Rect::from_min_max(
            Pos2::new(left.min(right), top.min(bottom)),
            Pos2::new(left.max(right), top.max(bottom)),
        );

        // Lock aspect ratio for image corner handles (default), or when Shift held.
        let is_image = item.is_image();
        if handle.is_corner() && (is_image ^ lock_aspect) {
            let aspect = if r.height() > 0.0 { r.width() / r.height() } else { 1.0 };
            let mut w = new.width().max(MIN_ITEM_SIZE);
            let mut h = new.height().max(MIN_ITEM_SIZE);
            // Drive the smaller scaling axis from the larger to feel natural.
            if w / aspect >= h {
                h = w / aspect;
            } else {
                w = h * aspect;
            }
            // Anchor at the opposite corner.
            let anchor = Pos2::new(
                if handle.has_west() { r.max.x } else { r.min.x },
                if handle.has_north() { r.max.y } else { r.min.y },
            );
            let min = Pos2::new(
                if handle.has_west() { anchor.x - w } else { anchor.x },
                if handle.has_north() { anchor.y - h } else { anchor.y },
            );
            new = Rect::from_min_size(min, Vec2::new(w, h));
        }

        // Enforce a minimum size.
        let w = new.width().max(MIN_ITEM_SIZE);
        let h = new.height().max(MIN_ITEM_SIZE);
        new = Rect::from_min_size(new.min, Vec2::new(w, h));

        if let Some(item) = self.doc.item_mut(id) {
            item.set_rect(new);
        }
    }

    // ---- drawing ---------------------------------------------------------

    fn draw_canvas(&mut self, ui: &mut egui::Ui, rect: Rect) {
        let painter = ui.painter_at(rect);
        let zoom = self.camera.zoom;

        // Snapshot what we need so we can also add interactive widgets afterwards.
        let mut editing_overlay: Option<(Uuid, Rect)> = None;

        for item in &self.doc.items {
            let screen = self.camera.rect_to_screen(item.rect());
            if !screen.intersects(rect) {
                continue;
            }
            match &item.kind {
                ItemKind::Image(_) => {
                    if let Some(tex) = self.textures.get(&item.id) {
                        painter.image(
                            tex.id(),
                            screen,
                            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                            Color32::WHITE,
                        );
                    } else {
                        painter.rect_filled(screen, 2.0, Color32::from_gray(60));
                    }
                }
                ItemKind::Text(t) => {
                    if let Some(bg) = t.background {
                        painter.rect_filled(screen, 2.0, Color32::from_rgba_unmultiplied(bg[0], bg[1], bg[2], bg[3]));
                    }
                    let editing_this = self.editing.as_ref().is_some_and(|e| e.id == item.id);
                    if editing_this {
                        editing_overlay = Some((item.id, screen));
                    } else {
                        let color = Color32::from_rgba_unmultiplied(
                            t.color[0], t.color[1], t.color[2], t.color[3],
                        );
                        let galley = painter.layout(
                            t.text.clone(),
                            FontId::proportional(t.font_size * zoom),
                            color,
                            screen.width().max(1.0),
                        );
                        painter.galley(screen.min, galley, color);
                    }
                }
            }
        }

        // Selection outline + resize handles.
        if let Some(id) = self.selection {
            if let Some(item) = self.doc.item(id) {
                let screen = self.camera.rect_to_screen(item.rect());
                let accent = ui.visuals().selection.bg_fill;
                painter.rect_stroke(
                    screen,
                    0.0,
                    Stroke::new(1.5, accent),
                    egui::StrokeKind::Outside,
                );
                for h in Handle::ALL {
                    let hr = Rect::from_center_size(h.pos(screen), Vec2::splat(HANDLE_SIZE));
                    painter.rect_filled(hr, 1.0, accent);
                    painter.rect_stroke(
                        hr,
                        1.0,
                        Stroke::new(1.0, Color32::WHITE),
                        egui::StrokeKind::Outside,
                    );
                }
            }
        }

        // Inline text editor overlaid on the item being edited.
        if let Some((id, screen)) = editing_overlay {
            let mut commit = false;
            if let Some(edit) = &mut self.editing {
                let resp = ui.put(
                    screen,
                    egui::TextEdit::multiline(&mut edit.buffer).desired_width(screen.width()),
                );
                resp.request_focus();
                if resp.lost_focus() {
                    commit = true;
                }
            }
            if commit {
                self.commit_edit();
            }
            let _ = id;
        }
    }

    /// Returns the texture id for an image item (used by the inspector preview).
    pub fn texture_id(&self, id: Uuid) -> Option<TextureId> {
        self.textures.get(&id).map(|t| t.id())
    }

    // ---- inspector helpers (text style editing) -------------------------

    pub fn selected_id(&self) -> Option<Uuid> {
        self.selection
    }

    pub fn selected_item_kind(&self) -> Option<&ItemKind> {
        self.selection.and_then(|id| self.doc.item(id)).map(|i| &i.kind)
    }

    /// Current style of the selected text item, if any.
    pub fn selected_text_style(&self) -> Option<TextStyle> {
        let id = self.selection?;
        match &self.doc.item(id)?.kind {
            ItemKind::Text(t) => Some((t.font_size, t.color, t.background)),
            _ => None,
        }
    }

    /// Apply a style change live, anchoring the pre-edit value for a coalesced
    /// undo step.
    pub fn set_selected_text_style(&mut self, style: TextStyle) {
        let Some(id) = self.selection else { return };
        let Some(item) = self.doc.item_mut(id) else { return };
        let ItemKind::Text(t) = &mut item.kind else { return };
        let current = (t.font_size, t.color, t.background);
        if current == style {
            return;
        }
        if self.style_anchor.is_none() {
            self.style_anchor = Some((id, current));
        }
        t.font_size = style.0;
        t.color = style.1;
        t.background = style.2;
        self.dirty = true;
    }

    /// Once the pointer is released, fold the live style edits into one command.
    pub fn commit_style_if_idle(&mut self, ctx: &egui::Context) {
        let Some((id, before)) = self.style_anchor else { return };
        if ctx.input(|i| i.pointer.any_down()) {
            return;
        }
        self.style_anchor = None;
        let after = match self.doc.item(id) {
            Some(item) => match &item.kind {
                ItemKind::Text(t) => (t.font_size, t.color, t.background),
                _ => return,
            },
            None => return,
        };
        if before != after {
            self.undo.record(Command::SetTextStyle { id, before, after });
        }
    }
}

/// (font_size, color, optional background).
pub type TextStyle = (f32, [u8; 4], Option<[u8; 4]>);

/// If the pasted text is a single http(s) URL, return it (trimmed) so it can be
/// fetched as an image. Multi-word or non-URL text is treated as a text box.
fn url_candidate(text: &str) -> Option<&str> {
    let t = text.trim();
    let is_url = (t.starts_with("http://") || t.starts_with("https://"))
        && !t.chars().any(|c| c.is_whitespace());
    is_url.then_some(t)
}

fn decode_color_image(blob: &ImageBlob) -> anyhow::Result<egui::ColorImage> {
    let img = image::load_from_memory(&blob.bytes)?.to_rgba8();
    let size = [img.width() as usize, img.height() as usize];
    Ok(egui::ColorImage::from_rgba_unmultiplied(size, img.as_raw()))
}
